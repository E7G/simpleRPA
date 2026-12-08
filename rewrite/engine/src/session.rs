use anyhow::{ensure, Result};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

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
}

pub fn status(
    settings: Option<&Settings>,
    database: &std::path::Path,
    heartbeat: Option<(u32, i64)>,
) -> Value {
    native::status(settings, database, heartbeat)
}

pub fn manage(
    settings: Option<&Settings>,
    config: &std::path::Path,
    database: &std::path::Path,
    command: Command,
    prompt: bool,
) -> Result<()> {
    native::manage(settings, config, database, command, prompt)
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

    pub fn status(settings: Option<&Settings>, _: &Path, _: Option<(u32, i64)>) -> Value {
        serde_json::json!({"supported":false,"configured":settings.is_some(),"platform":"unsupported"})
    }

    pub fn manage(_: Option<&Settings>, _: &Path, _: &Path, _: Command, _: bool) -> Result<()> {
        anyhow::bail!("Windows 子会话需要在本机 Windows 上运行")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn child_validation_rejects_physical_console_wrong_id_and_disconnect() {
        let child = Child { id: 4, parent: 1 };
        assert!(validate_ids(child, 4, 1, 2, true).is_ok());
        assert!(validate_ids(child, 4, 4, 2, true).is_err());
        assert!(validate_ids(child, 1, 1, 2, true).is_err());
        assert!(validate_ids(child, 4, 1, 0, true).is_err());
        assert!(validate_ids(child, 4, 1, 2, false).is_err());
        assert!(validate_ids(child, 4, u32::MAX, 2, true).is_err());
        assert!(validate_ids(Child { id: 1, parent: 1 }, 1, 2, 2, true).is_err());
    }
}
