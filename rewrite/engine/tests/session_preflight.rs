use serde_json::{json, Value};
use std::{fs, path::Path, process::Command};
use tempfile::TempDir;

fn cli(config: &Path, args: &[&str]) -> Value {
    let result = Command::new(env!("CARGO_BIN_EXE_simplerpa"))
        .arg("--config")
        .arg(config)
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    if result.stdout.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&result.stdout).unwrap()
    }
}

#[test]
fn session_preflight_does_not_initialize_a_queue_and_reads_existing_counts() {
    let fixture = TempDir::new().unwrap();
    let config = fixture.path().join("local.json");
    let queue_dir = fixture.path().join("queue");
    let db = queue_dir.join("runs.sqlite");
    fs::write(
        &config,
        serde_json::to_vec(&json!({
            "database":"queue/runs.sqlite",
            "child_session":{"helper":"must-not-start.exe","auto_connect":false},
            "jobs":[{
                "id":"candidate",
                "name":"Synthetic queue test",
                "location":"child_session",
                "action":{"kind":"project","command":{"program":"not-run.exe"}}
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    let original = fs::read(&config).unwrap();
    let fresh = cli(&config, &["session", "preflight"]);
    assert_eq!(fresh["controller_live"], false);
    assert_eq!(fresh["agent_ready"], false);
    assert_eq!(fresh["queued_count"], 0);
    assert_eq!(fresh["in_flight_count"], 0);
    assert_ne!(fresh["state"], "ready");
    assert!(
        !queue_dir.exists(),
        "read-only preflight created queue files"
    );

    // Enqueue is a deliberate write to the temporary database, not a worker launch.
    cli(
        &config,
        &[
            "enqueue",
            "candidate",
            "--require-location",
            "child-session",
        ],
    );
    let before = fs::read(&db).unwrap();
    let queued = cli(&config, &["session", "preflight"]);
    assert_eq!(queued["queued_count"], 1);
    assert_eq!(queued["in_flight_count"], 0);
    assert_eq!(queued["agent_ready"], false);
    assert_eq!(fs::read(&db).unwrap(), before);
    assert_eq!(fs::read(&config).unwrap(), original);
}
