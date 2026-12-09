//! No real app, Microsoft session, game or host input is used in these process-level tests.
use anyhow::Result;
use serde_json::{json, Value};
use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

struct Fixture {
    dir: TempDir,
    cfg: PathBuf,
    queue: PathBuf,
    draft: PathBuf,
}
impl Fixture {
    fn new() -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let cfg = dir.path().join("local.json");
        let queue = dir.path().join("task.scripts.json");
        let draft = dir.path().join("draft.json");
        write(
            &cfg,
            &json!({"database":"test.sqlite","jobs":[],"user_setting":{"preserve":"内容"},
            "child_session":{"helper":"not-used.exe","width":1280,"height":800}}),
        )?;
        for (file, x) in [("A.rpa.json", 11), ("B.rpa.json", 29)] {
            write(
                &dir.path().join(file),
                &json!({"actions":[{"action_type":"mouse_click_relative",
                "params":{"x":x,"y":1},"window_title":"合成测试窗口"}]}),
            )?;
        }
        write(
            &queue,
            &json!({
                "scripts":[{"path":"C:\\old\\A.rpa.json","name":"A"},
                    {"path":"./B.rpa.json","name":"B","enabled":false},
                    {"path":"C:\\old\\absent.rpa.json","name":"disabled","enabled":false}],
                "speed":1.,"repeat":1,"hide_taskbar":true, "window":{"hwnd":42,"title":"合成测试窗口"}
            }),
        )?;
        write(
            &draft,
            &json!({"speed":2.0,"repeat":2,"entries":[
            {"index":1,"enabled":true,"repeat":2,"delay_before":4.0}, {"index":0}]}),
        )?;
        Ok(Self {
            dir,
            cfg,
            queue,
            draft,
        })
    }
    fn command(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_simplerpa"));
        c.arg("--config").arg(&self.cfg);
        c
    }
    fn run(&self, args: &[&str]) -> Result<Output> {
        Ok(self.command().args(args).output()?)
    }
    fn run_import(&self, path: &Path, extra: &[&OsStr]) -> Result<Output> {
        Ok(self
            .command()
            .arg("import-legacy")
            .arg(path)
            .args(extra)
            .output()?)
    }
    fn imported(&self, extra: &[&OsStr]) -> Result<Value> {
        let mut args = vec![OsStr::new("--draft"), self.draft.as_os_str()];
        args.extend_from_slice(extra);
        parsed(self.run_import(&self.queue, &args)?)
    }
}
fn write(path: &Path, json: &Value) -> Result<()> {
    fs::write(path, serde_json::to_vec_pretty(json)?)?;
    Ok(())
}
fn parsed(o: Output) -> Result<Value> {
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    Ok(serde_json::from_slice(&o.stdout)?)
}

#[test]
fn apply_reloads_saved_queue_and_enqueues_only_at_the_approved_location() -> Result<()> {
    let f = Fixture::new()?;
    let base = fs::read(&f.cfg)?;
    let v = f.imported(&[])?;
    assert_eq!(v["ready"], true, "{v}");
    assert_eq!(v["applied"], false);
    assert_eq!(v["source_kind"], "queue");
    assert_eq!(v["location"], "child_session");
    assert_eq!(v["entries"][0]["name"], "B");
    assert_eq!(v["entries"][1]["name"], "A");
    assert_eq!(v["entries"][2]["enabled"], false);
    assert_eq!(v["entries"][2]["resolved_path"], Value::Null);
    assert_eq!(fs::read(&f.cfg)?, base);
    assert!(!f.dir.path().join("test.sqlite").exists());
    let revision = OsStr::new(v["revision"].as_str().unwrap());
    let applied = f.imported(&[
        OsStr::new("--apply"),
        OsStr::new("--expected-revision"),
        revision,
    ])?;
    assert_eq!(applied["applied"], true, "{applied}");
    let after: Value = serde_json::from_slice(&fs::read(&f.cfg)?)?;
    assert_eq!(after["user_setting"]["preserve"], "内容");
    assert_eq!(after["jobs"][0]["schedule"], Value::Null);
    let id = v["job_id"].as_str().unwrap();
    assert!(f.run(&["verify", id])?.status.success());
    let trace = parsed(f.run(&["rehearse", id])?)?;
    assert_eq!(trace["input_sent"], false);
    assert_eq!(
        trace["trace"]["clicks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["x"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [29, 29, 11, 29, 29, 11]
    );
    assert!((trace["trace"]["simulated_wait_seconds"].as_f64().unwrap() - 4.0).abs() < 1e-8);
    assert!(!f.dir.path().join("test.sqlite").exists());
    assert!(!f.run(&["location", id, "host"])?.status.success());
    assert!(!f
        .run(&["enqueue", id, "--require-location", "host"])?
        .status
        .success());
    assert!(f
        .run(&["enqueue", id, "--require-location", "child-session"])?
        .status
        .success());
    assert!(!f
        .run(&["enqueue", id, "--require-location", "child-session"])?
        .status
        .success());
    let status = parsed(f.run(&["status"])?)?;
    assert_eq!(status["runs"][0]["location"], "child_session");
    Ok(())
}

#[test]
fn stale_config_or_resource_never_mutates_configuration() -> Result<()> {
    let f = Fixture::new()?;
    let p = f.imported(&[])?;
    let revision = OsStr::new(p["revision"].as_str().unwrap());
    fs::write(&f.cfg, [fs::read(&f.cfg)?.as_slice(), b"\n"].concat())?;
    let changed = fs::read(&f.cfg)?;
    assert_eq!(
        f.imported(&[
            OsStr::new("--apply"),
            OsStr::new("--expected-revision"),
            revision
        ])?["applied"],
        false
    );
    assert_eq!(fs::read(&f.cfg)?, changed);
    let next = f.imported(&[])?;
    let revision = OsStr::new(next["revision"].as_str().unwrap());
    let path = f.dir.path().join("A.rpa.json");
    fs::write(&path, [fs::read(&path)?.as_slice(), b"\n"].concat())?;
    assert_eq!(
        f.imported(&[
            OsStr::new("--apply"),
            OsStr::new("--expected-revision"),
            revision
        ])?["applied"],
        false
    );
    assert_eq!(fs::read(&f.cfg)?, changed);
    let next = f.imported(&[])?;
    let revision = OsStr::new(next["revision"].as_str().unwrap());
    assert_eq!(
        f.imported(&[
            OsStr::new("--apply"),
            OsStr::new("--expected-revision"),
            revision
        ])?["applied"],
        true
    );
    fs::write(&path, [fs::read(&path)?.as_slice(), b"\n"].concat())?;
    assert!(!f.run(&["verify", "legacy-task"])?.status.success());
    Ok(())
}

#[test]
fn old_command_registry_is_read_only_and_stale_or_shell_values_are_never_applied() -> Result<()> {
    let f = Fixture::new()?;
    let reg = f.dir.path().join("launch_commands.json");
    let starter = r#""Q:\missing\Example App.exe" --open="queued item""#;
    write(
        &reg,
        &json!({"commands":{
        "picked":{"id":"picked","name":"Native app","command":starter,"window_title_pattern":"partial","delay_after_launch":10.1},
        "shell":{"id":"shell","name":"Shell","command":"cmd /c echo THIS_IS_PRIVATE_RAW_SHELL"}}}),
    )?;
    let p = parsed(f.command().arg("legacy-commands").arg(&reg).output()?)?;
    assert_eq!(p["commands"][0]["id"], "picked");
    assert_eq!(
        p["commands"][0]["suggested_args"],
        json!(["--open=queued item"])
    );
    assert_eq!(p["commands"][0]["delay_after_launch"], 10.1);
    assert_eq!(p["commands"][1]["state"], "unsupported");
    assert!(!p.to_string().contains("THIS_IS_PRIVATE_RAW_SHELL"));
    let raw: Value = serde_json::from_slice(&fs::read(&f.queue)?)?;
    let mut q = raw;
    q["launch_command_id"] = json!("picked");
    write(&f.queue, &q)?;
    let missing = f.imported(&[])?;
    assert_eq!(missing["launch"]["state"], "unsupported");
    let p = f.imported(&[OsStr::new("--legacy-command-file"), reg.as_os_str()])?;
    assert_eq!(p["ready"], false);
    assert_eq!(p["launch"]["state"], "stale");
    let p = f.imported(&[
        OsStr::new("--legacy-command-file"),
        reg.as_os_str(),
        OsStr::new("--skip-launch"),
    ])?;
    assert_eq!(p["ready"], true, "{p}");
    assert_eq!(p["launch"]["state"], "skipped");
    assert!(!f.dir.path().join("test.sqlite").exists());
    Ok(())
}

#[test]
fn import_preflight_rejects_a_genuinely_missing_required_template() -> Result<()> {
    let f = Fixture::new()?;
    let invalid = f.dir.path().join("invalid.rpa.json");
    write(
        &invalid,
        &json!({"actions":[{"action_type":"image_check","params":{"image_path":"missing-template.png"}}]}),
    )?;
    let cfg = fs::read(&f.cfg)?;
    let p = parsed(f.run_import(&invalid, &[OsStr::new("--title"), OsStr::new("Test")])?)?;
    assert_eq!(p["ready"], false);
    assert!(p["errors"].to_string().contains("missing-template.png"));
    let q = parsed(f.run_import(
        &invalid,
        &[
            OsStr::new("--title"),
            OsStr::new("Test"),
            OsStr::new("--apply"),
            OsStr::new("--expected-revision"),
            OsStr::new(p["revision"].as_str().unwrap()),
        ],
    )?)?;
    assert_eq!(q["applied"], false);
    assert_eq!(fs::read(&f.cfg)?, cfg);
    Ok(())
}

#[cfg(unix)]
#[test]
fn scheduler_runs_a_trusted_fixture_once_per_manual_and_daily_slot_in_order() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new()?;
    let runner = f.dir.path().join("fake-adb");
    let program = f.dir.path().join("launch-test");
    let event = f.dir.path().join("events");
    // Explicit test-only local fixture, not a command imported from a legacy queue.
    fs::write(&runner,"#!/bin/sh\nif [ \"$3\" = get-state ]; then echo device; exit 0; fi\nif [ \"$3 $4 $5\" = 'shell input tap' ]; then printf 'tap-%s\\n' \"$6\" >> events; exit 0; fi\nexit 2\n")?;
    fs::write(&program, "#!/bin/sh\nprintf 'start\\n' >> events\n")?;
    for p in [&runner, &program] {
        fs::set_permissions(p, fs::Permissions::from_mode(0o700))?;
    }
    write(
        &f.cfg,
        &json!({"database":"test.sqlite","jobs":[{"id":"run","name":"benign fixture","action":{
        "kind":"legacy","script":"task.scripts.json","target":{"backend":"adb","adb":"./fake-adb","serial":"fake"},"launch":{"program":"./launch-test"}}}]}),
    )?;
    let log = |argv: &[&str]| f.command().args(argv).current_dir(f.dir.path()).output();
    assert!(log(&["enqueue", "run"])?.status.success());
    assert!(!log(&["enqueue", "run"])?.status.success());
    assert!(log(&["serve", "--once", "--isolated-worker"])?
        .status
        .success());
    let time = chrono::Utc::now().format("%H:%M").to_string();
    assert!(
        log(&["schedule", "run", "--time", &time, "--timezone", "UTC"])?
            .status
            .success()
    );
    assert!(log(&["serve", "--once", "--isolated-worker"])?
        .status
        .success());
    assert!(log(&["serve", "--once", "--isolated-worker"])?
        .status
        .success());
    assert_eq!(fs::read_to_string(event)?, "start\ntap-11\nstart\ntap-11\n");
    Ok(())
}

#[cfg(unix)]
#[test]
fn running_worker_picks_up_new_jobs_and_checks_the_config_revision_before_actions() -> Result<()> {
    use std::{
        os::unix::fs::PermissionsExt,
        process::{Child, Stdio},
        thread,
        time::{Duration, Instant},
    };
    struct Owned(Child);
    impl Drop for Owned {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let f = Fixture::new()?;
    let runner = f.dir.path().join("idle-test-adb");
    fs::write(&runner,"#!/bin/sh\nif [ \"$3\" = get-state ]; then echo device; else echo 'one tap' >> observed; fi\n")?;
    fs::set_permissions(&runner, fs::Permissions::from_mode(0o700))?;
    let mut start = f.command();
    let worker = Owned(
        start
            .arg("serve")
            .current_dir(f.dir.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let wait_for = |p: &Path| -> Result<()> {
        let start = Instant::now();
        while !p.is_file() {
            anyhow::ensure!(
                start.elapsed() < Duration::from_secs(10),
                "worker didn't create {}",
                p.display()
            );
            thread::sleep(Duration::from_millis(60));
        }
        Ok(())
    };
    wait_for(&f.dir.path().join("test.runner.lock"))?;
    let replacement = tempfile::NamedTempFile::new_in(f.dir.path())?;
    write(
        replacement.path(),
        &json!({"database":"test.sqlite","jobs":[
        {"id":"added","name":"New safe test job","action":{
            "kind":"legacy","script":"A.rpa.json","target":{"backend":"adb","adb":"./idle-test-adb","serial":"test"}
        }}]}),
    )?;
    replacement.persist(&f.cfg)?;
    let mut stale = f.command();
    let attempted = stale
        .args(["execute", "added", "--expected-config-revision", "stale"])
        .current_dir(f.dir.path())
        .output()?;
    assert_eq!(attempted.status.code(), Some(75));
    let target = f.dir.path().join("observed");
    assert!(!target.exists());
    assert!(f
        .run(&["enqueue", "added", "--require-location", "host"])?
        .status
        .success());
    wait_for(&target)?;
    let done = Instant::now();
    loop {
        let s = parsed(f.run(&["status"])?)?;
        if s["runs"][0]["state"] == "done" {
            break;
        }
        anyhow::ensure!(
            done.elapsed() < Duration::from_secs(10),
            "run not complete: {s}"
        );
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(fs::read_to_string(target)?, "one tap\n");
    drop(worker);
    Ok(())
}
