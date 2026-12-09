//! Safe target-bound subset of the original Python player's extra action types.
//! Successful message posting is a transport receipt, not application success.

use anyhow::{bail, ensure, Result};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(tag = "action_type", content = "params", rename_all = "snake_case")]
pub enum Handler {
    MouseClick {
        x: Option<i32>,
        y: Option<i32>,
        #[serde(default = "left")]
        button: String,
        #[serde(default = "one")]
        clicks: u32,
    },
    MouseDoubleClick {
        x: Option<i32>,
        y: Option<i32>,
    },
    MouseRightClick {
        x: Option<i32>,
        y: Option<i32>,
    },
    MouseMove {
        x: Option<i32>,
        y: Option<i32>,
        #[serde(default)]
        duration: f64,
    },
    MouseMoveRelative {
        x: Option<i32>,
        y: Option<i32>,
        #[serde(default)]
        duration: f64,
    },
    MouseDrag {
        start_x: Option<i32>,
        start_y: Option<i32>,
        end_x: Option<i32>,
        end_y: Option<i32>,
        #[serde(default)]
        duration: f64,
    },
    MouseScroll {
        x: Option<i32>,
        y: Option<i32>,
        clicks: i32,
    },
    KeyPress {
        key: String,
    },
    KeyType {
        text: String,
        #[serde(default)]
        interval: f64,
    },
    Hotkey {
        keys: Vec<String>,
    },
    Screenshot {
        filename: String,
        region: Option<[u32; 4]>,
    },
}

fn one() -> u32 {
    1
}

fn left() -> String {
    "left".into()
}

type Point = (i32, i32);
const COORD_LIMIT: i32 = i16::MAX as i32;
const PIXEL_LIMIT: u64 = 8_388_608;

fn point(x: Option<i32>, y: Option<i32>, relative: bool) -> Result<Point> {
    ensure!(
        relative,
        "拒绝回放旧版屏幕绝对坐标；请明确提供目标窗口客户区相对坐标"
    );
    let (Some(x), Some(y)) = (x, y) else {
        bail!("需要明确的 x 和 y；不读取或使用当前鼠标位置");
    };
    ensure!(
        (0..=COORD_LIMIT).contains(&x) && (0..=COORD_LIMIT).contains(&y),
        "动作坐标超出 Win32 客户区坐标范围"
    );
    Ok((x, y))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Button {
    Left,
    Right,
    Middle,
}

impl Button {
    fn parse(name: &str) -> Result<Self> {
        match name {
            "left" => Ok(Self::Left),
            "right" => Ok(Self::Right),
            "middle" => Ok(Self::Middle),
            _ => bail!("仅支持 left、right 或 middle 鼠标按钮"),
        }
    }
}

fn key_code(key: &str) -> Result<u16> {
    ensure!(!key.chars().any(char::is_control), "按键名称含非法控制字符");
    let key = if key == " " {
        "space".to_owned()
    } else {
        key.trim().to_ascii_lowercase()
    };
    let mapped = match key.as_str() {
        "backspace" | "back" => 0x08,
        "tab" => 0x09,
        "enter" | "return" => 0x0d,
        "esc" | "escape" => 0x1b,
        "space" => 0x20,
        "pageup" | "pgup" => 0x21,
        "pagedown" | "pgdn" => 0x22,
        "end" => 0x23,
        "home" => 0x24,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        "insert" | "ins" => 0x2d,
        "delete" | "del" => 0x2e,
        value => match value.as_bytes() {
            [c @ (b'a'..=b'z' | b'0'..=b'9')] => c.to_ascii_uppercase().into(),
            _ => {
                let n = value
                    .strip_prefix('f')
                    .and_then(|suffix| suffix.parse::<u16>().ok())
                    .filter(|n| (1..=24).contains(n));
                let Some(n) = n else {
                    bail!("不支持此后台按键；系统键、修饰键和布局相关符号不能安全回放");
                };
                0x6f + n
            }
        },
    };
    Ok(mapped)
}

fn wheel_delta(clicks: i32) -> Result<i16> {
    ensure!(
        clicks != 0 && (-20..=20).contains(&clicks),
        "滚轮刻度必须非零且在 ±20 内"
    );
    Ok((clicks * 120) as i16)
}

fn screenshot_name(name: &str) -> Result<()> {
    let (stem, extension) = name
        .rsplit_once('.')
        .ok_or_else(|| anyhow::anyhow!("截图需要明确的 PNG 文件名"))?;
    let upper = stem.to_ascii_uppercase();
    let device = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|prefix| {
            upper
                .strip_prefix(prefix)
                .is_some_and(|suffix| suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_digit())
        });
    ensure!(
        extension.eq_ignore_ascii_case("png")
            && (1..=80).contains(&stem.chars().count())
            && stem.chars().all(|c| {
                c.is_ascii_alphanumeric()
                    || matches!(c, '-' | '_')
                    || ('\u{4e00}'..='\u{9fff}').contains(&c)
            })
            && !device,
        "截图仅接受安全的 PNG 文件名（字母、数字、汉字、下划线或连字符），不接受目录或设备名"
    );
    Ok(())
}

fn crop_bounds(region: [u32; 4], dimensions: (u32, u32)) -> Result<()> {
    let [x, y, w, h] = region;
    ensure!(
        w > 0
            && h > 0
            && u64::from(w) * u64::from(h) <= PIXEL_LIMIT
            && x.checked_add(w).is_some_and(|v| v <= dimensions.0)
            && y.checked_add(h).is_some_and(|v| v <= dimensions.1),
        "截图区域超出目标窗口客户区"
    );
    Ok(())
}

impl Handler {
    pub fn validate(&self, relative: bool) -> Result<()> {
        use Handler::*;
        match self {
            MouseClick {
                x,
                y,
                button,
                clicks,
            } => {
                point(*x, *y, relative)?;
                Button::parse(button)?;
                ensure!((1..=20).contains(clicks), "单个动作允许点击 1 到 20 次");
            }
            MouseDoubleClick { x, y } | MouseRightClick { x, y } => {
                point(*x, *y, relative)?;
            }
            MouseMove { x, y, duration } | MouseMoveRelative { x, y, duration } => {
                point(*x, *y, relative || matches!(self, MouseMoveRelative { .. }))?;
                ensure!(
                    *duration == 0.0,
                    "后台移动需要瞬时坐标；不从物理鼠标位置插值，请将 duration 设为 0"
                );
            }
            MouseDrag {
                start_x,
                start_y,
                end_x,
                end_y,
                duration,
            } => {
                point(*start_x, *start_y, relative)?;
                point(*end_x, *end_y, relative)?;
                ensure!((0.0..=5.0).contains(duration), "拖拽时长超出 0 至 5 秒");
            }
            MouseScroll { x, y, clicks } => {
                point(*x, *y, relative)?;
                wheel_delta(*clicks)?;
            }
            KeyPress { key } => {
                key_code(key)?;
            }
            KeyType { text, interval } => {
                let n = text.encode_utf16().count();
                ensure!(
                    (1..=1024).contains(&n) && !text.chars().any(char::is_control),
                    "仅支持 1 至 1024 个 UTF-16 单元的非控制文本"
                );
                ensure!(
                    (0.0..=1.0).contains(interval)
                        && (*interval * text.chars().count() as f64) <= 10.0,
                    "单次后台文本的间隔总长不能超过 10 秒"
                );
            }
            Hotkey { keys } => {
                let [key] = keys.as_slice() else {
                    bail!("不支持组合快捷键；后台窗口消息不能可靠设置系统修饰键状态");
                };
                key_code(key)?;
            }
            Screenshot { filename, region } => {
                screenshot_name(filename)?;
                if let Some(region) = region {
                    ensure!(relative, "截图裁剪区域必须明确为客户区相对坐标");
                    crop_bounds(*region, (COORD_LIMIT as u32 + 1, COORD_LIMIT as u32 + 1))?;
                }
            }
        }
        Ok(())
    }

    pub fn is_input(&self) -> bool {
        !matches!(self, Self::Screenshot { .. })
    }

    pub fn check_screenshot_output(name: &str) -> Result<()> {
        screenshot_name(name)?;
        #[cfg(windows)]
        {
            let _ = implementation::output_location(name)?;
            Ok(())
        }
        #[cfg(not(windows))]
        bail!("此截图需要原生 Windows 执行器")
    }

    /// The caller must first verify an isolated Windows worker and an authorized Win32 target.
    /// This revalidates the exact visible, non-minimized window. No physical input is generated.
    pub fn windows(&self, title: &str, relative: bool) -> Result<()> {
        self.validate(relative)?;
        #[cfg(windows)]
        return implementation::perform(self, title, relative);
        #[cfg(not(windows))]
        {
            let _ = title;
            bail!("该旧版动作需要独立的 Windows 窗口执行目标");
        }
    }
}

#[cfg(any(windows, test))]
fn signed_words(x: i16, y: i16) -> u32 {
    u32::from(x as u16) | (u32::from(y as u16) << 16)
}

#[cfg(any(windows, test))]
fn client_position((x, y): Point, (width, height): (i32, i32)) -> Result<u32> {
    ensure!(
        (0..width).contains(&x) && (0..height).contains(&y),
        "动作坐标不在目标窗口客户区内"
    );
    Ok(signed_words(i16::try_from(x)?, i16::try_from(y)?))
}

#[cfg(any(windows, test))]
fn drag_points(start: Point, end: Point, steps: u32) -> impl Iterator<Item = Point> {
    fn axis(start: i32, end: i32, i: u32, steps: u32) -> i32 {
        ((i64::from(start) * i64::from(steps - i)
            + i64::from(end) * i64::from(i)
            + i64::from(steps / 2))
            / i64::from(steps)) as i32
    }
    (1..=steps).map(move |i| {
        (
            axis(start.0, end.0, i, steps),
            axis(start.1, end.1, i, steps),
        )
    })
}

#[cfg(any(windows, test))]
fn write_png(
    dir: &std::path::Path,
    output: &std::path::Path,
    frame: image::RgbImage,
) -> Result<()> {
    use anyhow::Context;
    let mut pending = tempfile::NamedTempFile::new_in(dir)?;
    image::DynamicImage::ImageRgb8(frame)
        .write_to(pending.as_file_mut(), image::ImageFormat::Png)?;
    pending.as_file_mut().sync_all()?;
    pending
        .persist_noclobber(output)
        .context("无法保存截图；不会覆盖已有文件")?;
    Ok(())
}

#[cfg(windows)]
mod implementation {
    use super::*;
    use crate::target::win32::{dimensions, hwnd};
    use anyhow::Context;
    use image::RgbImage;
    use std::{
        env, fs, io,
        mem::{size_of, zeroed},
        path::{Component, Path, PathBuf, Prefix},
        ptr::{self, null_mut},
        slice, thread,
        time::Duration,
    };
    use windows_sys::Win32::{
        Foundation::{HWND, POINT},
        Graphics::Gdi::*,
        Storage::Xps::PrintWindow,
        UI::{
            HiDpi::{
                SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT,
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            },
            Input::KeyboardAndMouse::{GetKeyboardLayout, MapVirtualKeyExW, MAPVK_VK_TO_VSC_EX},
            WindowsAndMessaging::*,
        },
    };

    struct Dpi(DPI_AWARENESS_CONTEXT);

    impl Dpi {
        fn enter() -> Result<Self> {
            let previous =
                unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
            ensure!(!previous.is_null(), "无法设置窗口 DPI 坐标上下文");
            Ok(Self(previous))
        }
    }

    impl Drop for Dpi {
        fn drop(&mut self) {
            unsafe { SetThreadDpiAwarenessContext(self.0) };
        }
    }

    struct Window {
        handle: HWND,
        thread: u32,
        process: u32,
        size: (i32, i32),
    }

    impl Window {
        fn open(title: &str) -> Result<Self> {
            let handle = hwnd(title)?;
            let mut process = 0;
            let thread = unsafe { GetWindowThreadProcessId(handle, &mut process) };
            ensure!(thread != 0 && process != 0, "目标窗口已消失");
            let this = Self {
                handle,
                thread,
                process,
                size: dimensions(handle)?,
            };
            this.check()?;
            Ok(this)
        }

        fn check(&self) -> Result<()> {
            let mut process = 0;
            let tid = unsafe { GetWindowThreadProcessId(self.handle, &mut process) };
            ensure!(
                tid == self.thread
                    && process == self.process
                    && unsafe { IsWindowVisible(self.handle) != 0 && IsIconic(self.handle) == 0 },
                "目标窗口已改变、隐藏或最小化"
            );
            ensure!(
                dimensions(self.handle)? == self.size,
                "目标客户区尺寸已变化"
            );
            Ok(())
        }

        fn post(&self, message: u32, arg: usize, data: u32) -> Result<()> {
            self.check()?;
            // Sign-extending the 32-bit message parameter on 64-bit matches Win32 LPARAM.
            let data = data as i32 as isize;
            if unsafe { PostMessageW(self.handle, message, arg, data) } == 0 {
                return Err(io::Error::last_os_error()).context("目标拒绝后台窗口消息");
            }
            Ok(())
        }

        fn position(&self, p: Point) -> Result<u32> {
            client_position(p, self.size)
        }

        fn move_to(&self, p: Point) -> Result<()> {
            self.post(WM_MOUSEMOVE, 0, self.position(p)?)
        }

        fn click(&self, p: Point, button: Button, count: u32, twice: bool) -> Result<()> {
            let data = self.position(p)?;
            let (down, up, held) = match button {
                Button::Left => (WM_LBUTTONDOWN, WM_LBUTTONUP, 1),
                Button::Right => (WM_RBUTTONDOWN, WM_RBUTTONUP, 2),
                Button::Middle => (WM_MBUTTONDOWN, WM_MBUTTONUP, 16),
            };
            ensure!(
                !twice || unsafe { GetClassLongW(self.handle, GCL_STYLE) } & CS_DBLCLKS != 0,
                "目标窗口未声明接收 Windows 双击消息"
            );
            self.post(WM_MOUSEMOVE, 0, data)?;
            for i in 0..count {
                if i > 0 {
                    thread::sleep(Duration::from_millis(50));
                }
                self.post(
                    if twice && i == 1 {
                        WM_LBUTTONDBLCLK
                    } else {
                        down
                    },
                    held,
                    data,
                )?;
                self.post(up, 0, data)?;
            }
            Ok(())
        }

        fn drag(&self, start: Point, end: Point, duration: f64) -> Result<()> {
            let p1 = self.position(start)?;
            let p2 = self.position(end)?;
            let steps = ((duration * 30.0).ceil() as u32).clamp(1, 120);
            self.post(WM_MOUSEMOVE, 0, p1)?;
            self.post(WM_LBUTTONDOWN, 1, p1)?;
            let interval = Duration::from_secs_f64(duration / f64::from(steps));
            let mut last = p1;
            let moved = (|| -> Result<()> {
                for p in drag_points(start, end, steps) {
                    thread::sleep(interval);
                    let data = self.position(p)?;
                    self.post(WM_MOUSEMOVE, 1, data)?;
                    last = data;
                }
                Ok(())
            })();
            // Even on a partial failure, release to the last address we successfully sent to.
            let released = self.post(WM_LBUTTONUP, 0, if moved.is_ok() { p2 } else { last });
            moved.and(released)
        }

        fn scroll(&self, p: Point, delta: i16) -> Result<()> {
            self.position(p)?;
            let mut screen = POINT { x: p.0, y: p.1 };
            ensure!(
                unsafe { ClientToScreen(self.handle, &mut screen) } != 0,
                "无法转换滚轮消息的窗口坐标"
            );
            let data = signed_words(i16::try_from(screen.x)?, i16::try_from(screen.y)?);
            self.post(
                WM_MOUSEWHEEL,
                (u32::from(delta as u16) << 16) as usize,
                data,
            )
        }

        fn press(&self, key: u16) -> Result<()> {
            let layout = unsafe { GetKeyboardLayout(self.thread) };
            let scan = unsafe { MapVirtualKeyExW(u32::from(key), MAPVK_VK_TO_VSC_EX, layout) };
            ensure!(
                scan != 0 && scan >> 16 == 0 && (scan >> 8 == 0 || scan >> 8 == 0xe0),
                "目标窗口的输入布局不支持该后台按键"
            );
            let extended = u32::from(scan >> 8 == 0xe0);
            let data = 1 | ((scan & 0xff) << 16) | (extended << 24);
            self.post(WM_KEYDOWN, usize::from(key), data)?;
            self.post(WM_KEYUP, usize::from(key), data | (3 << 30))
        }

        fn type_text(&self, text: &str, interval: f64) -> Result<()> {
            ensure!(
                unsafe { IsWindowUnicode(self.handle) } != 0,
                "目标窗口不接收 Unicode 消息"
            );
            let delay = Duration::from_secs_f64(interval);
            for (index, ch) in text.chars().enumerate() {
                if index > 0 {
                    thread::sleep(delay);
                }
                for &mut unit in ch.encode_utf16(&mut [0; 2]) {
                    self.post(WM_CHAR, usize::from(unit), 1)?;
                }
            }
            Ok(())
        }
    }

    // Own the selected bitmap until all reads are finished, then restore/delete in Win32 order.
    struct Dib {
        dc: HDC,
        bitmap: HBITMAP,
        previous: HGDIOBJ,
    }

    impl Drop for Dib {
        fn drop(&mut self) {
            unsafe {
                if !self.previous.is_null() {
                    SelectObject(self.dc, self.previous);
                }
                if !self.bitmap.is_null() {
                    DeleteObject(self.bitmap);
                }
                DeleteDC(self.dc);
            }
        }
    }

    fn capture(window: &Window) -> Result<RgbImage> {
        window.check()?;
        let (width, height) = window.size;
        let pixels = i64::from(width) * i64::from(height);
        ensure!(
            (1..=PIXEL_LIMIT as i64).contains(&pixels),
            "截图客户区尺寸过大"
        );
        let dc = unsafe { CreateCompatibleDC(null_mut()) };
        ensure!(!dc.is_null(), "无法创建窗口截图 DC");
        let mut dib = Dib {
            dc,
            bitmap: null_mut(),
            previous: null_mut(),
        };
        let mut info: BITMAPINFO = unsafe { zeroed() };
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..info.bmiHeader
        };
        let mut memory = null_mut();
        dib.bitmap =
            unsafe { CreateDIBSection(dib.dc, &info, DIB_RGB_COLORS, &mut memory, null_mut(), 0) };
        ensure!(
            !dib.bitmap.is_null() && !memory.is_null(),
            "无法分配窗口截图位图"
        );
        let previous = unsafe { SelectObject(dib.dc, dib.bitmap) };
        ensure!(
            !previous.is_null() && previous as isize != -1,
            "无法选择窗口截图位图"
        );
        dib.previous = previous;
        unsafe { ptr::write_bytes(memory.cast::<u8>(), 0, pixels as usize * 4) };
        // PW_CLIENTONLY | PW_RENDERFULLCONTENT; never fall back to a desktop capture.
        ensure!(
            unsafe { PrintWindow(window.handle, dib.dc, 0x3) } != 0,
            "目标窗口拒绝离屏截图"
        );
        ensure!(unsafe { GdiFlush() } != 0, "窗口截图 GDI 操作未完成");
        window.check()?;
        let content = unsafe { slice::from_raw_parts(memory.cast::<u8>(), pixels as usize * 4) };
        let mut rgb = Vec::with_capacity(pixels as usize * 3);
        for bgra in content.chunks_exact(4) {
            rgb.extend_from_slice(&[bgra[2], bgra[1], bgra[0]]);
        }
        ensure!(
            rgb.iter().any(|value| *value != 0),
            "后台截图为空黑，未写入文件"
        );
        RgbImage::from_raw(width as u32, height as u32, rgb).context("窗口截图数据无效")
    }

    fn drive_path(path: &Path) -> bool {
        path.is_absolute()
            && matches!(path.components().next(), Some(Component::Prefix(prefix)) if
                matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
            && !path.components().any(|c| c == Component::ParentDir)
    }

    pub(super) fn output_location(name: &str) -> Result<(PathBuf, PathBuf)> {
        let selected = env::var_os("SIMPLERPA_SCREENSHOT_DIR")
            .map(PathBuf::from)
            .context("截图前请显式设置 SIMPLERPA_SCREENSHOT_DIR 为已存在的可信本地目录")?;
        ensure!(
            drive_path(&selected),
            "截图目录必须是本机盘符的明确绝对路径"
        );
        let dir = selected.canonicalize().context("截图输出目录不存在")?;
        ensure!(
            drive_path(&dir) && dir.is_dir(),
            "不支持网络或非本地截图目录"
        );
        let output = dir.join(name);
        match fs::symlink_metadata(&output) {
            Ok(_) => bail!("截图文件已存在，不会覆盖"),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).context("无法确认截图文件是否存在"),
        }
        Ok((dir, output))
    }

    fn screenshot(window: &Window, name: &str, region: Option<[u32; 4]>) -> Result<()> {
        let (dir, output) = output_location(name)?;
        let size = (window.size.0 as u32, window.size.1 as u32);
        if let Some(box_) = region {
            crop_bounds(box_, size)?;
        }
        let frame = capture(window)?;
        let frame = if let Some([x, y, width, height]) = region {
            image::imageops::crop_imm(&frame, x, y, width, height).to_image()
        } else {
            frame
        };
        write_png(&dir, &output, frame)
    }

    pub(super) fn perform(action: &Handler, title: &str, relative: bool) -> Result<()> {
        use Handler::*;
        let _dpi = Dpi::enter()?;
        let window = Window::open(title)?;
        match action {
            MouseClick {
                x,
                y,
                button,
                clicks,
            } => window.click(
                point(*x, *y, relative)?,
                Button::parse(button)?,
                *clicks,
                false,
            ),
            MouseDoubleClick { x, y } => {
                window.click(point(*x, *y, relative)?, Button::Left, 2, true)
            }
            MouseRightClick { x, y } => {
                window.click(point(*x, *y, relative)?, Button::Right, 1, false)
            }
            MouseMove { x, y, .. } => window.move_to(point(*x, *y, relative)?),
            MouseMoveRelative { x, y, .. } => window.move_to(point(*x, *y, true)?),
            MouseDrag {
                start_x,
                start_y,
                end_x,
                end_y,
                duration,
            } => window.drag(
                point(*start_x, *start_y, relative)?,
                point(*end_x, *end_y, relative)?,
                *duration,
            ),
            MouseScroll { x, y, clicks } => {
                window.scroll(point(*x, *y, relative)?, wheel_delta(*clicks)?)
            }
            KeyPress { key } => window.press(key_code(key)?),
            KeyType { text, interval } => window.type_text(text, *interval),
            Hotkey { keys } => window.press(key_code(&keys[0])?),
            Screenshot { filename, region } => screenshot(&window, filename, *region),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn action(kind: &str, params: Value, relative: bool) -> Result<Handler> {
        let action: Handler = serde_json::from_value(json!({
            "action_type":kind,"params":params
        }))?;
        action.validate(relative)?;
        Ok(action)
    }

    #[test]
    fn deserializes_all_eleven_legacy_types_when_safe() -> Result<()> {
        let point = json!({"x":11, "y":22});
        for kind in [
            "mouse_click",
            "mouse_double_click",
            "mouse_right_click",
            "mouse_move",
        ] {
            action(kind, point.clone(), true)?;
        }
        action("mouse_move_relative", point, false)?;
        action(
            "mouse_drag",
            json!({"start_x":1,"start_y":2,"end_x":5,"end_y":6,"duration":0.2}),
            true,
        )?;
        action("mouse_scroll", json!({"x":33,"y":44,"clicks":-2}), true)?;
        action("key_press", json!({"key":"pagedown"}), false)?;
        action("key_type", json!({"text":"中文 🦀","interval":0.1}), false)?;
        action("hotkey", json!({"keys":["escape"]}), false)?;
        action(
            "screenshot",
            json!({"filename":"任务截图.png","region":[0,2,25,20]}),
            true,
        )?;
        Ok(())
    }

    #[test]
    fn refuses_ambiguous_or_out_of_range_coordinates() {
        for params in [
            json!({}),
            json!({"x":3,"y":null}),
            json!({"x":-1,"y":2}),
            json!({"x":0,"y":32768}),
            json!({"x":0,"y":0,"clicks":0}),
            json!({"x":0,"y":0,"button":"side"}),
            json!({"x":0.5,"y":0}),
        ] {
            assert!(action("mouse_click", params, true).is_err());
        }
        assert!(action("mouse_click", json!({"x":10,"y":10}), false).is_err());
        assert!(action(
            "mouse_move_relative",
            json!({"x":10,"y":10,"duration":0.5}),
            true
        )
        .is_err());
        assert!(action(
            "mouse_drag",
            json!({"start_x":1,"start_y":2,"end_x":3}),
            true
        )
        .is_err());
        assert!(action("mouse_scroll", json!({"x":10,"y":10,"clicks":21}), true).is_err());
        assert!(client_position((10, 0), (10, 10)).is_err());
        assert!(client_position((32768, 0), (40000, 10)).is_err());
    }

    #[test]
    fn refuses_unsafe_or_unreliable_keys_and_non_typeable_text() {
        for keys in [
            json!([]),
            json!(["ctrl", "v"]),
            json!(["win", "r"]),
            json!(["alt", "f4"]),
            json!(["shift"]),
        ] {
            assert!(action("hotkey", json!({"keys":keys}), false).is_err());
        }
        assert!(action("key_press", json!({"key":"printscreen"}), false).is_err());
        assert!(action("key_type", json!({"text":"bad\nnewline"}), false).is_err());
        assert!(action("key_type", json!({"text":"a".repeat(1025)}), false).is_err());
        assert!(action(
            "key_type",
            json!({"text":"a".repeat(100),"interval":0.2}),
            false
        )
        .is_err());
        assert_eq!(key_code("Down").unwrap(), 0x28);
        assert_eq!(key_code("f24").unwrap(), 0x87);
        assert_eq!(key_code("a").unwrap(), 0x41);
    }

    #[test]
    fn validates_output_filenames_and_crop_bounds_without_touching_files() {
        for filename in [
            "../x.png",
            "a/b.png",
            "C:\\x.png",
            "NUL.png",
            "COM2.png",
            "LPT1.png",
            "COM¹.png",
            "with space.png",
            "foo.png.txt",
            "foo.png:ads",
        ] {
            assert!(
                action("screenshot", json!({"filename":filename}), false).is_err(),
                "{filename}"
            );
        }
        assert!(action(
            "screenshot",
            json!({"filename":"valid.png","region":[0,1,0,1]}),
            true
        )
        .is_err());
        assert!(action(
            "screenshot",
            json!({"filename":"valid.png","region":[0,1,10,10]}),
            false
        )
        .is_err());
        assert!(crop_bounds([u32::MAX, 1, 2, 3], (20, 20)).is_err());
        assert!(crop_bounds([5, 5, 15, 15], (20, 20)).is_ok());
    }

    #[test]
    fn screenshot_writes_rgb_png_without_replacing_existing_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let out = dir.path().join("client.png");
        let original = image::RgbImage::from_pixel(2, 1, image::Rgb([80, 7, 190]));
        write_png(dir.path(), &out, original.clone())?;
        let contents = std::fs::read(&out)?;
        assert_eq!(image::load_from_memory(&contents)?.into_rgb8(), original);
        assert!(write_png(dir.path(), &out, image::RgbImage::new(2, 1)).is_err());
        assert_eq!(std::fs::read(&out)?, contents);
        Ok(())
    }

    #[test]
    fn preserves_signed_message_fields_and_bounded_drag_endpoints() {
        assert_eq!(
            client_position((256, 511), (1000, 1000)).unwrap(),
            0x01ff_0100
        );
        assert_eq!(signed_words(-2, -5), 0xfffb_fffe);
        assert_eq!(wheel_delta(-2).unwrap(), -240);
        assert_eq!(
            drag_points((10, 30), (3, 54), 4).collect::<Vec<_>>(),
            vec![(8, 36), (7, 42), (5, 48), (3, 54)]
        );
        assert_eq!(
            drag_points((1, 1), (9, 9), 1).collect::<Vec<_>>(),
            vec![(9, 9)]
        );
    }
}
