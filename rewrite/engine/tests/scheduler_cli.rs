use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    fs,
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

const ENGINE: &str = env!("CARGO_BIN_EXE_simplerpa");

struct Harness {
    _dir: TempDir,
    config: PathBuf,
    db: PathBuf,
}

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("space 工作.json");
        let db = dir.path().join("runs.sqlite");
        Self {
            _dir: dir,
            config,
            db,
        }
    }

    fn configure(&self, jobs: Value) {
        fs::write(
            &self.config,
            json!({"database":self.db,"jobs":jobs}).to_string(),
        )
        .unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(ENGINE)
            .arg("--config")
            .arg(&self.config)
            .args(args)
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) -> Vec<u8> {
        let o = self.run(args);
        assert!(
            o.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        o.stdout
    }

    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_slice(&self.ok(args)).unwrap()
    }

    fn serve(&self) {
        self.ok(&["serve", "--once", "--isolated-worker"]);
    }
    fn row(&self) -> Value {
        self.json(&["status"])["runs"][0].clone()
    }
    fn accelerate_clock(&self) {
        Connection::open(&self.db)
            .unwrap()
            .execute("UPDATE runs SET available_at=0 WHERE state='waiting'", [])
            .unwrap();
    }
}

fn benign_job(id: &str, args: &[&str]) -> Value {
    // Use the same engine's --version as a local, read-only adapter; no desktop/credentials required.
    json!({"id":id,"name":id,"action":{"kind":"project","command":{"program":Path::new(ENGINE),"args":args}}})
}

#[test]
fn real_cli_recovers_after_network_and_update_with_zero_action_retries() {
    let h = Harness::new();
    let port = TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap();
    let mut job = benign_job("daily", &["--version"]);
    job["ready_file"] = json!("update.flag");
    job["network"] = json!(port.to_string());
    job["retry_limit"] = json!(0);
    job["retry_window_seconds"] = json!(180);
    h.configure(json!([job]));
    h.ok(&["enqueue", "daily"]);
    assert!(!h.run(&["enqueue", "daily"]).status.success());
    h.serve();
    let row = h.row();
    assert_eq!(row["state"], "waiting");
    assert_eq!(row["attempts"], 0);
    assert_eq!(row["preflight_waits"], 1);
    assert!(row["detail"].as_str().unwrap().contains("网络"));
    // Test-only virtual clock for retry eligibility; each worker itself exits and restarts.
    let _listener = TcpListener::bind(port).unwrap();
    h.accelerate_clock();
    h.serve();
    let row = h.row();
    assert_eq!(row["state"], "waiting");
    assert_eq!(row["attempts"], 0);
    assert_eq!(row["preflight_waits"], 2);
    assert!(row["detail"].as_str().unwrap().contains("更新"));
    fs::write(
        h.config.parent().unwrap().join("update.flag"),
        b"\xef\xbb\xbfready\r\n",
    )
    .unwrap();
    h.accelerate_clock();
    h.serve();
    assert_eq!(h.row()["state"], "done");
    assert_eq!(h.row()["attempts"], 1);
    h.serve();
    assert_eq!(h.row()["attempts"], 1);
    let e = h.json(&["history", "daily"]);
    let events = e["events"].as_array().unwrap();
    assert_eq!(events.first().unwrap()["state"], "done");
    assert_eq!(events.last().unwrap()["state"], "queued");
    assert_eq!(
        events
            .iter()
            .filter(|event| event["state"] == "running")
            .count(),
        1
    );
}

#[test]
fn maintenance_persists_and_releases_only_on_explicit_resume() {
    let h = Harness::new();
    h.configure(json!([benign_job("once", &["--version"])]));
    assert_eq!(
        h.json(&["maintenance", "pause"]),
        json!({"paused":true,"in_flight":0,"drained":true})
    );
    h.ok(&["enqueue", "once"]);
    h.serve();
    assert_eq!(h.row()["state"], "queued");
    assert_eq!(h.json(&["status"])["maintenance"]["paused"], true);
    h.json(&["maintenance", "resume"]);
    h.serve();
    assert_eq!(h.row()["state"], "done");
}

#[test]
fn uncertain_adapter_exit_requires_resolution_without_implicit_replay() {
    let h = Harness::new();
    h.configure(json!([benign_job("uncertain", &["--no-such-option"])]));
    h.ok(&["enqueue", "uncertain"]);
    h.serve();
    let status = h.json(&["status"]);
    let row = &status["reviews"][0];
    assert_eq!(row["job"], "uncertain");
    let slot = row["slot"].as_str().unwrap();
    assert!(!h.run(&["enqueue", "uncertain"]).status.success());
    h.serve();
    assert_eq!(h.row()["attempts"], 1);
    h.ok(&["resolve", "uncertain", slot, "--outcome", "skipped"]);
    assert_eq!(h.row()["state"], "skipped");
    assert!(h.json(&["status"])["reviews"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(!h
        .run(&["resolve", "uncertain", slot, "--outcome", "done"])
        .status
        .success());
    assert_eq!(
        h.json(&["history", "uncertain"])["events"][0]["state"],
        "skipped"
    );
}
