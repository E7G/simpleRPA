use crate::process::{invoke, Scope};
use anyhow::{ensure, Result};
use image::GrayImage;
use serde::Deserialize;
use std::{path::PathBuf, time::Duration};

#[cfg(windows)]
#[path = "win32.rs"]
pub(crate) mod win32;

#[derive(Debug, Deserialize)]
#[serde(tag = "backend", rename_all = "snake_case")]
pub enum Target {
    Adb { adb: PathBuf, serial: String },
    Win32 { title: String },
}

impl Target {
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Adb { serial, .. } => ensure!(
                !serial.trim().is_empty() && !serial.starts_with('-'),
                "请明确指定 ADB 设备序列号"
            ),
            Self::Win32 { title } => ensure!(
                !title.trim().is_empty()
                    && title.encode_utf16().count() <= 1023
                    && !title.chars().any(char::is_control),
                "请指定有效的目标窗口完整标题"
            ),
        }
        Ok(())
    }

    pub fn ready(&self) -> Result<()> {
        match self {
            Self::Adb { .. } => {
                let response = self.adb(&["get-state"], true)?;
                ensure!(
                    String::from_utf8_lossy(&response).trim() == "device",
                    "指定 ADB 设备尚未就绪"
                );
                Ok(())
            }
            Self::Win32 { title } => win32_ready(title),
        }
    }

    pub fn legacy_input(
        &self,
        handler: &crate::legacy_input::Handler,
        relative: bool,
    ) -> Result<()> {
        match self {
            Self::Win32 { title } => handler.windows(title, relative),
            _ => anyhow::bail!("此旧动作需要指定的 Windows 客户区，不回退到其他设备"),
        }
    }

    pub fn window_client_size(&self) -> Result<(u32, u32)> {
        match self {
            #[cfg(windows)]
            Self::Win32 { title } => {
                let _dpi = win32::Dpi::enter();
                let (w, h) = win32::dimensions(win32::hwnd(title)?)?;
                Ok((w as u32, h as u32))
            }
            _ => anyhow::bail!("客户区尺寸检查需要原生 Windows 执行器"),
        }
    }

    pub fn startup_present(&self) -> Result<bool> {
        match self {
            #[cfg(windows)]
            Self::Win32 { title } => win32::present(title),
            _ => anyhow::bail!("指定窗口探测需要原生 Windows 执行器"),
        }
    }

    pub fn screenshot(&self) -> Result<GrayImage> {
        match self {
            Self::Adb { .. } => {
                let bytes = self.adb(&["exec-out", "screencap", "-p"], true)?;
                Ok(image::load_from_memory(&bytes)?.into_luma8())
            }
            Self::Win32 { title } => win32_screenshot(title),
        }
    }

    pub fn click(&self, x: i32, y: i32, button: &str) -> Result<()> {
        ensure!(x >= 0 && y >= 0, "坐标超出客户区");
        match self {
            Self::Adb { .. } => {
                ensure!(button == "left", "ADB 触摸只支持主键");
                self.adb(
                    &["shell", "input", "tap", &x.to_string(), &y.to_string()],
                    false,
                )?;
                Ok(())
            }
            Self::Win32 { title } => win32_click(title, x, y, button),
        }
    }

    fn adb(&self, args: &[&str], capture: bool) -> Result<Vec<u8>> {
        let Self::Adb { adb, serial } = self else {
            unreachable!()
        };
        let mut full = vec!["-s".to_owned(), serial.clone()];
        full.extend(args.iter().map(|arg| (*arg).to_owned()));
        let (code, bytes) = invoke(
            adb,
            &full,
            None,
            Duration::from_secs(12),
            capture,
            Scope::Child,
        )?;
        ensure!(code.success(), "ADB 设备 {} 命令失败：{}", serial, code);
        Ok(bytes)
    }
}

#[cfg(windows)]
use win32::{click as win32_click, ready as win32_ready, screenshot as win32_screenshot};

#[cfg(not(windows))]
fn win32_screenshot(_: &str) -> Result<GrayImage> {
    anyhow::bail!("Win32 后台截图需要 Windows 执行器")
}

#[cfg(not(windows))]
fn win32_click(_: &str, _: i32, _: i32, _: &str) -> Result<()> {
    anyhow::bail!("Win32 后台点击需要 Windows 执行器")
}

#[cfg(not(windows))]
fn win32_ready(_: &str) -> Result<()> {
    anyhow::bail!("Win32 目标需要 Windows 执行器")
}
