use crate::{
    config::{Action, Command, Config, Job, Schedule},
    legacy::Plan,
    process::{invoke, Scope},
    session::{self, Location, Worker},
    target::Target,
    visual::{Observation, Visual},
};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Duration as Dates, LocalResult, TimeZone, Utc};
use fs2::FileExt;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};
use std::{
    fs,
    fs::OpenOptions,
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
        let has_location = {
            let mut columns = migration.prepare("PRAGMA table_info(runs)")?;
            let names = columns
                .query_map([], |row| row.get::<_, String>(1))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            names.iter().any(|name| name == "location")
        };
        if !has_location {
            migration.execute(
                "ALTER TABLE runs ADD COLUMN location TEXT NOT NULL DEFAULT 'host'",
                [],
            )?;
        }
        migration.execute_batch(
            "CREATE TABLE IF NOT EXISTS job_locations(job TEXT PRIMARY KEY, location TEXT NOT NULL);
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
        let changed = self.0.execute(
            "INSERT INTO job_locations(job,location) SELECT ?1,?2 WHERE NOT EXISTS (
                SELECT 1 FROM runs WHERE job=?1 AND state IN ('queued','waiting','running')
             ) ON CONFLICT(job) DO UPDATE SET location=excluded.location",
            params![job.id, location.key()],
        )?;
        ensure!(changed == 1, "请等待该任务的队列记录结束，再切换执行位置");
        Ok(())
    }

    pub fn child_busy(&self) -> Result<bool> {
        Ok(self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM runs WHERE location='child_session' AND state='running')",
            [],
            |r| r.get(0),
        )?)
    }

    fn enqueue(&self, job: &Job, slot: &str, at: i64, deadline: i64, now: i64) -> Result<bool> {
        Ok(self.0.execute(
            "INSERT INTO runs(job,slot,scheduled_at,available_at,deadline,state,updated_at,location)
             VALUES(?1,?2,?3,?4,?5,'queued',?4,coalesce((SELECT location FROM job_locations WHERE job=?1),?6))
             ON CONFLICT(job,slot) DO NOTHING",
            params![job.id, slot, at, now, deadline, job.location.key()],
        )? == 1)
    }

    pub fn manual(&self, job: &Job) -> Result<()> {
        let now = Utc::now().timestamp();
        let changed = self.0.execute(
            "INSERT INTO runs(job,slot,scheduled_at,available_at,deadline,state,updated_at,location)
             SELECT ?1,?2,?3,?3,?4,'queued',?3,coalesce((SELECT location FROM job_locations WHERE job=?1),?5) WHERE NOT EXISTS (
                 SELECT 1 FROM runs WHERE job=?1 AND state IN ('queued','waiting','running')
             ) ON CONFLICT(job,slot) DO NOTHING",
            params![
                job.id,
                format!("manual-{now}"),
                now,
                now + job.retry_window_seconds as i64,
                job.location.key(),
            ],
        )?;
        ensure!(changed == 1, "任务已在队列中或刚刚已提交");
        Ok(())
    }

    pub fn status(&self, config: &Config) -> Result<Value> {
        let jobs = config.jobs.iter().map(|j| -> Result<Value> {
            Ok(json!({"id":j.id,"name":j.name,"schedule":self.schedule(j)?,"isolated":j.action.isolated_only(),"location":self.location(j)?}))
        }).collect::<Result<Vec<_>>>()?;
        let mut query = self.0.prepare("SELECT job,slot,state,attempts,detail,updated_at,location FROM runs ORDER BY updated_at DESC, scheduled_at DESC LIMIT 100")?;
        let runs = query.query_map([], |r| Ok(json!({
            "job": r.get::<_, String>(0)?, "slot": r.get::<_, String>(1)?, "state": r.get::<_, String>(2)?,
            "attempts": r.get::<_, u32>(3)?, "detail":r.get::<_, String>(4)?, "updated_at":r.get::<_, i64>(5)?, "location":r.get::<_, String>(6)?
        })))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let seen: Option<i64> = self
            .0
            .query_row("SELECT seen_at FROM worker WHERE id=1", [], |r| r.get(0))
            .optional()?;
        let wmpf = config
            .wmpf
            .as_ref()
            .filter(|w| w.enabled)
            .map(|w| json!({"listening":w.listening(),"port":w.cdp_port}));
        let heartbeat = self
            .0
            .query_row(
                "SELECT session,seen_at FROM child_worker WHERE id=1",
                [],
                |row| Ok((row.get::<_, u32>(0)?, row.get::<_, i64>(1)?)),
            )
            .optional()?;
        let child = session::status(config.child_session.as_ref(), &config.database, heartbeat);
        Ok(
            json!({"jobs": jobs, "runs":runs, "worker_seen_at":seen, "wmpf":wmpf, "child_session":child}),
        )
    }
}

struct Run {
    job: String,
    slot: String,
    attempts: u32,
    deadline: i64,
}

impl Run {
    fn next(db: &Db, now: i64, location: Location) -> Result<Option<Self>> {
        Ok(db
            .0
            .query_row(
                "SELECT job,slot,attempts,deadline FROM runs WHERE state IN ('queued','waiting')
            AND available_at<=?1 AND deadline>=?1 AND location=?2 ORDER BY available_at,scheduled_at,job LIMIT 1",
                params![now, location.key()],
                |r| {
                    Ok(Self {
                        job: r.get(0)?,
                        slot: r.get(1)?,
                        attempts: r.get(2)?,
                        deadline: r.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    fn save(&self, db: &Db, state: &str, detail: &str, at: i64) -> Result<()> {
        db.0.execute(
            "UPDATE runs SET state=?1, detail=?2, available_at=?3, attempts=?4, updated_at=?5
            WHERE job=?6 AND slot=?7 AND state NOT IN ('expired','review')",
            params![
                state,
                detail,
                at,
                self.attempts,
                Utc::now().timestamp(),
                self.job,
                self.slot
            ],
        )?;
        Ok(())
    }

    fn claim(&self, db: &Db, at: i64) -> Result<bool> {
        Ok(db.0.execute(
            "UPDATE runs SET state='running', detail='', attempts=?1, updated_at=?2
            WHERE job=?3 AND slot=?4 AND state IN ('queued','waiting') AND deadline>=?2",
            params![self.attempts, at, self.job, self.slot],
        )? == 1)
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
        Self::record(&db.0, worker)?;
        let thread = thread::spawn(move || {
            while receiver.recv_timeout(Duration::from_secs(3))
                == Err(mpsc::RecvTimeoutError::Timeout)
            {
                if worker.validate(&path).is_err() {
                    // The owner process dying closes the job object and ends its running command tree.
                    std::process::exit(31);
                }
                if let Err(error) = Self::record(&connection, worker) {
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

    fn record(connection: &Connection, worker: Worker) -> Result<()> {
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
    db.0.execute("UPDATE runs SET state='review', detail='执行器中断，需确认动作是否产生效果', updated_at=?1 WHERE state='running' AND location=?2",
        params![Utc::now().timestamp(), location.key()])?;
    let _heartbeat = Heartbeat::start(config.database.clone(), db, worker)?;
    if cfg!(windows)
        && !once
        && location == Location::Host
        && config
            .child_session
            .as_ref()
            .is_some_and(|settings| settings.auto_connect)
    {
        if let Err(error) = session::manage(
            config.child_session.as_ref(),
            path,
            &config.database,
            session::Command::Connect,
            false,
        ) {
            eprintln!("无法自动连接 Windows 子会话：{error:#}");
        }
    }
    let binary = std::env::current_exe()?;
    let path = path.canonicalize()?;
    loop {
        worker.validate(&config.database)?;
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
                    let deadline = last_start.max(at + job.retry_window_seconds as i64);
                    db.enqueue(job, &slot, at, deadline, now.timestamp())?;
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
        run.attempts += 1;
        if let Err(error) = job.check_network() {
            run.wait(db, job, &format!("{error:#}"))?;
            continue;
        }
        if let Some(file) = &job.ready_file {
            if !matches!(fs::read_to_string(config.directory.join(file)), Ok(text) if text.trim() == "ready")
            {
                run.wait(db, job, "更新标记尚未就绪")?;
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
                run.wait(db, job, &format!("更新或启动器尚未就绪：{code:?}"))?;
                continue;
            }
        }

        worker.validate(&config.database)?;
        if !run.claim(db, Utc::now().timestamp())? {
            continue;
        }
        let mut args = vec![
            "--config".into(),
            path.to_string_lossy().into_owned(),
            "execute".into(),
            job.id.clone(),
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
        } => {
            if cfg!(not(windows)) && matches!(target, crate::target::Target::Win32 { .. }) {
                return Err(permanent(anyhow::anyhow!("Win32 任务需要 Windows 执行器")));
            }
            let plan = Plan::load(script).map_err(permanent)?;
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
            plan.execute(target).map_err(review)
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
        Action::Legacy { script, launch, .. } => {
            Plan::load(script)?;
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
        let run = Run::next(&db, 121, Location::ChildSession)?.unwrap();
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
