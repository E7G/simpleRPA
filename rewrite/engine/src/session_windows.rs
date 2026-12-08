use super::*;
use anyhow::{bail, Context};
use serde_json::json;
use std::{
    fs, mem::size_of, os::windows::process::CommandExt, path::Path, process::Stdio, ptr::null_mut,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::CloseHandle,
    System::{
        RemoteDesktop::*,
        Threading::{GetCurrentProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    },
};

fn query<T: Copy>(session: u32, class: WTS_INFO_CLASS) -> Option<T> {
    let mut buffer = null_mut();
    let mut size = 0;
    unsafe {
        if WTSQuerySessionInformationW(null_mut(), session, class, &mut buffer, &mut size) == 0 {
            return None;
        }
        let result = (!buffer.is_null() && size as usize >= size_of::<T>())
            .then(|| buffer.cast::<T>().read_unaligned());
        WTSFreeMemory(buffer.cast());
        result
    }
}

fn process_session(pid: u32) -> Option<u32> {
    let mut id = 0;
    (unsafe { ProcessIdToSessionId(pid, &mut id) } != 0).then_some(id)
}

pub fn verify(child: Child, database: &Path) -> Result<()> {
    let id = process_session(unsafe { GetCurrentProcessId() }).context("无法读取执行器所在会话")?;
    let protocol = query(id, WTSClientProtocolType).context("无法读取会话协议")?;
    let active = query::<WTS_CONNECTSTATE_CLASS>(id, WTSConnectState) == Some(WTSActive);
    let console = unsafe { WTSGetActiveConsoleSessionId() };
    validate_ids(child, id, console, protocol, active)?;
    let report = inspect(database);
    let pid = report
        .get("pid")
        .and_then(Value::as_u64)
        .and_then(|pid| u32::try_from(pid).ok());
    ensure!(
        child.parent == console
            && report.get("session").and_then(Value::as_u64) == Some(child.id.into())
            && report.get("parent").and_then(Value::as_u64) == Some(child.parent.into())
            && report.get("state").and_then(Value::as_str) == Some("connected")
            && pid.is_some_and(|pid| live_in_session(pid, child.parent))
            && fresh(&report),
        "未取得本机子会话控制器对当前会话的有效确认"
    );
    Ok(())
}

fn fresh(report: &Value) -> bool {
    report
        .get("updated_at")
        .and_then(Value::as_i64)
        .is_some_and(|time| (0..=12).contains(&(chrono::Utc::now().timestamp() - time)))
}

fn live_in_session(pid: u32, expected: u32) -> bool {
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return false;
    }
    let session = process_session(pid);
    unsafe {
        CloseHandle(handle);
    }
    session == Some(expected)
}

pub fn state_path(database: &Path) -> PathBuf {
    database.with_extension("child-session.json")
}

fn child_id() -> Option<u32> {
    let mut id = 0;
    (unsafe { WTSGetChildSessionId(&mut id) } != 0 && id > 0 && id != u32::MAX).then_some(id)
}

fn inspect(database: &Path) -> Value {
    fs::read(state_path(database))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(Value::Null)
}

pub fn status(
    settings: Option<&Settings>,
    database: &Path,
    heartbeat: Option<(u32, i64)>,
) -> Value {
    let mut enabled = 0;
    let supported = unsafe { WTSIsChildSessionsEnabled(&mut enabled) } != 0;
    let session = child_id()
        .filter(|id| query::<WTS_CONNECTSTATE_CLASS>(*id, WTSConnectState) == Some(WTSActive));
    let report = inspect(database);
    let matching_agent = heartbeat.filter(|(id, at)| {
        Some(*id) == session && (0..=12).contains(&(chrono::Utc::now().timestamp() - at))
    });
    let parent = process_session(unsafe { GetCurrentProcessId() });
    let controller_live = report
        .get("pid")
        .and_then(Value::as_u64)
        .and_then(|pid| u32::try_from(pid).ok())
        .is_some_and(|pid| parent.is_some_and(|id| live_in_session(pid, id)) && fresh(&report));
    json!({
        "supported": supported,
        "configured": settings.is_some(),
        "helper_ready": settings.is_some_and(|s| s.helper.is_file()),
        "enabled": enabled != 0,
        "session_id": session,
        "agent_ready": controller_live && matching_agent.is_some(),
        "agent_seen_at": matching_agent.map(|(_, at)| at),
        "controller_live": controller_live,
        "state": report.get("state"),
        "detail": report.get("detail"),
        "preview": controller_live && report.get("preview") == Some(&Value::Bool(true)),
        "width":settings.map(|s| s.width),
        "height":settings.map(|s| s.height),
    })
}

pub fn manage(
    settings: Option<&Settings>,
    config: &Path,
    database: &Path,
    command: Command,
    prompt: bool,
) -> Result<()> {
    let settings = settings.context("请先配置 child_session.helper")?;
    ensure!(
        settings.helper.is_file(),
        "未找到子会话控制器：{}",
        settings.helper.display()
    );
    let config = config.canonicalize()?;
    let runner = std::env::current_exe()?;
    let database = database.canonicalize()?;
    let report = state_path(&database);
    let name = match command {
        Command::Connect => "connect",
        Command::Preview => "preview",
        Command::Hide => "hide",
        Command::Disconnect => "disconnect",
        Command::Enable => "enable",
    };
    let mut process = std::process::Command::new(&settings.helper);
    process
        .arg(name)
        .arg(&config)
        .arg(&runner)
        .arg(&report)
        .arg(settings.width.to_string())
        .arg(settings.height.to_string())
        .arg(if prompt { "prompt" } else { "default" })
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x08000000);
    let mut child = process.spawn().context("启动 Windows 子会话控制器")?;
    if matches!(command, Command::Connect | Command::Enable) {
        return Ok(());
    }
    let start = std::time::Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(
                status.success(),
                "子会话控制器未响应或拒绝了请求，请查看会话状态"
            );
            return Ok(());
        }
        if start.elapsed() >= Duration::from_secs(5) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("等待子会话控制器响应超时");
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}
