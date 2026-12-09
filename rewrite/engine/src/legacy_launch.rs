use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[derive(Default, Deserialize)]
pub struct OldStartup {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    command: String,
    #[serde(default)]
    window_title_pattern: String,
    #[serde(default)]
    pub delay_after_launch: f64,
}

#[derive(Deserialize)]
pub struct Registry {
    pub commands: BTreeMap<String, OldStartup>,
}

#[derive(Serialize)]
pub struct LaunchView {
    pub id: Option<String>,
    pub name: Option<String>,
    pub state: &'static str,
    pub suggested_exe: Option<PathBuf>,
    pub suggested_args: Vec<String>,
    pub reason: String,
    pub delay_after_launch: f64,
}

impl LaunchView {
    pub fn new(state: &'static str, reason: impl Into<String>) -> Self {
        Self {
            id: None,
            name: None,
            state,
            suggested_exe: None,
            suggested_args: Vec::new(),
            reason: reason.into(),
            delay_after_launch: 0.0,
        }
    }
}

impl OldStartup {
    pub fn view(&self, id: Option<&str>) -> LaunchView {
        let state = match parse_windows_direct(&self.command) {
            Ok((exe, args)) => {
                let present = exe.is_absolute() && exe.is_file();
                let mut view = LaunchView::new(
                    if present { "needs_approval" } else { "stale" },
                    if present {
                        "旧命令仅作为建议。请核对本地程序、参数和工作目录后授权。"
                    } else {
                        "旧程序路径在这台电脑上不可用。请选择实际安装的程序，再核对参数。"
                    },
                );
                view.suggested_exe = Some(exe);
                view.suggested_args = args;
                view
            }
            Err(error) => LaunchView::new("unsupported", format!("{error:#}")),
        };
        let mut state = LaunchView {
            id: id
                .or((!self.id.is_empty()).then_some(&self.id))
                .map(str::to_owned),
            name: (!self.name.is_empty()).then(|| self.name.clone()),
            delay_after_launch: self.delay_after_launch,
            ..state
        };
        if !self.window_title_pattern.trim().is_empty() {
            state
                .reason
                .push_str(" 旧版模糊匹配不作运行依据，请指定实际窗口的完整标题。");
        }
        state
    }
}

fn drive_absolute(s: &str) -> bool {
    let s = s.strip_prefix(r"\\?\").unwrap_or(s);
    let b = s.as_bytes();
    b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/')
}

fn native_exe_name(s: &str) -> Result<()> {
    let name = s
        .rsplit(['/', '\\'])
        .next()
        .context("缺少程序名")?
        .to_ascii_lowercase();
    ensure!(
        name.ends_with(".exe") && name.len() > 4,
        "仅支持明确的本地 .exe，不支持快捷方式、脚本或系统协议"
    );
    let stem = &name[..name.len() - 4];
    ensure!(
        !matches!(
            stem,
            "cmd"
                | "powershell"
                | "powershell_ise"
                | "pwsh"
                | "wscript"
                | "cscript"
                | "mshta"
                | "rundll32"
                | "regsvr32"
                | "wmic"
                | "schtasks"
                | "forfiles"
                | "msiexec"
                | "bash"
                | "sh"
                | "wsl"
                | "explorer"
                | "reg"
                | "runas"
                | "node"
                | "python"
                | "pythonw"
                | "py"
                | "java"
                | "javaw"
                | "dotnet"
                | "r"
                | "rscript"
                | "ruby"
                | "perl"
                | "lua"
                | "certutil"
                | "bitsadmin"
                | "installutil"
                | "makecab"
                | "msbuild"
                | "cdb"
                | "ntsd"
                | "kd"
                | "windbg"
                | "vsjitdebugger"
                | "gdb"
                | "lldb"
                | "frida"
                | "ollydbg"
                | "debug"
                | "dbgview"
        ) && !stem.contains("debugger")
            && !stem.contains("injector")
            && !stem.contains("hooker"),
        "不支持 Shell、解释器、系统代理程序或调试、注入、挂接工具"
    );
    Ok(())
}

fn argv_check(args: &[String]) -> Result<()> {
    ensure!(args.len() <= 128, "启动参数过多");
    let expanded_bytes = args
        .iter()
        .map(|v| v.encode_utf16().count().saturating_mul(2).saturating_add(3))
        .sum::<usize>();
    ensure!(expanded_bytes <= 30000, "启动参数总长度超过限制");
    for arg in args {
        ensure!(
            arg.len() <= 8192 && !arg.chars().any(char::is_control),
            "启动参数长度不合法或含控制字符"
        );
        let token = arg.to_ascii_lowercase();
        let flag = token.split(['=', ':']).next().unwrap_or_default();
        ensure!(
            !matches!(
                flag,
                "-attach"
                    | "--attach"
                    | "/attach"
                    | "--attach-process"
                    | "--attach-pid"
                    | "-debug"
                    | "--debug"
                    | "/debug"
                    | "--debugger"
                    | "--inspect"
                    | "--inspect-brk"
                    | "--remote-debugging-port"
                    | "--remote-debugging-pipe"
                    | "-inject"
                    | "--inject"
                    | "/inject"
                    | "--hook"
                    | "--no-sandbox"
                    | "--disable-sandbox"
                    | "--runas"
                    | "--elevate"
                    | "--run-as-admin"
            ),
            "不支持调试、附加、注入、降低沙箱或提权参数"
        );
    }
    Ok(())
}

/// Conservative CRT-style argument lexer for a *proposal*, never for execution.
/// Operators/expansions are rejected because the old Python runner interpreted a shell.
fn parse_windows_direct(raw: &str) -> Result<(PathBuf, Vec<String>)> {
    let t = raw.trim_matches([' ', '\t']);
    ensure!(!t.is_empty() && t.len() <= 32767, "旧启动命令缺失或过长");
    ensure!(
        !t.chars()
            .any(|c| (c.is_control() && c != '\t') || "&|<>^%!".contains(c)),
        "旧命令有 Shell 管道、运算符或变量展开。请选择直接程序和独立参数。"
    );
    let mut tokens = Vec::new();
    let mut idx = 0;
    let cs: Vec<_> = t.chars().collect();
    while idx < cs.len() {
        while idx < cs.len() && matches!(cs[idx], ' ' | '\t') {
            idx += 1;
        }
        if idx == cs.len() {
            break;
        }
        let mut token = String::new();
        let mut quoted = false;
        while idx < cs.len() && (quoted || !matches!(cs[idx], ' ' | '\t')) {
            let mut slashes = 0;
            while cs.get(idx) == Some(&'\\') {
                slashes += 1;
                idx += 1;
            }
            if cs.get(idx) == Some(&'"') {
                token.extend(std::iter::repeat_n('\\', slashes / 2));
                if slashes % 2 == 1 {
                    token.push('"');
                } else {
                    ensure!(cs.get(idx + 1) != Some(&'"') || !quoted, "旧命令引号不明确");
                    quoted = !quoted;
                }
                idx += 1;
            } else {
                token.extend(std::iter::repeat_n('\\', slashes));
                if idx == cs.len() || (!quoted && matches!(cs[idx], ' ' | '\t')) {
                    break;
                }
                token.push(cs[idx]);
                idx += 1;
            }
        }
        ensure!(!quoted, "旧命令引号未闭合");
        tokens.push(token);
    }
    ensure!(!tokens.is_empty(), "缺少启动程序");
    let exe = tokens.remove(0);
    ensure!(
        drive_absolute(&exe),
        "旧命令不是精确的盘符绝对路径，或程序路径含空格但未加引号"
    );
    native_exe_name(&exe)?;
    argv_check(&tokens)?;
    Ok((PathBuf::from(exe), tokens))
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Approved {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub delay_after_launch: f64,
    pub file_sha256: String,
}

pub fn delay_valid(secs: f64) -> Result<()> {
    ensure!(
        (0. ..=300.).contains(&secs),
        "旧版启动后延时须为 0 到 300 秒"
    );
    Ok(())
}

pub fn path_args_valid(exe: &Path, args: &[String]) -> Result<()> {
    let exe_str = exe.to_str().context("程序路径不是有效文本")?;
    ensure!(
        exe.is_absolute() && (!cfg!(windows) || drive_absolute(exe_str)),
        "请选择本机盘符下的绝对 .exe 路径"
    );
    ensure!(!exe_str.chars().any(char::is_control), "程序路径含控制字符");
    native_exe_name(exe_str)?;
    argv_check(args)
}

fn local_cwd(path: &Path) -> Result<()> {
    let name = path.to_str().context("工作目录不是有效文本")?;
    ensure!(
        path.is_absolute() && (!cfg!(windows) || drive_absolute(name)),
        "工作目录必须在本机盘符下"
    );
    ensure!(path.is_dir(), "启动工作目录不存在，请重新选择");
    Ok(())
}

fn file_sha(exe: &Path) -> Result<String> {
    let mut file = File::open(exe).context("启动程序不存在或暂不可读")?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && metadata.len() <= 1024 * 1024 * 1024,
        "启动程序无效或超过 1 GiB"
    );
    let mut header = [0u8; 64];
    file.read_exact(&mut header)
        .context("启动程序没有有效的 Windows 原生可执行文件头")?;
    ensure!(&header[..2] == b"MZ", "启动程序不是 Windows 原生可执行文件");
    let offset = u64::from(u32::from_le_bytes(header[60..64].try_into()?));
    ensure!(
        (64..1024 * 1024).contains(&offset) && offset.saturating_add(24) <= metadata.len(),
        "Windows 启动程序 PE 文件头超界"
    );
    file.seek(SeekFrom::Start(offset))?;
    let mut pe = [0u8; 24];
    file.read_exact(&mut pe)?;
    ensure!(
        &pe[..4] == b"PE\0\0" && u16::from_le_bytes([pe[22], pe[23]]) & 0x2000 == 0,
        "启动程序不是可直接启动的 Windows 应用，不能是 DLL"
    );
    file.rewind()?;
    let mut stream = BufReader::new(file).take(1024 * 1024 * 1024 + 1);
    let mut hash = Sha256::new();
    let bytes = std::io::copy(&mut stream, &mut hash)?;
    ensure!(
        bytes == metadata.len(),
        "启动程序在检查时有变化，请重新选择"
    );
    Ok(format!("{:x}", hash.finalize()))
}

impl Approved {
    pub fn create(
        exe: PathBuf,
        args: Vec<String>,
        cwd: Option<PathBuf>,
        delay: f64,
    ) -> Result<Self> {
        path_args_valid(&exe, &args)?;
        delay_valid(delay)?;
        let cwd = cwd.map_or_else(|| exe.parent().unwrap_or(&exe).to_path_buf(), |p| p);
        local_cwd(&cwd)?;
        let file_sha256 = file_sha(&exe)?;
        Ok(Self {
            program: exe,
            args,
            cwd,
            delay_after_launch: delay,
            file_sha256,
        })
    }

    pub fn verify(&self) -> Result<()> {
        path_args_valid(&self.program, &self.args)?;
        delay_valid(self.delay_after_launch)?;
        local_cwd(&self.cwd)?;
        ensure!(
            file_sha(&self.program)? == self.file_sha256,
            "启动程序内容已变更，请重新核对并授权"
        );
        Ok(())
    }

    fn spawn(&self) -> Result<Child> {
        self.verify()?;
        ensure!(cfg!(windows), "旧版程序只可在指定的 Windows 隔离执行器启动");
        let mut c = Command::new(&self.program);
        c.args(&self.args)
            .current_dir(&self.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x08000000);
        }
        c.spawn().context("无法启动已授权的程序")
    }
}

pub enum ReadinessFailure {
    Before(anyhow::Error),
    After(anyhow::Error),
}

pub fn require_window(
    launch: Option<&Approved>,
    probe: impl FnMut() -> Result<bool>,
    timeout: Duration,
) -> std::result::Result<(), ReadinessFailure> {
    let delay = launch.map(|a| Duration::from_secs_f64(a.delay_after_launch.clamp(0., 300.)));
    prepare_window(
        probe,
        launch.map(|a| || a.spawn()),
        |child| Ok(child.try_wait()?.is_some_and(|s| !s.success())),
        delay.unwrap_or_default(),
        timeout,
        thread::sleep,
    )
}

fn prepare_window<P, S, C, H>(
    mut probe: P,
    spawn: Option<S>,
    mut failed_exit: H,
    delay: Duration,
    timeout: Duration,
    pause: impl Fn(Duration),
) -> std::result::Result<(), ReadinessFailure>
where
    P: FnMut() -> Result<bool>,
    S: FnOnce() -> Result<C>,
    H: FnMut(&mut C) -> Result<bool>,
{
    use ReadinessFailure::{After, Before};
    if probe().map_err(Before)? {
        return Ok(()); // never launch a second copy if the exact target is present
    }
    let launch = spawn.ok_or_else(|| Before(anyhow::anyhow!("精确目标窗口未就绪")))?;
    // Bound the entire wait, including the imported post-launch delay.
    if delay >= timeout {
        return Err(Before(anyhow::anyhow!(
            "启动后延时不得达到或超过总启动超时"
        )));
    }
    let started = Instant::now();
    let mut child = launch().map_err(After)?;
    pause(delay);
    loop {
        if probe().map_err(After)? {
            return Ok(()); // no need for a GUI application to exit first
        }
        if failed_exit(&mut child).map_err(After)? || started.elapsed() >= timeout {
            return Err(After(anyhow::anyhow!(
                "已请求启动，但精确目标窗口没有就绪。未重放启动或动作。"
            )));
        }
        pause(Duration::from_millis(250).min(timeout.saturating_sub(started.elapsed())));
    }
}

pub fn worker_allowed(worker: crate::session::Worker, isolated_host: bool) -> Result<()> {
    use crate::session::Worker;
    match worker {
        Worker::Child(_) if !isolated_host => Ok(()),
        Worker::Host { isolated: true } if isolated_host => Ok(()),
        _ => bail!("导入动作只能在指定的 Windows 子会话或明确声明的独立 Windows VM 中执行"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn proposal_lexes_only_labeled_local_exe_and_arguments() -> Result<()> {
        let (program, args) = parse_windows_direct(
            r#""C:\Program Files\Example\Viewer.exe" --item="a b" --fast value"#,
        )?;
        assert_eq!(
            program.to_str(),
            Some(r"C:\Program Files\Example\Viewer.exe")
        );
        assert_eq!(args, ["--item=a b", "--fast", "value"]);
        for unsafe_input in [
            r#"start "" "C:\App\Viewer.exe""#,
            r#"C:\Windows\System32\cmd.exe /c hi"#,
            r#""C:\App\Viewer.exe" & echo hi"#,
            r#""%APP%\Viewer.exe" a"#,
            r#""C:\App\Viewer.exe" --remote-debugging-port=42"#,
            r#""C:\App\Viewer.exe"#,
        ] {
            assert!(parse_windows_direct(unsafe_input).is_err());
        }
        Ok(())
    }

    #[test]
    fn startup_is_once_and_existing_target_is_reused() {
        let log = RefCell::new(Vec::new());
        let mut seen = false;
        let run = prepare_window(
            || {
                log.borrow_mut().push("probe");
                Ok(std::mem::replace(&mut seen, true))
            },
            Some(|| {
                log.borrow_mut().push("start");
                Ok(())
            }),
            |_| panic!("A running gui target does not require the process to have exited"),
            Duration::from_secs(1),
            Duration::from_secs(2),
            |delay| {
                assert_eq!(delay.as_secs(), 1);
                log.borrow_mut().push("delay");
            },
        );
        assert!(run.is_ok());
        assert_eq!(*log.borrow(), ["probe", "start", "delay", "probe"]);
        let again = prepare_window(
            || Ok(true),
            Some(|| -> Result<()> { panic!("a ready target must not be started twice") }),
            |_| Ok(false),
            Duration::ZERO,
            Duration::from_secs(2),
            |_| (),
        );
        assert!(again.is_ok());
    }

    #[test]
    fn startup_distinguishes_missing_state_before_and_after_side_effects() {
        let unavailable = prepare_window(
            || anyhow::bail!("ambiguous window title"),
            Some(|| -> Result<()> { panic!("ambiguous target must not trigger launch") }),
            |_| Ok(false),
            Duration::ZERO,
            Duration::from_secs(1),
            |_| (),
        );
        assert!(matches!(unavailable, Err(ReadinessFailure::Before(_))));
        let failed = prepare_window(
            || Ok(false),
            Some(|| Ok(())),
            |_| Ok(true),
            Duration::ZERO,
            Duration::from_secs(1),
            |_| (),
        );
        assert!(matches!(failed, Err(ReadinessFailure::After(_))));
    }
}
