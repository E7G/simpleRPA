use anyhow::{bail, ensure, Result};
use image::GrayImage;
use std::{ffi::c_void, mem::size_of, ptr::null_mut, slice};
use windows_sys::Win32::{
    Foundation::{BOOL, HWND, LPARAM, RECT},
    Graphics::Gdi::*,
    Storage::Xps::PrintWindow,
    UI::{
        HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2},
        WindowsAndMessaging::*,
    },
};

fn search_hwnd(title: &str) -> Result<Option<HWND>> {
    struct Search<'a> {
        title: &'a str,
        found: Vec<HWND>,
    }
    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> BOOL {
        let search = &mut *(data as *mut Search<'_>);
        let mut text = [0_u16; 1024];
        let size = GetWindowTextW(hwnd, text.as_mut_ptr(), text.len() as i32);
        if size > 0 && String::from_utf16_lossy(&text[..size as usize]) == search.title {
            search.found.push(hwnd);
        }
        1
    }
    let mut search = Search {
        title,
        found: Vec::new(),
    };
    ensure!(
        unsafe { EnumWindows(Some(visit), &mut search as *mut Search<'_> as LPARAM) } != 0,
        "无法枚举当前会话的窗口"
    );
    match search.found.as_slice() {
        [] => Ok(None),
        [window] => Ok(Some(*window)),
        other => bail!(
            "要求标题精确匹配且唯一：{title}（匹配 {} 个窗口）",
            other.len()
        ),
    }
}

pub(crate) fn hwnd(title: &str) -> Result<HWND> {
    search_hwnd(title)?.ok_or_else(|| anyhow::anyhow!("未找到完整标题为 {title} 的窗口"))
}

pub fn present(title: &str) -> Result<bool> {
    let _dpi = Dpi::enter();
    if let Some(window) = search_hwnd(title)? {
        dimensions(window)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

pub(crate) struct Dpi(windows_sys::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT);
impl Dpi {
    pub(crate) fn enter() -> Self {
        Self(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}
impl Drop for Dpi {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { SetThreadDpiAwarenessContext(self.0) };
        }
    }
}

pub(crate) fn dimensions(window: HWND) -> Result<(i32, i32)> {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    ensure!(
        unsafe { GetClientRect(window, &mut rect) } != 0,
        "读取窗口客户区失败"
    );
    ensure!(rect.right > 0 && rect.bottom > 0, "窗口客户区为空");
    Ok((rect.right, rect.bottom))
}

pub fn ready(title: &str) -> Result<()> {
    let _dpi = Dpi::enter();
    dimensions(hwnd(title)?)?;
    Ok(())
}

pub fn click(title: &str, x: i32, y: i32, button: &str) -> Result<()> {
    let _dpi = Dpi::enter();
    let window = hwnd(title)?;
    let (width, height) = dimensions(window)?;
    ensure!(
        x < width && y < height && x <= i16::MAX.into() && y <= i16::MAX.into(),
        "点击超出窗口客户区"
    );
    let (down, up, state) = match button {
        "left" => (WM_LBUTTONDOWN, WM_LBUTTONUP, 1),
        "right" => (WM_RBUTTONDOWN, WM_RBUTTONUP, 2),
        "middle" => (WM_MBUTTONDOWN, WM_MBUTTONUP, 16),
        _ => bail!("不支持的鼠标按钮 {button}"),
    };
    let point = (x as isize) | ((y as isize) << 16);
    ensure!(
        unsafe { PostMessageW(window, down, state, point) } != 0,
        "目标拒绝后台按下"
    );
    ensure!(
        unsafe { PostMessageW(window, up, 0, point) } != 0,
        "目标拒绝后台松开"
    );
    Ok(())
}

pub fn screenshot(title: &str) -> Result<GrayImage> {
    let _dpi = Dpi::enter();
    let window = hwnd(title)?;
    let (width, height) = dimensions(window)?;
    ensure!(
        i64::from(width) * i64::from(height) <= 8_388_608,
        "窗口客户区尺寸过大"
    );
    unsafe {
        let dc = CreateCompatibleDC(null_mut());
        ensure!(!dc.is_null(), "无法创建截图 DC");
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = width;
        info.bmiHeader.biHeight = -height;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;
        let mut pixels: *mut c_void = null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut pixels, null_mut(), 0);
        if bitmap.is_null() || pixels.is_null() {
            if !bitmap.is_null() {
                DeleteObject(bitmap);
            }
            DeleteDC(dc);
            bail!("无法分配窗口截图");
        }
        let old = SelectObject(dc, bitmap);
        let rendered = !old.is_null() && PrintWindow(window, dc, 0x3) != 0;
        GdiFlush();
        let gray = rendered.then(|| {
            slice::from_raw_parts(pixels.cast::<u8>(), (width * height * 4) as usize)
                .as_chunks::<4>()
                .0
                .iter()
                .map(|p| {
                    ((2126 * u32::from(p[2]) + 7152 * u32::from(p[1]) + 722 * u32::from(p[0]))
                        / 10_000) as u8
                })
                .collect::<Vec<_>>()
        });
        if !old.is_null() {
            SelectObject(dc, old);
        }
        DeleteObject(bitmap);
        DeleteDC(dc);
        let Some(gray) = gray else {
            bail!("目标窗口无法离屏渲染")
        };
        ensure!(gray.iter().any(|&value| value != 0), "后台截图全黑");
        GrayImage::from_raw(width as u32, height as u32, gray)
            .ok_or_else(|| anyhow::anyhow!("窗口截图尺寸无效"))
    }
}
