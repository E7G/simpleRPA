use crate::{
    config::{Action, Command, Config, Job, Schedule},
    legacy::Plan,
    legacy_launch::{self, ReadinessFailure},
    process::{invoke, Scope},
    session::{self, Location, Worker},
    target::Target,
    visual::{Observation, Visual},
};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Duration as Dates, LocalResult, TimeZone, Utc};
use fs2::FileExt;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};
use std::{
    fs,
    fs::OpenOptions,
    io::Read,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

pub struct Db(Connection);

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut connection = Connection::open(path)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;
             CREATE TABLE IF NOT EXISTS schedules(job TEXT PRIMARY KEY, spec TEXT);
             CREATE TABLE IF NOT EXISTS runs(
                job TEXT NOT NULL, slot TEXT NOT NULL, scheduled_at INTEGER NOT NULL,
                available_at INTEGER NOT NULL, deadline INTEGER NOT NULL,
                attempts INTEGER NOT NULL DEFAULT 0, state TEXT NOT NULL, detail TEXT NOT NULL DEFAULT '',
                updated_at INTEGER NOT NULL, PRIMARY KEY(job, slot)
             );
             CREATE TABLE IF NOT EXISTS worker(id INTEGER PRIMARY KEY, seen_at INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS runs_ready ON runs(state, available_at, scheduled_at);",
        )?;
        let migration = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (has_location, has_preflight_waits, has_retry_window) = {
            let mut columns = migration.prepare("PRAGMA table_info(runs)")?;
            let names = columns
                .query_map([], |row| row.get::<_, String>(1))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            (
                names.iter().any(|name| name == "location"),
                names.iter().any(|name| name == "preflight_waits"),
                names.iter().any(|name| name == "retry_window"),
            )
        };
        if !has_location {
            migration.execute(
                "ALTER TABLE runs ADD COLUMN location TEXT NOT NULL DEFAULT 'host'",
                [],
            )?;
        }
        if !has_preflight_waits {
            migration.execute(
                "ALTER TABLE runs ADD COLUMN preflight_waits INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        if !has_retry_window {
            migration.execute("ALTER TABLE runs ADD COLUMN retry_window INTEGER", [])?;
        }
        migration.execute_batch(
            "CREATE TABLE IF NOT EXISTS maintenance(id INTEGER PRIMARY KEY CHECK(id=1), paused INTEGER NOT NULL DEFAULT 0 CHECK(paused IN (0,1)));
             INSERT OR IGNORE INTO maintenance(id,paused) VALUES(1,0);
             CREATE TABLE IF NOT EXISTS run_events(
                 id INTEGER PRIMARY KEY, job TEXT NOT NULL, slot TEXT NOT NULL,
                 state TEXT NOT NULL, detail TEXT NOT NULL, at INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS run_events_job ON run_events(job,id);
             CREATE TRIGGER IF NOT EXISTS trim_run_events AFTER INSERT ON run_events WHEN NEW.id % 128 = 0 BEGIN
                 DELETE FROM run_events WHERE id<=NEW.id-10000;
             END;
             CREATE TRIGGER IF NOT EXISTS runs_created AFTER INSERT ON runs BEGIN
                 INSERT INTO run_events(job,slot,state,detail,at) VALUES(NEW.job,NEW.slot,NEW.state,NEW.detail,NEW.updated_at);
             END;
             CREATE TRIGGER IF NOT EXISTS runs_transition AFTER UPDATE OF state,detail ON runs
             WHEN NEW.state <> OLD.state OR NEW.detail <> OLD.detail BEGIN
                 INSERT INTO run_events(job,slot,state,detail,at) VALUES(NEW.job,NEW.slot,NEW.state,NEW.detail,NEW.updated_at);
             END;
             CREATE TABLE IF NOT EXISTS job_locations(job TEXT PRIMARY KEY, location TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS child_worker(id INTEGER PRIMARY KEY, session INTEGER NOT NULL, seen_at INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS runs_location_ready ON runs(location,state,available_at,scheduled_at);"
        )?;
        migration.commit()?;
        Ok(Self(connection))
    }

    fn schedule(&self, job: &Job) -> Result<Option<Schedule>> {
        let saved: Option<Option<String>> = self
            .0
            .query_row("SELECT spec FROM schedules WHERE job=?1", [&job.id], |r| {
                r.get(0)
            })
            .optional()?;
        match saved {
            None => Ok(job.schedule.clone()),
            Some(spec) => spec
                .map(|s| serde_json::from_str(&s))
                .transpose()
                .map_err(Into::into),
        }
    }

    pub fn set_schedule(&self, job: &Job, schedule: Option<Schedule>) -> Result<()> {
        let spec = schedule.map(|s| serde_json::to_string(&s)).transpose()?;
        self.0.execute("INSERT INTO schedules VALUES(?1, ?2) ON CONFLICT(job) DO UPDATE SET spec=excluded.spec", params![job.id, spec])?;
        Ok(())
    }

    fn location(&self, job: &Job) -> Result<Location> {
        let saved: Option<String> = self
            .0
            .query_row(
                "SELECT location FROM job_locations WHERE job=?1",
                [&job.id],
                |row| row.get(0),
            )
            .optional()?;
        match saved.as_deref() {
            None => Ok(job.location),
            Some("host") => Ok(Location::Host),
            Some("child_session") => Ok(Location::ChildSession),
            _ => anyhow::bail!("任务执行位置无效：{}", job.id),
        }
    }

    pub fn set_location(&self, job: &Job, location: Location) -> Result<()> {
        ensure!(
            job.action.required_location().is_none_or(|r| r == location),
            "导入任务不能改去未授权的位置"
        );
        let changed = self.0.execute(
            "INSERT INTO job_locations(job,location) SELECT ?1,?2 WHERE NOT EXISTS (
                SELECT 1 FROM runs WHERE job=?1 AND state IN ('queued','waiting','checking','running','review')
             ) ON CONFLICT(job) DO UPDATE SET location=excluded.location",
            params![job.id, location.key()],
        )?;
        ensure!(
            changed == 1,
            "请等待该任务的队列记录结束并处理待核对记录，再切换执行位置"
        );
        Ok(())
    }

    #[cfg(test)]
    pub fn child_busy(&self) -> Result<bool> {
        Ok(self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM runs WHERE location='child_session' AND state IN ('checking','running'))",
            [],
            |r| r.get(0),
        )?)
    }

    pub fn child_preflight(config: &Config) -> Result<Value> {
        let counts = match fs::metadata(&config.database) {
            Ok(metadata) => {
                ensure!(metadata.is_file(), "运行队列不是 SQLite 文件");
                let connection = Connection::open_with_flags(
                    &config.database,
                    OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )?;
                connection.busy_timeout(Duration::from_secs(2))?;
                Self::child_counts(&connection).context("无法只读查看子会话队列")?
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (0, 0),
            Err(error) => return Err(error).context("无法查看运行队列"),
        };
        Ok(Self::with_child_counts(config, counts))
    }

    pub fn child_status(&self, config: &Config) -> Result<Value> {
        Ok(Self::with_child_counts(
            config,
            Self::child_counts(&self.0)?,
        ))
    }

    fn child_counts(connection: &Connection) -> Result<(u64, u64)> {
        Ok(connection.query_row(
            "SELECT count(CASE WHEN state IN ('queued','waiting') THEN 1 END),
                count(CASE WHEN state IN ('checking','running') THEN 1 END)
             FROM runs WHERE location='child_session' AND state IN ('queued','waiting','checking','running')",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    }

    fn with_child_counts(config: &Config, (queued, in_flight): (u64, u64)) -> Value {
        let mut child = session::status(config.child_session.as_ref(), &config.database);
        child["queued_count"] = queued.into();
        child["in_flight_count"] = in_flight.into();
        child
    }

    fn enqueue(
        &self,
        job: &Job,
        slot: &str,
        at: i64,
        first_deadline: i64,
        now: i64,
    ) -> Result<bool> {
        Ok(self.0.execute(
            "INSERT INTO runs(job,slot,scheduled_at,available_at,deadline,state,updated_at,location,retry_window)
             VALUES(?1,?2,?3,?4,?5,'queued',?4,coalesce((SELECT location FROM job_locations WHERE job=?1),?6),?7)
             ON CONFLICT(job,slot) DO NOTHING",
            params![job.id, slot, at, now, first_deadline, job.location.key(), job.retry_window_seconds],
        )? == 1)
    }

    #[cfg(test)]
    pub fn manual(&self, job: &Job) -> Result<()> {
        self.manual_at(job, None)
    }

    pub fn manual_at(&self, job: &Job, require: Option<Location>) -> Result<()> {
        ensure!(
            job.action
                .required_location()
                .zip(require)
                .is_none_or(|(fixed, wanted)| fixed == wanted),
            "请求的位置与导入任务已授权的位置不同"
        );
        let now = Utc::now().timestamp();
        let changed = self.0.execute(
            "INSERT INTO runs(job,slot,scheduled_at,available_at,deadline,state,updated_at,location)
             SELECT ?1,?2,?3,?3,?4,'queued',?3,coalesce((SELECT location FROM job_locations WHERE job=?1),?5) WHERE NOT EXISTS (
                 SELECT 1 FROM runs WHERE job=?1 AND state IN ('queued','waiting','checking','running','review')
             ) AND (?6 IS NULL OR coalesce((SELECT location FROM job_locations WHERE job=?1),?5)=?6)
             ON CONFLICT(job,slot) DO NOTHING",
            params![
                job.id,
                format!("manual-{now}"),
                now,
                now + job.retry_window_seconds as i64,
                job.location.key(),
                require.or_else(|| job.action.required_location()).map(Location::key),
            ],
        )?;
        ensure!(
            changed == 1,
            "位置不匹配，或任务已排队、正在执行、刚提交或有未核对的记录"
        );
        Ok(())
    }

    /// Switching to pause and taking its first drain snapshot are one write transaction.
    /// New work cannot enter preflight/execute between them, even in another process.
    pub fn maintenance(&self, set: Option<bool>) -> Result<Value> {
        let tx = self.0.unchecked_transaction()?;
        if let Some(paused) = set {
            tx.execute("UPDATE maintenance SET paused=?1 WHERE id=1", [paused])?;
        }
        let (paused, in_flight): (bool,i64) = tx.query_row(
            "SELECT paused,(SELECT count(*) FROM runs WHERE state IN ('checking','running')) FROM maintenance WHERE id=1",
            [], |r| Ok((r.get(0)?,r.get(1)?)))?;
        tx.commit()?;
        Ok(json!({"paused":paused,"in_flight":in_flight,"drained":paused && in_flight==0}))
    }

    pub fn history(&self, job: Option<&str>) -> Result<Value> {
        let mut query=self.0.prepare("SELECT job,slot,state,detail,at FROM run_events WHERE ?1 IS NULL OR job=?1 ORDER BY id DESC LIMIT 100")?;
        let events=query.query_map([job], |r| Ok(json!({
            "job":r.get::<_,String>(0)?,"slot":r.get::<_,String>(1)?,
            "state":r.get::<_,String>(2)?,"detail":r.get::<_,String>(3)?,"at":r.get::<_,i64>(4)?
        })))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(json!({"events":events}))
    }

    pub fn resolve(&self, job: &str, slot: &str, done: bool) -> Result<()> {
        let state = if done { "done" } else { "skipped" };
        let n=self.0.execute("UPDATE runs SET state=?1, detail=?2, updated_at=?3 WHERE job=?4 AND slot=?5 AND state='review'",
            params![state, if done {"人工核对：任务已完成"} else {"人工核对：跳过本次，不重放"}, Utc::now().timestamp(), job, slot])?;
        ensure!(n == 1, "没有匹配的待核对记录；未更改队列");
        Ok(())
    }

    fn recover(&self, location: Location, now: i64) -> Result<()> {
        let tx = self.0.unchecked_transaction()?;
        tx.execute("UPDATE runs SET state='review', detail='执行器中断，需确认动作是否产生效果', updated_at=?1 WHERE state='running' AND location=?2",
            params![now, location.key()])?;
        // Only read-only readiness probes have run; unlike running work this can safely resume.
        tx.execute("UPDATE runs SET state='waiting', detail='准备检查被中断，将重新检查', available_at=?1, updated_at=?1 WHERE state='checking' AND location=?2",
            params![now, location.key()])?;
        tx.commit()?;
        Ok(())
    }

    pub fn status(&self, config: &Config) -> Result<Value> {
        let jobs = config.jobs.iter().map(|j| -> Result<Value> {
            let (kind,catalog_project) = match &j.action {
                Action::Catalog{project,..}=>("catalog",Some(project.as_str())), Action::Project{..}=>("project",None),
                Action::Legacy{..}=>("legacy",None), Action::Visual{..}=>("visual",None),
            };
            Ok(json!({"id":j.id,"name":j.name,"schedule":self.schedule(j)?,"isolated":j.action.isolated_only(),"location":self.location(j)?,"catalog_project":catalog_project,"action_kind":kind}))
        }).collect::<Result<Vec<_>>>()?;
        let mut query = self.0.prepare("SELECT job,slot,state,attempts,detail,updated_at,location,scheduled_at,available_at,deadline,preflight_waits FROM runs ORDER BY updated_at DESC, scheduled_at DESC LIMIT 100")?;
        let runs = query.query_map([], |r| Ok(json!({
            "job": r.get::<_, String>(0)?, "slot": r.get::<_, String>(1)?, "state": r.get::<_, String>(2)?,
            "attempts": r.get::<_, u32>(3)?, "detail":r.get::<_, String>(4)?, "updated_at":r.get::<_, i64>(5)?, "location":r.get::<_, String>(6)?,
            "scheduled_at":r.get::<_, i64>(7)?, "available_at":r.get::<_, i64>(8)?, "deadline":r.get::<_, i64>(9)?, "preflight_waits":r.get::<_, u32>(10)?
        })))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let mut query = self.0.prepare("SELECT job,slot,detail,updated_at,location FROM runs WHERE state='review' ORDER BY updated_at,job,slot LIMIT 100")?;
        let reviews = query.query_map([], |r| Ok(json!({
            "job":r.get::<_,String>(0)?, "slot":r.get::<_,String>(1)?, "detail":r.get::<_,String>(2)?,
            "updated_at":r.get::<_,i64>(3)?, "location":r.get::<_,String>(4)?
        })))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let maintenance = self.maintenance(None)?;
        let seen: Option<i64> = self
            .0
            .query_row("SELECT seen_at FROM worker WHERE id=1", [], |r| r.get(0))
            .optional()?;
        let wmpf = config
            .wmpf
            .as_ref()
            .filter(|w| w.enabled)
            .map(|w| json!({"listening":w.listening(),"port":w.cdp_port}));
        let child = self.child_status(config)?;
        Ok(
            json!({"jobs": jobs, "runs":runs, "worker_seen_at":seen, "wmpf":wmpf, "child_session":child,"maintenance":maintenance,"reviews":reviews}),
        )
    }
}

struct Run {
    job: String,
    slot: String,
    attempts: u32,
    preflight_waits: u32,
    deadline: i64,
}

impl Run {
    fn next(db: &Db, now: i64, location: Location) -> Result<Option<Self>> {
        Ok(db
            .0
            .query_row(
                "SELECT job,slot,attempts,deadline,preflight_waits FROM runs AS ready WHERE state IN ('queued','waiting')
            AND available_at<=?1 AND deadline>=?1 AND location=?2 AND (SELECT paused FROM maintenance WHERE id=1)=0
            AND NOT EXISTS (SELECT 1 FROM runs AS unresolved WHERE unresolved.job=ready.job AND unresolved.state='review')
            ORDER BY available_at,scheduled_at,job LIMIT 1",
                params![now, location.key()],
                |r| {
                    Ok(Self {
                        job: r.get(0)?,
                        slot: r.get(1)?,
                        attempts: r.get(2)?,
                        deadline: r.get(3)?,
                        preflight_waits:r.get(4)?,
                    })
                },
            )
            .optional()?)
    }

    fn save(&self, db: &Db, state: &str, detail: &str, at: i64) -> Result<()> {
        db.0.execute(
            "UPDATE runs SET state=?1, detail=?2, available_at=?3, attempts=?4, updated_at=?5, preflight_waits=?8
             WHERE job=?6 AND slot=?7 AND state IN ('checking','running')",
            params![
                state,
                bounded_detail(detail),
                at,
                self.attempts,
                Utc::now().timestamp(),
                self.job,
                self.slot,
                self.preflight_waits
            ],
        )?;
        Ok(())
    }

    fn begin_checks(&mut self, db: &Db, at: i64) -> Result<bool> {
        // Scheduled slots get an initial admission window. Once admitted, give readiness
        // and safe retries their own budget exactly once. Old and manual rows keep theirs.
        let new_deadline: Option<i64> = db.0.query_row(
            "UPDATE runs SET state='checking', detail='', updated_at=?1,
                 deadline=CASE WHEN state='queued' AND retry_window IS NOT NULL THEN ?1+retry_window ELSE deadline END
             WHERE job=?2 AND slot=?3 AND state IN ('queued','waiting') AND available_at<=?1 AND deadline>=?1
             AND (SELECT paused FROM maintenance WHERE id=1)=0
             AND NOT EXISTS(SELECT 1 FROM runs AS blocked WHERE blocked.job=?2 AND blocked.state='review')
             RETURNING deadline", params![at, self.job, self.slot], |r| r.get(0)).optional()?;
        if let Some(deadline) = new_deadline {
            self.deadline = deadline;
            return Ok(true);
        }
        Ok(false)
    }

    fn claim(&mut self, db: &Db, at: i64) -> Result<bool> {
        let changed = db.0.execute(
            "UPDATE runs SET state='running', detail='', attempts=attempts+1, updated_at=?1
             WHERE job=?2 AND slot=?3 AND state='checking' AND deadline>=?1
             AND (SELECT paused FROM maintenance WHERE id=1)=0",
            params![at, self.job, self.slot],
        )?;
        if changed == 1 {
            self.attempts += 1;
        }
        Ok(changed == 1)
    }

    /// An unavailable network or update marker cannot have produced job side effects.
    /// Bound these checks by the clock, not by the action retry budget.
    fn wait_ready(&mut self, db: &Db, detail: &str, now: i64) -> Result<()> {
        self.preflight_waits = self.preflight_waits.saturating_add(1);
        if now >= self.deadline {
            return self.save(db, "expired", detail, now);
        }
        let delay = (5_i64 << (self.preflight_waits - 1).min(4)).min(60);
        self.save(db, "waiting", detail, self.deadline.min(now + delay))
    }

    fn wait(&mut self, db: &Db, job: &Job, detail: &str) -> Result<()> {
        let now = Utc::now().timestamp();
        let backoff = 15 * (1_i64 << self.attempts.saturating_sub(1).min(6));
        if self.attempts <= job.retry_limit && now + backoff <= self.deadline {
            self.save(db, "waiting", detail, now + backoff)
        } else {
            self.save(db, "failed", detail, now)
        }
    }
}

/// Keep local history useful without storing unlimited subprocess output.
fn bounded_detail(detail: &str) -> String {
    let mut chars = detail.chars();
    let mut brief: String = chars.by_ref().take(2048).collect();
    if chars.next().is_some() {
        brief.push('…');
    }
    brief
}

/// Accept compact UTF-8 and BOM-marked UTF-16 readiness markers from both PowerShell versions.
fn marker_ready(path: &Path) -> bool {
    let Ok(file) = fs::File::open(path) else {
        return false;
    };
    let mut bytes = Vec::new();
    if file.take(257).read_to_end(&mut bytes).is_err() || bytes.len() > 256 {
        return false;
    }
    let text = if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        if bytes.len() % 2 != 0 {
            return false;
        }
        let decode = if bytes[0] == 0xff {
            u16::from_le_bytes
        } else {
            u16::from_be_bytes
        };
        String::from_utf16(
            &bytes[2..]
                .chunks_exact(2)
                .map(|p| decode([p[0], p[1]]))
                .collect::<Vec<_>>(),
        )
        .ok()
    } else {
        std::str::from_utf8(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes))
            .ok()
            .map(str::to_owned)
    };
    text.is_some_and(|s| s.trim() == "ready")
}

fn due(schedule: &Schedule, now: DateTime<Utc>, catch_up_seconds: u64) -> Vec<(String, i64)> {
    let today = now.with_timezone(&schedule.timezone).date_naive();
    [today.pred_opt(), Some(today)]
        .into_iter()
        .flatten()
        .filter_map(|date| {
            let target = date.and_time(schedule.time);
            // Spring-forward gaps move to the first valid local minute. Fall-back uses the earlier instant.
            let instant = (0..=180).find_map(|offset| {
                let local = target + Dates::minutes(offset);
                match schedule.timezone.from_local_datetime(&local) {
                    LocalResult::Single(value) => Some(value.with_timezone(&Utc)),
                    LocalResult::Ambiguous(a, b) => Some(a.min(b).with_timezone(&Utc)),
                    LocalResult::None => None,
                }
            })?;
            let age = (now - instant).num_seconds();
            (age >= 0 && age <= catch_up_seconds.max(30) as i64)
                .then(|| (format!("daily-{date}"), instant.timestamp()))
        })
        .collect()
}

struct Heartbeat {
    stop: mpsc::Sender<()>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Heartbeat {
    fn start(path: PathBuf, db: &Db, worker: Worker) -> Result<Self> {
        let (stop, receiver) = mpsc::channel();
        let connection = Connection::open(&path)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        Self::record(&db.0, worker, &path)?;
        let thread = thread::spawn(move || {
            while receiver.recv_timeout(Duration::from_secs(3))
                == Err(mpsc::RecvTimeoutError::Timeout)
            {
                if worker.validate(&path).is_err() {
                    // The owner process dying closes the job object and ends its running command tree.
                    std::process::exit(31);
                }
                if let Err(error) = Self::record(&connection, worker, &path) {
                    eprintln!("执行器心跳失败：{error}");
                }
            }
            let table = match worker {
                Worker::Host { .. } => "worker",
                Worker::Child(_) => "child_worker",
            };
            let _ = connection.execute(&format!("DELETE FROM {table} WHERE id=1"), []);
        });
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }

    fn record(connection: &Connection, worker: Worker, database: &Path) -> Result<()> {
        worker.heartbeat(database)?;
        let now = Utc::now().timestamp();
        match worker {
            Worker::Host { .. } => connection.execute(
                "INSERT INTO worker VALUES(1,?1) ON CONFLICT(id) DO UPDATE SET seen_at=excluded.seen_at", [now])?,
            Worker::Child(child) => connection.execute(
                "INSERT INTO child_worker VALUES(1,?1,?2) ON CONFLICT(id) DO UPDATE SET session=excluded.session,seen_at=excluded.seen_at",
                params![child.id, now])?,
        };
        Ok(())
    }
}

impl Drop for Heartbeat {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn serve(config: &Config, db: &Db, path: &Path, worker: Worker, once: bool) -> Result<()> {
    worker.validate(&config.database)?;
    let location = worker.location();
    let extension = if location == Location::Host {
        "runner.lock"
    } else {
        "child-runner.lock"
    };
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(config.database.with_extension(extension))?;
    FileExt::try_lock_exclusive(&lock).context("数据库已有执行器")?;
    db.recover(location, Utc::now().timestamp())?;
    let _heartbeat = Heartbeat::start(config.database.clone(), db, worker)?;
    if cfg!(windows)
        && !once
        && location == Location::Host
        && config
            .child_session
            .as_ref()
            .is_some_and(|settings| settings.auto_connect)
    {
        if let Err(error) =
            session::auto_connect(config.child_session.as_ref(), path, &config.database)
        {
            eprintln!("无法自动连接 Windows 子会话：{error:#}");
        }
    }
    let binary = std::env::current_exe()?;
    let path = path.canonicalize()?;
    let original_database = &config.database;
    let mut reported_reload_error = false;
    loop {
        worker.validate(original_database)?;
        let config = match Config::load(&path) {
            Ok(config) => config,
            Err(error) if once => return Err(error),
            Err(error) => {
                if !reported_reload_error {
                    eprintln!("任务配置暂不可用，停止派发：{error:#}");
                }
                reported_reload_error = true;
                thread::sleep(Duration::from_secs(2));
                continue;
            }
        };
        reported_reload_error = false;
        ensure!(
            &config.database == original_database,
            "数据库路径已改变，请重启执行器"
        );

        let now = Utc::now();
        db.0.execute(
            "UPDATE runs SET state='expired', detail='超过补跑或重试期限', updated_at=?1
            WHERE state IN ('queued','waiting') AND deadline<?1",
            [now.timestamp()],
        )?;
        for job in &config.jobs {
            if let Some(schedule) = db.schedule(job)? {
                for (slot, at) in due(&schedule, now, job.catch_up_seconds) {
                    let last_start = at + job.catch_up_seconds.max(30) as i64;
                    db.enqueue(job, &slot, at, last_start, now.timestamp())?;
                }
            }
        }
        let Some(mut run) = Run::next(db, now.timestamp(), location)? else {
            if once {
                return Ok(());
            }
            thread::sleep(Duration::from_secs(2));
            continue;
        };
        let _dispatch = if location == Location::ChildSession {
            // Exclusive until this run leaves checking/running. A manual disconnect can
            // only revoke the grant before any claim or after the active work is drained.
            match session::lock_dispatch(original_database) {
                Ok(guard) => {
                    worker.validate(original_database)?;
                    Some(guard)
                }
                Err(error)
                    if error.raw_os_error() == fs2::lock_contended_error().raw_os_error()
                        || error.kind() == std::io::ErrorKind::WouldBlock =>
                {
                    if once {
                        return Ok(());
                    }
                    thread::sleep(Duration::from_millis(250));
                    continue;
                }
                Err(error) => return Err(error).context("无法保护 Windows 子会话执行锁"),
            }
        } else {
            None
        };
        if !run.begin_checks(db, Utc::now().timestamp())? {
            continue;
        }
        let Ok(job) = config.job(&run.job) else {
            run.save(db, "failed", "任务已从配置移除", now.timestamp())?;
            continue;
        };
        if db.location(job)? != location {
            run.save(
                db,
                "review",
                "任务配置的位置与排队记录不同，请按新位置重新排队",
                now.timestamp(),
            )?;
            continue;
        }
        if job.action.isolated_only() && !worker.isolated() {
            run.save(db, "failed", "外部程序需由独立运行机执行", now.timestamp())?;
            continue;
        }
        if let Err(error) = job.check_network() {
            run.wait_ready(db, &format!("{error:#}"), Utc::now().timestamp())?;
            continue;
        }
        if let Some(file) = &job.ready_file {
            if !marker_ready(&config.directory.join(file)) {
                run.wait_ready(db, "更新标记尚未就绪", Utc::now().timestamp())?;
                continue;
            }
        }
        if let Some(probe) = &job.update_probe {
            if !worker.isolated() {
                run.save(
                    db,
                    "failed",
                    "更新探测程序需由独立运行机执行",
                    now.timestamp(),
                )?;
                continue;
            }
            let code = probe.run(&config.directory, 15, Scope::Tree);
            if !matches!(code, Ok(Some(0))) {
                run.wait_ready(
                    db,
                    &format!("更新或启动器尚未就绪：{code:?}"),
                    Utc::now().timestamp(),
                )?;
                continue;
            }
        }

        worker.validate(&config.database)?;
        let ready_at = Utc::now().timestamp();
        if !run.claim(db, ready_at)? {
            if ready_at > run.deadline {
                run.save(db, "expired", "准备检查完成时已过截止时间", ready_at)?;
            } else {
                run.save(db, "waiting", "维护暂停，恢复后重新检查", ready_at)?;
            }
            continue;
        }
        let mut args = vec![
            "--config".into(),
            path.to_string_lossy().into_owned(),
            "execute".into(),
            job.id.clone(),
            "--expected-config-revision".into(),
            config.revision.clone(),
        ];
        worker.arguments(&mut args);
        let outcome = invoke(
            &binary,
            &args,
            None,
            Duration::from_secs(job.timeout_seconds),
            true,
            Scope::Tree,
        );
        let now = Utc::now().timestamp();
        match outcome {
            Ok((status, _)) if status.success() => run.save(db, "done", "", now)?,
            Ok((status, text)) => {
                let detail = String::from_utf8_lossy(&text);
                let detail = detail.trim();
                let detail = if detail.is_empty() {
                    "执行进程异常退出"
                } else {
                    detail
                };
                match status.code() {
                    Some(10) => run.save(db, "submitted", detail, now)?,
                    Some(20) => run.save(db, "failed", detail, now)?,
                    Some(75) => run.wait(db, job, detail)?,
                    _ => run.save(db, "review", detail, now)?,
                }
            }
            Err(error) => run.save(db, "review", &format!("{error:#}"), now)?,
        }
    }
}

pub fn execute(
    config: &Config,
    id: &str,
    worker: Worker,
) -> std::result::Result<(), (i32, anyhow::Error)> {
    let permanent = |e| (20, e);
    let review = |e| (30, e);
    worker.validate(&config.database).map_err(permanent)?;
    let db = Db::open(&config.database).map_err(permanent)?;
    let job = config.job(id).map_err(permanent)?;
    ensure_execute_location(&db, job, worker).map_err(permanent)?;
    if job.action.isolated_only() && !worker.isolated() {
        return Err(permanent(anyhow::anyhow!("执行器必须部署在独立运行机")));
    }
    match &job.action {
        Action::Legacy {
            script,
            target,
            launch,
            imported,
        } => {
            if cfg!(not(windows)) && matches!(target, crate::target::Target::Win32 { .. }) {
                return Err(permanent(anyhow::anyhow!("Win32 任务需要 Windows 执行器")));
            }
            let plan = Plan::load_for_job(script, imported.as_ref()).map_err(permanent)?;
            plan.validate_target(target, worker.isolated())
                .map_err(permanent)?;
            if let Some(imported) = imported {
                legacy_launch::worker_allowed(worker, imported.isolated_host).map_err(permanent)?;
                worker.validate(&config.database).map_err(permanent)?;
                let daily_deadline = plan
                    .daily()
                    .map(|d| Instant::now() + Duration::from_secs(d.params.max_duration));
                let startup_timeout = daily_deadline
                    .map(|end| end.saturating_duration_since(Instant::now()))
                    .unwrap_or_else(|| {
                        Duration::from_secs(job.timeout_seconds.saturating_sub(1).min(360))
                    });
                let startup = imported
                    .startup
                    .as_ref()
                    .filter(|_| !plan.daily().is_some_and(|d| d.params.dry_run));
                let mut start_may_be_needed = false;
                if let Some(launch) = startup {
                    // Do not spawn changed bytes; an already-open unique window is reused.
                    if !target.startup_present().map_err(|e| (75, e))? {
                        launch.verify().map_err(permanent)?;
                        start_may_be_needed = true;
                    }
                }
                legacy_launch::require_window(
                    startup,
                    || target.startup_present(),
                    startup_timeout,
                )
                .map_err(|error| match error {
                    ReadinessFailure::Before(e) if plan.daily().is_some() => {
                        permanent(e.context("安全日常尚无已就绪的隔离窗口"))
                    }
                    ReadinessFailure::Before(e) => (75, e),
                    ReadinessFailure::After(e) => review(e),
                })?;
                worker.validate(&config.database).map_err(review)?;
                if let Some(daily) = plan.daily() {
                    let deadline = daily_deadline.expect("a populated daily plan owns a deadline");
                    return Err(daily.execute(target, deadline, start_may_be_needed));
                }
                plan.check_geometry(target).map_err(|e| {
                    if start_may_be_needed {
                        review(e)
                    } else {
                        permanent(e)
                    }
                })?;
                if plan.execute(target, worker.isolated()).map_err(review)? {
                    return Err((
                        10,
                        anyhow::anyhow!("已向指定窗口发送动作；应用是否接受需核对"),
                    ));
                }
                return Ok(());
            }
            if let Some(launch) = launch {
                let code = launch
                    .run(&config.directory, job.timeout_seconds, Scope::Child)
                    .map_err(review)?;
                if code != Some(0) {
                    return Err(review(anyhow::anyhow!("启动器返回 {code:?}")));
                }
            }
            if launch.is_some() {
                let started = Instant::now();
                while let Err(error) = target.ready() {
                    if started.elapsed() >= Duration::from_secs(45) {
                        return Err(review(error.context("启动后等待目标就绪超时")));
                    }
                    thread::sleep(Duration::from_secs(1));
                }
            } else {
                target.ready().map_err(|e| (75, e))?;
            }
            let input_sent = plan.execute(target, worker.isolated()).map_err(review)?;
            if input_sent && matches!(target, Target::Win32 { .. }) {
                return Err((
                    10,
                    anyhow::anyhow!("已向指定窗口发送动作；应用是否接受需核对"),
                ));
            }
            Ok(())
        }
        Action::Visual {
            profile,
            references,
            task,
            then,
            viewport,
            target,
        } => {
            if cfg!(not(windows)) && matches!(target, Target::Win32 { .. }) {
                return Err(permanent(anyhow::anyhow!("Win32 任务需要 Windows 执行器")));
            }
            let steps =
                load_visual_steps(profile, references, task, then, *viewport).map_err(permanent)?;
            target.ready().map_err(|error| (75, error))?;
            let last = steps.len() - 1;
            for (index, (name, visual)) in steps.into_iter().enumerate() {
                visual.execute(target).map_err(|(code, error)| {
                    let code = if (code == 10 && index == last) || (code != 10 && index == 0) {
                        code
                    } else {
                        30
                    };
                    (code, error.context(format!("视觉步骤 {name}")))
                })?;
            }
            Ok(())
        }
        Action::Catalog { project, install } => {
            let command = Command::preset(project, install).map_err(permanent)?;
            command.check(&config.directory).map_err(permanent)?;
            if command
                .run(&config.directory, job.timeout_seconds, Scope::Child)
                .map_err(review)?
                == Some(0)
            {
                Ok(())
            } else {
                Err(review(anyhow::anyhow!("目录项目异常退出，请确认上游日志")))
            }
        }
        Action::Project {
            command,
            retry_safe,
        } => {
            command.check(&config.directory).map_err(permanent)?;
            let result = command
                .run(&config.directory, job.timeout_seconds, Scope::Child)
                .map_err(review)?;
            match result {
                Some(0) => Ok(()),
                Some(75) if *retry_safe => Err((75, anyhow::anyhow!("适配器报告可重试的临时故障"))),
                _ => Err(review(anyhow::anyhow!("项目适配器返回 {result:?}"))),
            }
        }
    }
}

fn ensure_execute_location(db: &Db, job: &Job, worker: Worker) -> Result<()> {
    ensure!(
        db.location(job)? == worker.location(),
        "任务要求的执行位置与当前执行器不一致"
    );
    Ok(())
}

pub fn verify(config: &Config, id: &str) -> Result<()> {
    let job = config.job(id)?;
    match &job.action {
        Action::Legacy {
            script,
            launch,
            imported,
            ..
        } => {
            Plan::load_for_job(script, imported.as_ref())?;
            if let Some(startup) = imported.as_ref().and_then(|p| p.startup.as_ref()) {
                startup.verify()?;
            }
            if let Some(launch) = launch {
                launch.check(&config.directory)?;
            }
        }
        Action::Project { command, .. } => command.check(&config.directory)?,
        Action::Visual {
            profile,
            references,
            task,
            then,
            viewport,
            ..
        } => {
            load_visual_steps(profile, references, task, then, *viewport)?;
        }
        Action::Catalog { project, install } => {
            Command::preset(project, install)?.check(&config.directory)?
        }
    }
    if let Some(probe) = &job.update_probe {
        probe.check(&config.directory)?;
    }
    Ok(())
}

fn load_visual_steps<'a>(
    profile: &Path,
    references: &Path,
    task: &'a str,
    then: &'a [String],
    viewport: Option<[u32; 4]>,
) -> Result<Vec<(&'a str, Visual)>> {
    ensure!(then.len() <= 20, "视觉流程最多 21 步");
    std::iter::once(task)
        .chain(then.iter().map(String::as_str))
        .map(|name| Ok((name, Visual::load(profile, references, name, viewport)?)))
        .collect()
}

pub fn preview(config: &Config, id: &str, image: &Path) -> Result<Observation> {
    let Action::Visual {
        profile,
        references,
        task,
        viewport,
        ..
    } = &config.job(id)?.action
    else {
        anyhow::bail!("预览需要视觉任务");
    };
    let frame = image::open(image)?.into_luma8();
    Visual::load(profile, references, task, *viewport)?.observe(&frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveTime;

    #[test]
    fn dst_fallback_has_one_slot_and_spring_gap_catches_up() {
        let timezone = chrono_tz::America::Los_Angeles;
        let fall = Schedule {
            time: NaiveTime::from_hms_opt(1, 30, 0).unwrap(),
            timezone,
        };
        let before = Utc.with_ymd_and_hms(2026, 11, 1, 8, 30, 0).unwrap();
        let after = Utc.with_ymd_and_hms(2026, 11, 1, 9, 30, 0).unwrap();
        assert_eq!(due(&fall, before, 7200), due(&fall, after, 7200));
        assert_eq!(due(&fall, before, 7200).len(), 1);
        let spring = Schedule {
            time: NaiveTime::from_hms_opt(2, 30, 0).unwrap(),
            timezone,
        };
        let when = Utc.with_ymd_and_hms(2026, 3, 8, 10, 0, 0).unwrap();
        assert_eq!(due(&spring, when, 600)[0].1, when.timestamp());
    }

    #[test]
    fn routing_is_persisted_and_can_only_change_without_outstanding_runs() -> Result<()> {
        let files = tempfile::tempdir()?;
        let path = files.path().join("queue.sqlite");
        let job: Job = serde_json::from_value(json!({
            "id":"routed","name":"Routed","action":{"kind":"project","command":{"program":"./demo"}}
        }))?;
        let db = Db::open(&path)?;
        db.set_location(&job, Location::ChildSession)?;
        db.enqueue(&job, "first", 100, 1000, 120)?;
        assert!(db.set_location(&job, Location::Host).is_err());
        drop(db);
        let db = Db::open(&path)?;
        assert_eq!(db.location(&job)?, Location::ChildSession);
        assert!(Run::next(&db, 121, Location::Host)?.is_none());
        let mut run = Run::next(&db, 121, Location::ChildSession)?.unwrap();
        assert!(run.begin_checks(&db, 121)?);
        assert!(run.claim(&db, 121)?);
        assert!(!run.claim(&db, 121)?);
        assert!(db.child_busy()?);
        run.save(&db, "done", "", 122)?;
        assert!(!db.child_busy()?);
        db.set_location(&job, Location::Host)?;
        db.enqueue(&job, "second", 122, 1000, 122)?;
        assert!(Run::next(&db, 123, Location::ChildSession)?.is_none());
        assert_eq!(Run::next(&db, 123, Location::Host)?.unwrap().slot, "second");
        Ok(())
    }

    fn job(id: &str) -> Job {
        serde_json::from_value(json!({"id":id,"name":"Demo","retry_window_seconds":10,
            "action":{"kind":"project","command":{"program":"./demo"}}}))
        .unwrap()
    }

    #[test]
    fn pause_during_checks_cannot_start_actions_and_reports_real_drain_state() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("queue.sqlite");
        let worker = Db::open(&path)?;
        let admin = Db::open(&path)?;
        let job = job("one");
        worker.enqueue(&job, "first", 100, 130, 100)?;
        let mut run = Run::next(&worker, 100, Location::Host)?.unwrap();
        assert!(run.begin_checks(&worker, 100)?);
        assert_eq!(
            admin.maintenance(Some(true))?,
            json!({"paused":true,"in_flight":1,"drained":false})
        );
        assert!(!run.claim(&worker, 101)?);
        run.save(&worker, "waiting", "paused", 101)?;
        assert_eq!(admin.maintenance(None)?["drained"], true);
        assert!(Run::next(&worker, 101, Location::Host)?.is_none());
        admin.maintenance(Some(false))?;
        let mut run = Run::next(&worker, 101, Location::Host)?.unwrap();
        assert!(run.begin_checks(&worker, 101)?);
        assert!(run.claim(&worker, 101)?);
        assert_eq!(admin.maintenance(Some(true))?["drained"], false);
        run.save(&worker, "done", "", 102)?;
        assert_eq!(admin.maintenance(None)?["drained"], true);
        Ok(())
    }

    #[test]
    fn restarted_worker_rechecks_only_preflight_and_blocks_ambiguous_job() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Db::open(&dir.path().join("run.db"))?;
        let a = job("a");
        let b = job("b");
        db.enqueue(&a, "first", 100, 120, 100)?;
        let mut run = Run::next(&db, 100, Location::Host)?.unwrap();
        run.begin_checks(&db, 100)?;
        run.claim(&db, 100)?;
        db.enqueue(&a, "second", 100, 120, 100)?;
        db.enqueue(&b, "first", 100, 120, 100)?;
        // Simulate an interrupted readiness probe using the exact persisted state.
        db.0.execute("UPDATE runs SET state='checking' WHERE job='b'", [])?;
        db.recover(Location::Host, 101)?;
        assert!(db.manual(&a).is_err());
        let mut next = Run::next(&db, 101, Location::Host)?.unwrap();
        assert_eq!(next.job, "b");
        next.begin_checks(&db, 101)?;
        next.claim(&db, 101)?;
        next.save(&db, "done", "", 102)?;
        assert!(Run::next(&db, 102, Location::Host)?.is_none());
        db.resolve("a", "first", false)?;
        let next = Run::next(&db, 102, Location::Host)?.unwrap();
        assert_eq!((next.job.as_str(), next.slot.as_str()), ("a", "second"));
        Ok(())
    }

    #[test]
    fn catch_up_and_retry_budgets_are_separate_and_cannot_be_renewed() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Db::open(&dir.path().join("test.db"))?;
        let job = job("daily");
        db.enqueue(&job, "missed", 100, 110, 100)?;
        assert!(Run::next(&db, 111, Location::Host)?.is_none());
        db.enqueue(&job, "valid", 120, 130, 129)?;
        let mut run = Run::next(&db, 130, Location::Host)?.unwrap();
        run.begin_checks(&db, 130)?;
        assert_eq!(run.deadline, 140);
        run.wait_ready(&db, "offline", 130)?;
        assert!(Run::next(&db, 134, Location::Host)?.is_none());
        let mut run = Run::next(&db, 135, Location::Host)?.unwrap();
        run.begin_checks(&db, 135)?;
        assert_eq!(run.deadline, 140);
        run.wait_ready(&db, "still offline", 135)?;
        let mut run = Run::next(&db, 140, Location::Host)?.unwrap();
        run.begin_checks(&db, 140)?;
        run.wait_ready(&db, "offline until cutoff", 140)?;
        let row: (String, i64, i64) = db.0.query_row(
            "SELECT state,attempts,preflight_waits FROM runs WHERE slot='valid'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        assert_eq!(row, ("expired".into(), 0, 3));
        Ok(())
    }

    #[test]
    fn migrates_existing_queue_and_accepts_bounded_windows_markers() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("old.db");
        let old = Connection::open(&path)?;
        old.execute_batch("CREATE TABLE runs(job TEXT,slot TEXT,scheduled_at INTEGER,available_at INTEGER,deadline INTEGER,attempts INTEGER DEFAULT 0,state TEXT,detail TEXT DEFAULT '',updated_at INTEGER,PRIMARY KEY(job,slot));
            INSERT INTO runs VALUES('demo','old',100,100,200,2,'waiting','old detail',100);")?;
        drop(old);
        let db = Db::open(&path)?;
        let mut run = Run::next(&db, 105, Location::Host)?.unwrap();
        assert_eq!((run.attempts, run.preflight_waits), (2, 0));
        assert!(run.begin_checks(&db, 105)?);
        assert_eq!(run.deadline, 200);
        let marker = dir.path().join("ready");
        assert!(!marker_ready(&marker));
        fs::write(&marker, b"\xff\xfer\0e\0a\0d\0y\0\r\0\n\0")?;
        assert!(marker_ready(&marker));
        fs::write(&marker, [b' '; 257])?;
        assert!(!marker_ready(&marker));
        Ok(())
    }

    #[test]
    fn database_deduplicates_and_survives_reopening() -> Result<()> {
        let files = tempfile::tempdir()?;
        let path = files.path().join("db.sqlite");
        let job: Job = serde_json::from_value(json!({
            "id":"demo","name":"Demo","action":{"kind":"project","command":{"program":"./demo"}}
        }))?;
        let db = Db::open(&path)?;
        assert!(db.enqueue(&job, "daily-2026-01-01", 100, 1000, 120)?);
        drop(db);
        let db = Db::open(&path)?;
        assert!(!db.enqueue(&job, "daily-2026-01-01", 100, 1000, 121)?);
        assert_eq!(
            Run::next(&db, 122, Location::Host)?.unwrap().slot,
            "daily-2026-01-01"
        );
        Ok(())
    }
}
