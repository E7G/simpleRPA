//! Real process/window-message test. It is opt-in and restricted to an isolated GitHub Actions
//! Windows VM. A normal cargo test on someone's PC cannot open windows or generate input.
#![cfg(windows)]

use anyhow::{ensure, Result};
use serde_json::{json, Value};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
    process::{Child, Command, Output},
    ptr::null_mut,
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::WindowsAndMessaging::*,
};

const FIXTURE_ENABLE: &str = "start-test-window.json";
const EVENT: &str = "native-events.log";
const EXPECTED_TITLE: &str = "simpleRPA isolated test target 6c805a5c";

fn enabled() -> bool {
    std::env::var("SIMPLERPA_TEST_NATIVE_GUI").as_deref() == Ok("1")
        && std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
}

fn record(entry: &str) -> std::io::Result<()> {
    let mut file = OpenOptions::new().create(true).append(true).open(EVENT)?;
    writeln!(file, "{entry}")
}

unsafe extern "system" fn fixture_proc(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_LBUTTONUP => {
            let _ = record("tap-left");
            0
        }
        WM_RBUTTONUP => {
            let _ = record("tap-right");
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, message, w, l) },
    }
}

#[test]
fn native_application_fixture() -> Result<()> {
    if !enabled() || !Path::new(FIXTURE_ENABLE).is_file() {
        return Ok(());
    }
    let startup: Value = serde_json::from_slice(&fs::read(FIXTURE_ENABLE)?)?;
    ensure!(startup["fixture"] == true, "bad test sentinel");
    let class: Vec<u16> = "SimpleRPASyntheticFixture\0".encode_utf16().collect();
    let title: Vec<u16> = EXPECTED_TITLE.encode_utf16().chain([0]).collect();
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        ensure!(!instance.is_null(), "no native test module handle");
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(fixture_proc),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        ensure!(
            RegisterClassW(&wc) != 0,
            "could not register fixture window"
        );
        let win = CreateWindowExW(
            WS_EX_NOACTIVATE,
            class.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW,
            120,
            110,
            240,
            240,
            null_mut(),
            null_mut(),
            instance,
            std::ptr::null(),
        );
        ensure!(!win.is_null(), "could not open fixture window");
        ShowWindow(win, SW_SHOWNOACTIVATE);
        record("start")?;
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

struct Owned(Child);
impl Drop for Owned {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn finish(o: Output) -> Result<Value> {
    ensure!(
        o.status.success(),
        "{} {}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    if o.stdout.is_empty() {
        Ok(Value::Null)
    } else {
        Ok(serde_json::from_slice(&o.stdout)?)
    }
}

fn wait_for(path: &Path, msg: &str) -> Result<()> {
    let start = Instant::now();
    while !fs::read_to_string(path).is_ok_and(|v| v.contains(msg)) {
        ensure!(
            start.elapsed() < Duration::from_secs(12),
            "fixture did not observe {msg}"
        );
        thread::sleep(Duration::from_millis(40));
    }
    Ok(())
}

#[test]
fn approved_app_and_actual_legacy_inputs_run_once_per_slot_in_the_ci_vm() -> Result<()> {
    if !enabled() {
        return Ok(());
    }
    let d = tempfile::tempdir()?;
    let paths = d.path();
    let marker = paths.join(FIXTURE_ENABLE);
    let event = paths.join(EVENT);
    let cfg = paths.join("local.json");
    let script = paths.join("old.rpa.json");
    fs::write(&marker, br#"{"fixture":true}"#)?;
    fs::write(&cfg, br#"{"database":"local.sqlite","jobs":[]}"#)?;
    fs::write(
        &script,
        serde_json::to_vec(&json!({"actions":[
            {"action_type":"mouse_click_relative","params":{"x":9,"y":15}},
            {"action_type":"mouse_right_click","use_relative_coords":true,"params":{"x":15,"y":17}},
            {"action_type":"wait","params":{"seconds":0.25}}
        ]}))?,
    )?;

    let fixture = std::env::current_exe()?;
    let caller = || {
        let mut c = Command::new(env!("CARGO_BIN_EXE_simplerpa"));
        c.arg("--config").arg(&cfg).current_dir(paths);
        c
    };
    let import = || {
        let mut c = caller();
        c.arg("import-legacy")
            .arg(&script)
            .args([
                "--id",
                "native-test",
                "--title",
                EXPECTED_TITLE,
                "--location",
                "host",
                "--isolated-vm",
                "--launch-exe",
            ])
            .arg(&fixture)
            .args([
                "--launch-arg=--exact",
                "--launch-arg=native_application_fixture",
                "--launch-arg=--nocapture",
                "--launch-cwd",
            ])
            .arg(paths)
            .args(["--launch-delay", "0.1", "--approve-launch"]);
        c
    };
    let preview = finish(import().output()?)?;
    assert_eq!(preview["ready"], true, "{preview}");
    let rev = preview["revision"].as_str().unwrap();
    assert_eq!(
        finish(
            import()
                .args(["--apply", "--expected-revision", rev])
                .output()?
        )?["applied"],
        true
    );

    // A ready exact window preexists; the approved startup must not start a second copy.
    let prior = Owned(
        Command::new(&fixture)
            .args(["--exact", "native_application_fixture", "--nocapture"])
            .current_dir(paths)
            .spawn()?,
    );
    wait_for(&event, "start")?;
    finish(
        caller()
            .args(["enqueue", "native-test", "--require-location", "host"])
            .output()?,
    )?;
    finish(
        caller()
            .args(["serve", "--once", "--isolated-worker"])
            .output()?,
    )?;
    wait_for(&event, "tap-right")?;
    assert_eq!(
        fs::read_to_string(&event)?.lines().collect::<Vec<_>>(),
        ["start", "tap-left", "tap-right"]
    );
    drop(prior); // test-owned window only

    // Next daily slot starts precisely one safe native process, before sending window actions.
    let now = chrono::Utc::now().format("%H:%M").to_string();
    finish(
        caller()
            .args([
                "schedule",
                "native-test",
                "--time",
                &now,
                "--timezone",
                "UTC",
            ])
            .output()?,
    )?;
    finish(
        caller()
            .args(["serve", "--once", "--isolated-worker"])
            .output()?,
    )?;
    finish(
        caller()
            .args(["serve", "--once", "--isolated-worker"])
            .output()?,
    )?;
    assert_eq!(
        fs::read_to_string(&event)?.lines().collect::<Vec<_>>(),
        [
            "start",
            "tap-left",
            "tap-right",
            "start",
            "tap-left",
            "tap-right"
        ]
    );
    let status = finish(caller().arg("status").output()?)?;
    let runs = status["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2);
    assert!(runs.iter().all(|r| r["state"] == "submitted"));
    Ok(())
}
