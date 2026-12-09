use super::*;
use anyhow::{bail, Context};
use serde_json::json;
use std::{
    io::{Read, Write},
    mem::{size_of, zeroed},
    os::windows::process::CommandExt,
    process::Stdio,
    ptr::null_mut,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, FILETIME, HANDLE, WAIT_TIMEOUT},
    Security::{EqualSid, GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER},
    System::{
        RemoteDesktop::*,
        Threading::{
            GetCurrentProcess, GetCurrentProcessId, GetProcessTimes, OpenProcess, OpenProcessToken,
            WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        },
    },
};

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CloseHandle(self.0) };
        }
    }
}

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

fn active_rdp(session: u32) -> bool {
    query::<WTS_CONNECTSTATE_CLASS>(session, WTSConnectState) == Some(WTSActive)
        && query::<u16>(session, WTSClientProtocolType) == Some(2)
}

fn console_process() -> Option<u32> {
    let id = process_session(unsafe { GetCurrentProcessId() })?;
    let console = unsafe { WTSGetActiveConsoleSessionId() };
    (id > 0 && id < u32::MAX && id == console && query::<u16>(id, WTSClientProtocolType) == Some(0))
        .then_some(id)
}

fn creation_time(process: HANDLE) -> Option<u64> {
    let mut created: FILETIME = unsafe { zeroed() };
    let mut exit = created;
    let mut kernel = created;
    let mut user = created;
    (unsafe { GetProcessTimes(process, &mut created, &mut exit, &mut kernel, &mut user) } != 0)
        .then(|| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

fn token_user(process: HANDLE) -> Option<Vec<usize>> {
    let mut token = OwnedHandle(null_mut());
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token.0) } == 0 {
        return None;
    }
    let mut bytes = 0;
    unsafe { GetTokenInformation(token.0, TokenUser, null_mut(), 0, &mut bytes) };
    if (bytes as usize) < size_of::<TOKEN_USER>() || bytes > 65_536 {
        return None;
    }
    let mut data = vec![0_usize; (bytes as usize).div_ceil(size_of::<usize>())];
    (unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            data.as_mut_ptr().cast(),
            bytes,
            &mut bytes,
        )
    } != 0)
        .then_some(data)
}

fn same_account(process: HANDLE) -> bool {
    let Some(left) = token_user(process) else {
        return false;
    };
    let Some(right) = token_user(unsafe { GetCurrentProcess() }) else {
        return false;
    };
    // The TOKEN_USER buffers own the SID pointers until EqualSid returns.
    let (a, b) = unsafe {
        (
            &*left.as_ptr().cast::<TOKEN_USER>(),
            &*right.as_ptr().cast::<TOKEN_USER>(),
        )
    };
    !a.User.Sid.is_null()
        && !b.User.Sid.is_null()
        && unsafe { EqualSid(a.User.Sid, b.User.Sid) } != 0
}

fn instance_is_live(pid: u32, started: u64, expected_session: u32) -> bool {
    if pid == 0 || started == 0 || expected_session == 0 {
        return false;
    }
    let handle = OwnedHandle(unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid,
        )
    });
    !handle.0.is_null()
        && (unsafe { WaitForSingleObject(handle.0, 0) } == WAIT_TIMEOUT)
        && creation_time(handle.0) == Some(started)
        && process_session(pid) == Some(expected_session)
        && same_account(handle.0)
}

pub fn verify(child: Child, database: &Path) -> Result<()> {
    let actual =
        process_session(unsafe { GetCurrentProcessId() }).context("无法读取执行器所在会话")?;
    let protocol = query(actual, WTSClientProtocolType).context("无法读取会话协议")?;
    let active = query::<WTS_CONNECTSTATE_CLASS>(actual, WTSConnectState) == Some(WTSActive);
    let console = unsafe { WTSGetActiveConsoleSessionId() };
    validate_ids(child, actual, console, protocol, active)?;
    ensure!(
        intent(database) == Some(true),
        "子会话已主动断开或连接许可不存在"
    );
    let report = controller(database).context("没有当前版本的子会话控制器租约")?;
    ensure!(
        report.permits(child, chrono::Utc::now().timestamp())
            && instance_is_live(report.pid, report.process_started, child.parent),
        "本机子会话租约、控制器进程或 Windows 账户校验失败"
    );
    Ok(())
}

fn state_path(database: &Path) -> PathBuf {
    database.with_extension("child-session.json")
}

fn suffix(database: &Path, tail: &str) -> PathBuf {
    let mut path = state_path(database).into_os_string();
    path.push(tail);
    path.into()
}

fn read_small(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let file = File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path, limit: u64) -> Option<T> {
    serde_json::from_slice(&read_small(path, limit)?).ok()
}

fn intent(database: &Path) -> Option<bool> {
    let bytes = read_small(&suffix(database, ".intent"), 32)?;
    match std::str::from_utf8(&bytes).ok()?.trim() {
        "connect" => Some(true),
        "stop" => Some(false),
        _ => None,
    }
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().context("没有子会话状态目录")?)?;
    temp.write_all(bytes)?;
    temp.flush()?;
    // All readers share delete; bounded retry for transient antivirus/NTFS locks.
    for attempt in 0..3 {
        match temp.persist(path) {
            Ok(_) => return Ok(()),
            Err(error) if attempt < 2 => {
                temp = error.file;
                std::thread::sleep(Duration::from_millis(30));
            }
            Err(error) => return Err(error).context("无法更新子会话状态"),
        }
    }
    unreachable!()
}

fn controller(database: &Path) -> Option<ControllerReport> {
    read_json(&state_path(database), 8192)
}

pub fn heartbeat(child: Child, database: &Path) -> Result<()> {
    let pid = unsafe { GetCurrentProcessId() };
    let started =
        creation_time(unsafe { GetCurrentProcess() }).context("无法读取子会话执行器进程时间")?;
    let beat = WorkerBeat {
        pid,
        process_started: started,
        seen_at: chrono::Utc::now().timestamp(),
        session: child.id,
        lease: child.lease.context("子会话执行器没有当前租约")?.to_string(),
    };
    atomic_write(&suffix(database, ".worker"), &serde_json::to_vec(&beat)?)
}

fn console_child(parent: u32) -> Option<u32> {
    let mut id = 0;
    let found = unsafe { WTSGetChildSessionId(&mut id) } != 0;
    (found && id > 0 && id < u32::MAX && id != parent && active_rdp(id)).then_some(id)
}

fn suspended(report: &ControllerReport) -> bool {
    matches!(report.state.as_str(), "error" | "auth_required")
        || matches!(
            report.reason_code.as_str(),
            "remote_closed" | "credentials_cancelled"
        )
}

fn message(reason: &str) -> &'static str {
    match reason {
        "not_configured" => "尚未配置 Windows 子会话。",
        "helper_missing" => "未找到子会话控制器，请使用相同版本的完整试用包。",
        "not_console" => "当前不是本机物理控制台；子会话不能从这里启动。",
        "not_supported" => "Windows 未提供本机子会话功能。",
        "not_enabled" => "Windows 子会话尚未启用。",
        "idle" => "子会话尚未连接。",
        "starting" => "正在启动子会话控制器。",
        "transport_connect" => "正在通过 Windows 连接本机独立桌面。",
        "waiting_for_activation" => "等待 Windows 登录并验证独立会话身份。",
        "verification_pending" => "没有当前的 Windows 子会话确认，任务尚未派发。",
        "waiting_worker" => "独立桌面已验证，等待子会话执行器心跳。",
        "worker_retry" => "正在重试启动子会话执行器，不会改用主桌面。",
        "worker_unavailable" => "Windows 未能启动子会话执行器，请检查任务计划程序。",
        "ready" => "独立桌面和子会话执行器均已验证，可以运行。",
        "transport_retry" => "本机 RDP 暂时中断，稍后尝试恢复。",
        "retry_exhausted" => "自动重连已达到上限，请检查 Windows 后重连。",
        "credentials_required" | "credential_dialog" => {
            "等待 Windows 凭据确认；请使用当前 Windows 账户。"
        }
        "credentials_cancelled" => "已取消认证，未自动重试。",
        "authentication_warning" => "Windows 正在检查认证，请打开预览查看系统提示。",
        "policy_denied" => "Windows 策略、服务器认证或账户权限阻止了连接，未自动重试。",
        "remote_closed" => "会话已断开或注销，未自动重连。",
        "user_disconnected" => "已主动断开，未自动重连。",
        "disconnecting" => "正在停止子会话执行器并断开连接。",
        "account_mismatch" => "无法确认子会话使用同一 Windows 账户，未启动执行器。",
        "control_channel_unavailable" => "子会话本地控制通道不可用，已停止派发。",
        "worker_policy_denied" => "Windows 任务计划程序拒绝了执行器请求，未自动重试。",
        "controller_stopped" => "控制器已退出，任务不会切到主桌面。",
        "rdp_unavailable" => "Windows RDP 控件不可用；没有在主桌面执行。",
        "connection_unconfirmed" => "Windows 未确认子会话就绪。请查看预览或使用 Windows 凭据重连。",
        "stale_controller" => "控制器无有效心跳，子会话暂停派发；请尝试重新连接。",
        _ => "Windows 子会话未就绪，没有在主桌面运行。",
    }
}

pub fn status(settings: Option<&Settings>, database: &Path) -> Value {
    let now = chrono::Utc::now().timestamp();
    let parent = console_process();
    let mut enabled = 0;
    let supported = unsafe { WTSIsChildSessionsEnabled(&mut enabled) } != 0;
    let enabled = enabled != 0;
    let configured = settings.is_some();
    let helper = settings.is_some_and(|s| s.helper.is_file());
    let wanted = intent(database);
    let busy = dispatch_busy(database);
    let report = controller(database);
    let controller = report.as_ref().filter(|report| {
        report.version == 2
            && Some(report.parent) == parent
            && fresh_at(report.updated_at, now)
            && instance_is_live(report.pid, report.process_started, report.parent)
    });
    let session = parent.and_then(console_child);
    let valid_child = session.zip(controller).and_then(|(session, controller)| {
        let lease = controller.lease.as_deref()?.parse().ok()?;
        let child = Child {
            id: session,
            parent: controller.parent,
            lease: Some(lease),
        };
        (wanted == Some(true) && controller.permits(child, now)).then_some((child, lease))
    });
    let raw_beat: Option<WorkerBeat> = read_json(&suffix(database, ".worker"), 2048);
    let matching_beat = raw_beat.filter(|beat| {
        valid_child.is_some_and(|(child, lease)| {
            beat.session == child.id
                && beat.lease == lease.to_string()
                && beat.seen_at > 0
                && beat.seen_at <= now
        })
    });
    let beat = matching_beat.as_ref().filter(|beat| {
        fresh_at(beat.seen_at, now)
            && instance_is_live(beat.pid, beat.process_started, beat.session)
    });
    let last_controller_seen = report
        .as_ref()
        .filter(|r| {
            r.version == 2 && Some(r.parent) == parent && r.updated_at > 0 && r.updated_at <= now
        })
        .map(|r| r.updated_at);
    let ready = supported && enabled && configured && helper && parent.is_some() && beat.is_some();
    let (state, reason) = if !supported {
        ("unsupported", "not_supported")
    } else if parent.is_none() {
        ("unsupported", "not_console")
    } else if !configured {
        ("idle", "not_configured")
    } else if !helper {
        ("error", "helper_missing")
    } else if !enabled {
        ("disabled", "not_enabled")
    } else if wanted == Some(false) {
        if controller.is_some_and(|r| r.state != "idle") {
            ("disconnecting", "disconnecting")
        } else {
            ("idle", "user_disconnected")
        }
    } else if ready {
        ("ready", "ready")
    } else if valid_child.is_some() {
        (
            "waiting_worker",
            if controller.is_some_and(|r| r.reason_code == "worker_retry") {
                "worker_retry"
            } else {
                "waiting_worker"
            },
        )
    } else if let Some(current) = controller {
        match current.state.as_str() {
            "connecting" | "reconnecting" | "auth_required" | "disconnecting" | "error"
            | "idle" => (current.state.as_str(), current.reason_code.as_str()),
            "connected" => ("connecting", "verification_pending"),
            _ => ("error", "stale_controller"),
        }
    } else if let Some(old) = report
        .as_ref()
        .filter(|r| r.version == 2 && Some(r.parent) == parent && suspended(r))
    {
        (old.state.as_str(), old.reason_code.as_str())
    } else if wanted == Some(true) {
        ("error", "stale_controller")
    } else {
        ("idle", "idle")
    };
    let local = parent.is_some() && helper && supported;
    let eligible = local && enabled;
    let preview = controller.is_some_and(|r| r.preview);
    let disconnect = eligible
        && !busy
        && (wanted == Some(true) || controller.is_some())
        && state != "disconnecting";
    json!({
        "supported":supported,"configured":configured,"helper_ready":helper,"enabled":enabled,
        "platform":"windows","physical_console":parent.is_some(),
        "session_id":valid_child.map(|(child,_)| child.id),
        "agent_ready":ready,"agent_seen_at":beat.as_ref().map(|b| b.seen_at),
        "heartbeat_seen_at":matching_beat.as_ref().map(|b| b.seen_at),
        "controller_live":controller.is_some(),"controller_seen_at":last_controller_seen,
        "state":state,"reason_code":reason,"message":message(reason),"detail":message(reason),
        "desired_connected":wanted==Some(true) && controller.is_none_or(|r| r.desired_connected),
        "credential_prompt_open":state=="auth_required" && reason=="credential_dialog" && controller.is_some(),
        "preview":preview,"preview_visible":preview,"busy":busy,
        "retry_attempt":controller.map_or(0, |r| r.retry_attempt.min(5)),
        "retry_after_seconds":controller.and_then(|r| r.retry_after_seconds.map(|s| s.min(45).saturating_sub((now-r.updated_at) as u32))),
        "native_code":controller.and_then(|r| r.native_code),
        "extended_code":controller.and_then(|r| r.extended_code),
        "can_enable":local && !enabled,
        "can_connect":eligible && !busy && !matches!(state,"ready"|"connecting"|"reconnecting"|"waiting_worker"|"disconnecting"),
        "can_prompt":eligible && !busy && !matches!(state,"ready"|"waiting_worker"|"disconnecting")
            && !matches!(reason,"credential_dialog"|"authentication_warning"),
        "can_disconnect":disconnect,"can_preview":eligible && controller.is_some() && state!="disconnecting",
        "width":settings.map(|s|s.width),"height":settings.map(|s|s.height),
    })
}

pub fn manage(
    settings: Option<&Settings>,
    config: &Path,
    database: &Path,
    command: Command,
    prompt: bool,
    automatic: bool,
) -> Result<()> {
    let settings = settings.context("请先配置 child_session.helper")?;
    ensure!(
        console_process().is_some(),
        "当前不是 Windows 本机物理控制台"
    );
    ensure!(settings.helper.is_file(), "未找到当前版本的子会话控制器");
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
        Command::Preflight => bail!("请通过 CLI 读取子会话预检"),
    };
    let _control = if matches!(command, Command::Connect | Command::Disconnect) {
        let gate = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(suffix(&database, ".control-lock"))?;
        fs2::FileExt::try_lock_exclusive(&gate).context("子会话连接状态正在切换，请稍后重试")?;
        Some(gate)
    } else {
        None
    };
    if automatic
        && (intent(&database) == Some(false)
            || controller(&database).as_ref().is_some_and(suspended))
    {
        return Ok(());
    }
    let _dispatch = if matches!(command, Command::Disconnect) {
        Some(lock_dispatch(&database).context("子会话有检查或运行中的任务，未断开")?)
    } else {
        None
    };
    if matches!(command, Command::Connect) {
        let mut enabled = 0;
        ensure!(
            unsafe { WTSIsChildSessionsEnabled(&mut enabled) } != 0 && enabled != 0,
            "Windows 子会话尚未启用"
        );
        atomic_write(&suffix(&database, ".intent"), b"connect\n")?;
    } else if matches!(command, Command::Disconnect) {
        // Do not weaken the gate if the pipe is absent or a reply is lost.
        atomic_write(&suffix(&database, ".intent"), b"stop\n")?;
        if !status(Some(settings), &database)["controller_live"]
            .as_bool()
            .unwrap_or(false)
        {
            return Ok(());
        }
    }
    let mut process = std::process::Command::new(&settings.helper);
    process
        .arg(name)
        .arg(config)
        .arg(runner)
        .arg(report)
        .arg(settings.width.to_string())
        .arg(settings.height.to_string())
        .arg(if prompt { "prompt" } else { "default" })
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x08000000);
    let mut child = process.spawn().context("启动 Windows 子会话控制器")?;
    if matches!(command, Command::Enable) {
        return Ok(());
    }
    let started = Instant::now();
    loop {
        if let Some(exit) = child.try_wait()? {
            if exit.success() {
                return Ok(());
            }
            match exit.code() {
                Some(5) => bail!("本机已存在另一个子会话控制器，未启动第二个"),
                Some(4) if matches!(command, Command::Disconnect) => {
                    if !status(Some(settings), &database)["controller_live"]
                        .as_bool()
                        .unwrap_or(false)
                    {
                        return Ok(()); // Intent is already stopped; the controller may have exited.
                    }
                    bail!("已阻止重新派发，关闭请求尚未确认；请查看子会话状态");
                }
                _ => bail!("子会话控制器未响应或拒绝了请求，请查看会话状态"),
            }
        }
        if matches!(command, Command::Connect)
            && controller(&database).is_some_and(|r| {
                r.version == 2
                    && r.pid == child.id()
                    && fresh_at(r.updated_at, chrono::Utc::now().timestamp())
                    && instance_is_live(r.pid, r.process_started, r.parent)
            })
        {
            return Ok(()); // Controller started, not proof of session readiness.
        }
        if started.elapsed() >= Duration::from_secs(5) {
            if !matches!(command, Command::Connect) {
                // These are short-lived pipe clients. Do not kill a starting controller.
                let _ = child.kill();
                let _ = child.wait();
            }
            bail!("尚未收到子会话控制器确认，请查看状态");
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}
