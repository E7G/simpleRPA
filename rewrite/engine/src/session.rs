use anyhow::{ensure, Result};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs::{File, OpenOptions},
    io,
    path::{Path, PathBuf},
    str::FromStr,
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Location {
    #[default]
    Host,
    ChildSession,
}

impl Location {
    pub fn key(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::ChildSession => "child_session",
        }
    }
}

#[derive(Deserialize)]
pub struct Settings {
    pub helper: PathBuf,
    #[serde(default)]
    pub auto_connect: bool,
    #[serde(default = "default_width")]
    pub width: u32,
    #[serde(default = "default_height")]
    pub height: u32,
}

fn default_width() -> u32 {
    1280
}
fn default_height() -> u32 {
    800
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Child {
    pub id: u32,
    pub parent: u32,
    pub lease: Option<Lease>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Lease([u8; 16]);

impl FromStr for Lease {
    type Err = anyhow::Error;
    fn from_str(value: &str) -> Result<Self> {
        let raw = value.as_bytes();
        ensure!(
            raw.len() == 32 && raw.iter().all(u8::is_ascii_hexdigit),
            "无效的子会话连接标识"
        );
        let mut lease = [0; 16];
        for (index, byte) in lease.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16)?;
        }
        ensure!(lease.iter().any(|byte| *byte != 0), "无效的子会话连接标识");
        Ok(Self(lease))
    }
}

impl std::fmt::Display for Lease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

#[cfg(any(windows, test))]
pub fn fresh_at(timestamp: i64, now: i64) -> bool {
    now.checked_sub(timestamp)
        .is_some_and(|age| (0..=12).contains(&age))
}

#[cfg(any(windows, test))]
#[cfg_attr(all(test, not(windows)), allow(dead_code))]
#[derive(Deserialize)]
pub(crate) struct ControllerReport {
    pub version: u8,
    pub pid: u32,
    pub process_started: u64,
    pub updated_at: i64,
    pub state: String,
    #[serde(default)]
    pub reason_code: String,
    #[serde(default)]
    pub desired_connected: bool,
    #[serde(default)]
    pub preview: bool,
    pub parent: u32,
    pub session: Option<u32>,
    pub lease: Option<String>,
    #[serde(default)]
    pub retry_attempt: u32,
    pub retry_after_seconds: Option<u32>,
    pub native_code: Option<i32>,
    pub extended_code: Option<i32>,
}

#[cfg(any(windows, test))]
impl ControllerReport {
    pub(crate) fn permits(&self, child: Child, now: i64) -> bool {
        self.version == 2
            && self.pid > 0
            && self.process_started > 0
            && self.parent == child.parent
            && self.session == Some(child.id)
            && self.state == "connected"
            && self.desired_connected
            && fresh_at(self.updated_at, now)
            && child.lease.is_some()
            && self
                .lease
                .as_deref()
                .and_then(|value| value.parse::<Lease>().ok())
                == child.lease
    }
}

#[cfg(windows)]
#[derive(Deserialize, Serialize)]
pub(crate) struct WorkerBeat {
    pub pid: u32,
    pub process_started: u64,
    pub seen_at: i64,
    pub session: u32,
    pub lease: String,
}

// Shared across controller management and child worker dispatch; never a network mutex.
fn dispatch_lock_path(database: &Path) -> PathBuf {
    database.with_extension("child-dispatch.lock")
}

pub fn lock_dispatch(database: &Path) -> io::Result<File> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dispatch_lock_path(database))?;
    fs2::FileExt::try_lock_exclusive(&lock)?;
    Ok(lock)
}

#[cfg(windows)]
fn dispatch_busy(database: &Path) -> bool {
    let lock = match OpenOptions::new()
        .read(true)
        .write(true)
        .open(dispatch_lock_path(database))
    {
        Ok(lock) => lock,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return false,
        Err(_) => return true,
    };
    fs2::FileExt::try_lock_exclusive(&lock).is_err()
}

#[derive(Clone, Copy)]
pub enum Worker {
    Host { isolated: bool },
    Child(Child),
}

impl Worker {
    pub fn location(self) -> Location {
        match self {
            Self::Host { .. } => Location::Host,
            Self::Child(_) => Location::ChildSession,
        }
    }

    pub fn isolated(self) -> bool {
        !matches!(self, Self::Host { isolated: false })
    }

    pub fn validate(self, database: &std::path::Path) -> Result<()> {
        if let Self::Child(child) = self {
            native::verify(child, database)?;
        }
        Ok(())
    }

    pub fn heartbeat(self, database: &Path) -> Result<()> {
        if let Self::Child(child) = self {
            native::heartbeat(child, database)?;
        }
        Ok(())
    }

    pub fn arguments(self, args: &mut Vec<String>) {
        match self {
            Self::Host { isolated: true } => args.push("--isolated-worker".into()),
            Self::Host { isolated: false } => {}
            Self::Child(child) => {
                args.extend([
                    "--child-session".into(),
                    child.id.to_string(),
                    "--parent-session".into(),
                    child.parent.to_string(),
                ]);
                if let Some(lease) = child.lease {
                    args.extend(["--child-lease".into(), lease.to_string()]);
                }
            }
        }
    }
}

pub fn validate_ids(
    child: Child,
    actual: u32,
    console: u32,
    protocol: u16,
    active: bool,
) -> Result<()> {
    ensure!(
        child.id > 0
            && child.parent > 0
            && child.id == actual
            && child.id != child.parent
            && child.id != console
            && child.parent == console
            && console != u32::MAX
            && protocol == 2
            && active,
        "Windows 子会话身份或连接状态校验失败"
    );
    Ok(())
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum Command {
    Connect,
    Preview,
    Hide,
    Disconnect,
    Enable,
    /// Show readiness and safe next actions without connecting or prompting.
    Preflight,
}

pub fn status(settings: Option<&Settings>, database: &Path) -> Value {
    native::status(settings, database)
}

pub fn auto_connect(settings: Option<&Settings>, config: &Path, database: &Path) -> Result<()> {
    native::manage(settings, config, database, Command::Connect, false, true)
}

pub fn manage(
    settings: Option<&Settings>,
    config: &std::path::Path,
    database: &std::path::Path,
    command: Command,
    prompt: bool,
) -> Result<()> {
    native::manage(settings, config, database, command, prompt, false)
}

#[cfg(windows)]
#[path = "session_windows.rs"]
mod native;

#[cfg(not(windows))]
mod native {
    use super::*;
    use std::path::Path;

    pub fn verify(child: Child, _: &Path) -> Result<()> {
        validate_ids(child, 0, 0, 0, false)
    }

    pub fn heartbeat(_: Child, _: &Path) -> Result<()> {
        anyhow::bail!("Windows 子会话心跳需要 Windows")
    }

    pub fn status(settings: Option<&Settings>, _: &Path) -> Value {
        serde_json::json!({
            "supported":false,"configured":settings.is_some(),"platform":"unsupported","state":"unsupported",
            "reason_code":"platform","message":"Windows 子会话只能在本机 Windows 上使用。",
            "agent_ready":false,"controller_live":false,"desired_connected":false,"preview_visible":false,
            "credential_prompt_open":false,
            "busy":false,"can_connect":false,"can_disconnect":false,"can_preview":false,
            "can_prompt":false,"can_enable":false,"heartbeat_seen_at":null,"controller_seen_at":null,
            "retry_attempt":0,"retry_after_seconds":null
        })
    }

    pub fn manage(
        _: Option<&Settings>,
        _: &Path,
        _: &Path,
        _: Command,
        _: bool,
        _: bool,
    ) -> Result<()> {
        anyhow::bail!("Windows 子会话需要在本机 Windows 上运行")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_lease_survives_case_only_and_rejects_wrong_generation() -> Result<()> {
        let lease = "ab".repeat(16);
        let child = Child {
            id: 7,
            parent: 2,
            lease: Some(lease.parse()?),
        };
        assert_eq!(lease, lease.to_uppercase().parse::<Lease>()?.to_string());
        assert!("00".repeat(16).parse::<Lease>().is_err());
        assert!("gg".repeat(16).parse::<Lease>().is_err());
        let mut report: ControllerReport = serde_json::from_value(serde_json::json!({
            "version":2, "pid":17, "process_started":94, "updated_at":100,
            "state":"connected","desired_connected":true,"session":7,"parent":2,"lease":lease
        }))?;
        assert!(report.permits(child, 112));
        assert!(!report.permits(child, 113));
        assert!(!report.permits(child, 99));
        assert!(!report.permits(
            Child {
                lease: None,
                ..child
            },
            110
        ));
        assert!(!report.permits(Child { id: 8, ..child }, 110));
        assert!(!report.permits(Child { parent: 3, ..child }, 110));
        report.lease = Some("41".repeat(16));
        assert!(!report.permits(child, 110));
        report.lease = Some("ab".repeat(16));
        report.desired_connected = false;
        assert!(!report.permits(child, 110));
        report.desired_connected = true;
        report.process_started = 0;
        assert!(!report.permits(child, 110));
        assert!(!fresh_at(i64::MIN, i64::MAX));
        Ok(())
    }

    #[test]
    fn disconnect_and_dispatch_cannot_hold_the_same_gate() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = dir.path().join("runner.db");
        let ready = lock_dispatch(&db)?;
        assert!(lock_dispatch(&db).is_err());
        drop(ready);
        let disconnect = lock_dispatch(&db)?;
        assert!(lock_dispatch(&db).is_err());
        drop(disconnect);
        assert!(lock_dispatch(&db).is_ok());
        Ok(())
    }

    #[test]
    fn child_validation_rejects_physical_console_wrong_id_and_disconnect() {
        let child = Child {
            id: 4,
            parent: 1,
            lease: None,
        };
        assert!(validate_ids(child, 4, 1, 2, true).is_ok());
        assert!(validate_ids(child, 4, 4, 2, true).is_err());
        assert!(validate_ids(child, 1, 1, 2, true).is_err());
        assert!(validate_ids(child, 4, 1, 0, true).is_err());
        assert!(validate_ids(child, 4, 1, 2, false).is_err());
        assert!(validate_ids(child, 4, 2, 2, true).is_err());
        assert!(validate_ids(child, 4, u32::MAX, 2, true).is_err());
        assert!(validate_ids(
            Child {
                id: 1,
                parent: 1,
                lease: None
            },
            1,
            2,
            2,
            true
        )
        .is_err());
    }
}
