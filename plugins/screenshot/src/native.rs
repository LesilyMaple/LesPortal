mod size_limit;
pub use size_limit::limit_window_height;

use crate::geometry::{Area, Pt};
use gpui_kit::Window;
use image::RgbaImage;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    cell::RefCell,
    ffi::OsString,
    mem::size_of,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    System::{
        Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
        DataExchange::*,
        Memory::*,
        Ole::{CF_DIB, CF_UNICODETEXT},
        Threading::GetCurrentThreadId,
    },
    UI::{Controls::Dialogs::*, HiDpi::*, WindowsAndMessaging::*},
};

pub fn hwnd(w: &Window) -> HWND {
    match HasWindowHandle::window_handle(w).map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get() as HWND,
        _ => null_mut(),
    }
}
pub fn enable_dpi() {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}
pub fn event_point(window: &Window, location: gpui_kit::Point<gpui_kit::Pixels>) -> Pt {
    let scale = window.scale_factor();
    let mut point = POINT {
        x: (f32::from(location.x) * scale).round() as i32,
        y: (f32::from(location.y) * scale).round() as i32,
    };
    if unsafe { ClientToScreen(hwnd(window), &mut point) } != 0 {
        Pt::new(point.x, point.y)
    } else {
        cursor()
    }
}
pub fn cursor() -> Pt {
    let mut p = POINT::default();
    unsafe {
        GetCursorPos(&mut p);
    }
    Pt::new(p.x, p.y)
}
fn area(r: RECT) -> Area {
    Area::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
}
pub fn monitors() -> Vec<Area> {
    unsafe extern "system" fn add(_: HMONITOR, _: HDC, r: *mut RECT, data: LPARAM) -> i32 {
        unsafe {
            (*(data as *mut Vec<Area>)).push(area(*r));
        }
        1
    }
    let mut list = Vec::new();
    unsafe {
        EnumDisplayMonitors(null_mut(), null(), Some(add), (&raw mut list) as isize);
    }
    list
}
pub fn monitor_at(p: Pt) -> Option<(Area, gpui_kit::DisplayId)> {
    let handle = unsafe { MonitorFromPoint(POINT { x: p.x, y: p.y }, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(handle, &mut info) } == 0 {
        return None;
    }
    // GPUI's Windows display IDs are the HMONITOR values.
    Some((
        area(info.rcMonitor),
        gpui_kit::DisplayId::new(handle as usize as u64),
    ))
}
pub fn window_at(point: Pt, overlays: &[HWND]) -> Option<Area> {
    struct Hit<'a> {
        point: Pt,
        overlays: &'a [HWND],
        found: Option<Area>,
    }
    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> i32 {
        unsafe {
            let hit = &mut *(data as *mut Hit<'_>);
            if hit.overlays.contains(&hwnd) || IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
                return 1;
            }
            let mut cloaked = 0u32;
            DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as u32, (&raw mut cloaked).cast(), 4);
            if cloaked != 0 {
                return 1;
            }
            let mut class = [0u8; 64];
            let length = GetClassNameA(hwnd, class.as_mut_ptr(), class.len() as i32);
            if matches!(&class[..length as usize], b"Progman" | b"WorkerW") {
                return 1;
            }

            let mut rect = RECT::default();
            if DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS as u32,
                (&raw mut rect).cast(),
                size_of::<RECT>() as u32,
            ) < 0
                && GetWindowRect(hwnd, &mut rect) == 0
            {
                return 1;
            }
            let bounds = area(rect);
            if bounds.w >= 4 && bounds.h >= 4 && bounds.has(hit.point) {
                hit.found = Some(bounds);
                return 0;
            }
        }
        1
    }
    let mut hit = Hit {
        point,
        overlays,
        found: None,
    };
    unsafe {
        EnumWindows(Some(visit), (&raw mut hit) as LPARAM);
    }
    hit.found
}
pub fn popup(h: HWND, r: Area, activate: bool) -> Result<(), String> {
    if h.is_null() {
        return Err("无法建立置顶窗口".into());
    }
    let dpi = unsafe { GetDpiForWindow(h) };
    let placed = place_popup(h, r, activate);
    if placed.is_err() && unsafe { GetDpiForWindow(h) } != dpi {
        // WM_DPICHANGED can apply its suggested rect inside the first SetWindowPos.
        return place_popup(h, r, activate);
    }
    placed
}
fn place_popup(h: HWND, r: Area, activate: bool) -> Result<(), String> {
    unsafe {
        let style = GetWindowLongW(h, GWL_STYLE) as u32;
        SetWindowLongW(
            h,
            GWL_STYLE,
            ((style & !(WS_CAPTION | WS_THICKFRAME)) | WS_POPUP) as i32,
        );
        let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        SetWindowLongW(
            h,
            GWL_EXSTYLE,
            ((ex & !WS_EX_APPWINDOW) | WS_EX_TOOLWINDOW) as i32,
        );
        let preference = 1u32;
        DwmSetWindowAttribute(
            h,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            (&raw const preference).cast(),
            4,
        );
        let shown = SetWindowPos(
            h,
            HWND_TOPMOST,
            r.x,
            r.y,
            r.w,
            r.h,
            SWP_FRAMECHANGED | SWP_SHOWWINDOW | if activate { 0 } else { SWP_NOACTIVATE },
        );
        let mut actual = RECT::default();
        if shown == 0
            || IsWindowVisible(h) == 0
            || GetWindowRect(h, &mut actual) == 0
            || area(actual) != r
        {
            return Err("无法在指定显示器上定位截图窗口".into());
        }
        if activate {
            SetForegroundWindow(h);
        }
    }
    Ok(())
}
pub fn foreground(h: HWND) -> bool {
    unsafe { GetForegroundWindow() == h }
}
pub fn flush() {
    unsafe {
        DwmFlush();
    }
}
pub fn hide(h: HWND) {
    unsafe {
        ShowWindow(h, SW_HIDE);
    }
}
pub fn position(h: HWND, r: Area) {
    unsafe {
        let before = GetDpiForWindow(h);
        let move_to = || {
            SetWindowPos(
                h,
                HWND_TOPMOST,
                r.x,
                r.y,
                r.w,
                r.h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
        };
        if move_to() != 0 && GetDpiForWindow(h) != before {
            let mut actual = RECT::default();
            if GetWindowRect(h, &mut actual) != 0 && area(actual) != r {
                move_to();
            }
        }
    }
}
pub fn protect(h: HWND) {
    unsafe {
        SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
    }
}
pub fn capture_mouse(h: HWND) {
    unsafe {
        windows_sys::Win32::UI::Input::KeyboardAndMouse::SetCapture(h);
    }
}
pub fn release_mouse() {
    unsafe {
        windows_sys::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture();
    }
}

// A top-down 32-bit DIB shared by the capture and annotation renderers.
pub struct Dib {
    pub dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut u8,
    w: u32,
    h: u32,
}
impl Dib {
    pub fn new(w: u32, h: u32) -> Result<Self, String> {
        let len = u64::from(w) * u64::from(h) * 4;
        if w == 0 || h == 0 || len > 512 * 1024 * 1024 {
            return Err("图像尺寸过大或为空".into());
        }
        let mut info = BITMAPINFO::default();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        };
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            if dc.is_null() {
                return Err("无法创建图像设备".into());
            }
            let mut bits = null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if bitmap.is_null() {
                DeleteDC(dc);
                return Err("无法分配图像".into());
            }
            let previous = SelectObject(dc, bitmap);
            Ok(Self {
                dc,
                bitmap,
                previous,
                bits: bits.cast(),
                w,
                h,
            })
        }
    }
    pub fn load(img: &RgbaImage) -> Result<Self, String> {
        let d = Self::new(img.width(), img.height())?;
        let out = unsafe { std::slice::from_raw_parts_mut(d.bits, img.as_raw().len()) };
        for (bgra, rgba) in out.chunks_exact_mut(4).zip(img.pixels()) {
            bgra.copy_from_slice(&[rgba[2], rgba[1], rgba[0], 255])
        }
        Ok(d)
    }
    pub fn image(&self) -> RgbaImage {
        unsafe {
            GdiFlush();
        }
        let mut data =
            unsafe { std::slice::from_raw_parts(self.bits, self.w as usize * self.h as usize * 4) }
                .to_vec();
        for p in data.chunks_exact_mut(4) {
            p.swap(0, 2);
            p[3] = 255
        }
        RgbaImage::from_raw(self.w, self.h, data).unwrap()
    }
}
impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}
pub fn capture(r: Area) -> Result<RgbaImage, String> {
    let d = Dib::new(r.w as u32, r.h as u32)?;
    unsafe {
        let screen = GetDC(null_mut());
        if screen.is_null() {
            return Err("无法读取当前桌面".into());
        }
        let ok = BitBlt(d.dc, 0, 0, r.w, r.h, screen, r.x, r.y, SRCCOPY | CAPTUREBLT);
        ReleaseDC(null_mut(), screen);
        if ok == 0 {
            return Err("无法截取该桌面区域".into());
        }
    }
    Ok(d.image())
}
pub fn copy_image(h: HWND, img: &RgbaImage, ticket: &crate::ipc::Ticket) -> Result<(), String> {
    let (w, ht) = img.dimensions();
    let header = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w as i32,
        biHeight: -(ht as i32),
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..Default::default()
    };
    unsafe {
        let bytes = header.biSize as usize + img.as_raw().len();
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if handle.is_null() {
            return Err("无法分配剪贴板图像".into());
        }
        let data = GlobalLock(handle).cast::<u8>();
        if data.is_null() {
            GlobalFree(handle);
            return Err("无法锁定剪贴板图像".into());
        }
        std::ptr::copy_nonoverlapping(
            (&raw const header).cast::<u8>(),
            data,
            header.biSize as usize,
        );
        let pixels =
            std::slice::from_raw_parts_mut(data.add(header.biSize as usize), img.as_raw().len());
        for (p, c) in pixels.chunks_exact_mut(4).zip(img.pixels()) {
            p.copy_from_slice(&[c[2], c[1], c[0], 255])
        }
        GlobalUnlock(handle);
        publish_clipboard(h, handle, CF_DIB, Some(ticket))
    }
}

pub fn copy_text(window: &Window, text: &str) -> Result<(), String> {
    if text.contains('\0') {
        return Err("文字包含无法写入剪贴板的空字符".into());
    }
    let wide: Vec<_> = text.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, size_of_val(wide.as_slice()));
        if memory.is_null() {
            return Err(format!(
                "无法分配剪贴板文字 · {}",
                std::io::Error::last_os_error()
            ));
        }
        let data = GlobalLock(memory).cast::<u16>();
        if data.is_null() {
            let e = std::io::Error::last_os_error();
            GlobalFree(memory);
            return Err(format!("无法锁定剪贴板文字 · {e}"));
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), data, wide.len());
        GlobalUnlock(memory);
        publish_clipboard(hwnd(window), memory, CF_UNICODETEXT, None)
    }
}

// SetClipboardData takes ownership of the allocation only on success.
fn publish_clipboard(
    owner: HWND,
    memory: HGLOBAL,
    format: u16,
    ticket: Option<&crate::ipc::Ticket>,
) -> Result<(), String> {
    let open = || unsafe {
        if owner.is_null() {
            return Err("无法取得剪贴板所属窗口".into());
        }
        let mut attempts = 0;
        while OpenClipboard(owner) == 0 {
            attempts += 1;
            if attempts >= 5 {
                return Err(format!(
                    "剪贴板正被占用，请重试 · {}",
                    std::io::Error::last_os_error()
                ));
            }
            std::thread::sleep(Duration::from_millis(12));
        }
        Ok(())
    };
    let result = open().and_then(|()| unsafe {
        let write = || {
            if EmptyClipboard() != 0 && !SetClipboardData(format.into(), memory).is_null() {
                Ok(())
            } else {
                Err(format!(
                    "写入剪贴板失败 · {}",
                    std::io::Error::last_os_error()
                ))
            }
        };
        let result = match ticket {
            Some(ticket) => ticket.commit_if_active(write),
            None => write(),
        };
        CloseClipboard();
        result
    });
    if result.is_err() {
        unsafe {
            GlobalFree(memory);
        }
    }
    result
}

pub fn open_http_url(url: &url::Url) -> Result<(), String> {
    if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
        return Err("只能打开 HTTP 或 HTTPS 链接".into());
    }
    let url: Vec<_> = url.as_str().encode_utf16().chain(Some(0)).collect();
    let result = unsafe {
        windows_sys::Win32::UI::Shell::ShellExecuteW(
            null_mut(),
            windows_sys::w!("open"),
            url.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    if result <= 32 {
        return Err(format!(
            "无法打开链接 · {}",
            std::io::Error::from_raw_os_error(result as i32)
        ));
    }
    Ok(())
}
unsafe extern "system" fn file_format_changed(
    hwnd: HWND,
    msg: u32,
    _: WPARAM,
    data: LPARAM,
) -> usize {
    if msg == WM_NOTIFY && data != 0 {
        let notification = unsafe { &*(data as *const OFNOTIFYW) };
        if notification.hdr.code == CDN_TYPECHANGE && !notification.lpOFN.is_null() {
            let second = unsafe { (*notification.lpOFN).nFilterIndex } == 2;
            let ext = if second {
                windows_sys::w!("jpg")
            } else {
                windows_sys::w!("png")
            };
            unsafe {
                SendMessageW(GetParent(hwnd), CDM_SETDEFEXT, 0, ext as isize);
            }
        }
    }
    0
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SaveFormat {
    Image,
    LongPng,
    Mp4,
}

pub struct SaveDialog {
    stop: Arc<AtomicBool>,
    finished: async_channel::Receiver<()>,
}

impl SaveDialog {
    pub fn dismiss(&self) {
        self.stop.store(true, Ordering::Release);
    }
    pub async fn wait(&self) {
        let _ = self.finished.recv().await;
    }
}

type SaveChoice = Result<Option<PathBuf>, String>;

pub fn open_save_dialog(
    owner: HWND,
    format: SaveFormat,
    cancelled: Arc<AtomicBool>,
) -> Result<(SaveDialog, async_channel::Receiver<SaveChoice>), String> {
    let (result, choice) = async_channel::bounded(1);
    let (alive, finished) = async_channel::bounded::<()>(1);
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = stop.clone();
    // The owner is kept alive by Run until this thread leaves the native modal loop.
    let owner = owner as isize;
    std::thread::Builder::new()
        .name("screenshot-save-dialog".into())
        .spawn(move || {
            let picked = show_save_dialog(owner as HWND, format, cancelled, stopping);
            drop(alive);
            let _ = result.try_send(picked);
        })
        .map_err(|e| format!("无法启动保存对话框 · {e}"))?;
    Ok((SaveDialog { stop, finished }, choice))
}

thread_local! {
    static DIALOG_CANCEL: RefCell<Option<(Arc<AtomicBool>, Arc<AtomicBool>)>> = const { RefCell::new(None) };
}

// Closing both the shell dialog and an open overwrite prompt is necessary
// before Windows can release the owner. Only touch dialogs on this dedicated STA.
unsafe extern "system" fn cancel_save_dialog(_: HWND, _: u32, _: usize, _: u32) {
    if DIALOG_CANCEL.with(|slot| {
        slot.borrow().as_ref().is_some_and(|(cancel, stop)| {
            cancel.load(Ordering::Acquire) || stop.load(Ordering::Acquire)
        })
    }) {
        unsafe {
            EnumThreadWindows(GetCurrentThreadId(), Some(close_save_dialog), 0);
        }
    }
}

unsafe extern "system" fn close_save_dialog(hwnd: HWND, _: LPARAM) -> i32 {
    let mut class = [0u16; 32];
    let n = unsafe { GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32) };
    if class[..n as usize]
        .iter()
        .copied()
        .eq("#32770".encode_utf16())
    {
        unsafe {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
    }
    1
}

fn show_save_dialog(
    owner: HWND,
    format: SaveFormat,
    cancelled: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) -> SaveChoice {
    if cancelled.load(Ordering::Acquire) || stop.load(Ordering::Acquire) {
        return Ok(None);
    }
    let hr = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
    if hr < 0 {
        return Err(format!("初始化保存对话框失败 · HRESULT 0x{hr:08X}"));
    }
    let timer = unsafe { SetTimer(null_mut(), 0, 100, Some(cancel_save_dialog)) };
    if timer == 0 {
        let error = std::io::Error::last_os_error();
        unsafe {
            CoUninitialize();
        }
        return Err(format!("无法监听保存对话框取消 · {error}"));
    }
    DIALOG_CANCEL.with(|slot| slot.replace(Some((cancelled.clone(), stop.clone()))));
    let picked = if cancelled.load(Ordering::Acquire) || stop.load(Ordering::Acquire) {
        Ok(None)
    } else {
        choose_path(owner, format)
    };
    DIALOG_CANCEL.with(|slot| slot.take());
    unsafe {
        KillTimer(null_mut(), timer);
        CoUninitialize();
    }
    picked
}

fn default_save_directory(video: bool) -> Option<Vec<u16>> {
    use windows_sys::Win32::UI::Shell::{FOLDERID_Pictures, FOLDERID_Videos, SHGetKnownFolderPath};
    let mut folder = null_mut();
    let known = if video {
        &FOLDERID_Videos
    } else {
        &FOLDERID_Pictures
    };
    let hr = unsafe { SHGetKnownFolderPath(known, 0, null_mut(), &mut folder) };
    if folder.is_null() {
        return None;
    }
    let path = (hr >= 0).then(|| unsafe {
        let mut len = 0;
        while *folder.add(len) != 0 {
            len += 1;
        }
        PathBuf::from(OsString::from_wide(std::slice::from_raw_parts(folder, len)))
    });
    unsafe { windows_sys::Win32::System::Com::CoTaskMemFree(folder.cast()) };
    let path = path?.join("LesPortal");
    std::fs::create_dir_all(&path).ok()?;
    Some(path.as_os_str().encode_wide().chain(Some(0)).collect())
}

fn choose_path(owner: HWND, format: SaveFormat) -> SaveChoice {
    let video = format == SaveFormat::Mp4;
    let long = format == SaveFormat::LongPng;
    let filters = if video {
        "MP4 视频\0*.mp4\0\0"
    } else if long {
        "PNG 图片\0*.png\0\0"
    } else {
        "PNG 图片\0*.png\0JPEG 图片\0*.jpg;*.jpeg\0\0"
    };
    let filters: Vec<_> = filters.encode_utf16().collect();
    let directory = default_save_directory(video);
    let mut buf = vec![0u16; 32768];
    let (title, prefix, suffix) = match format {
        SaveFormat::Image => (windows_sys::w!("保存截图"), "screenshot", ""),
        SaveFormat::LongPng => (windows_sys::w!("保存长截图"), "longshot", ".png"),
        SaveFormat::Mp4 => (windows_sys::w!("保存录屏"), "record", ".mp4"),
    };
    let mut now = SYSTEMTIME::default();
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut now) };
    let base = format!(
        "{prefix}-{:04}{:02}{:02}-{:02}{:02}{:02}{suffix}",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond
    );
    for (b, c) in buf.iter_mut().zip(base.encode_utf16()) {
        *b = c;
    }
    let mut ofn = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrTitle: title,
        lpstrInitialDir: directory.as_ref().map_or(null(), |path| path.as_ptr()),
        lpstrFilter: filters.as_ptr(),
        nFilterIndex: 1,
        lpstrFile: buf.as_mut_ptr(),
        nMaxFile: buf.len() as u32,
        lpstrDefExt: if video {
            windows_sys::w!("mp4")
        } else {
            windows_sys::w!("png")
        },
        lpfnHook: if !video && !long {
            Some(file_format_changed)
        } else {
            None
        },
        Flags: OFN_OVERWRITEPROMPT
            | OFN_NOTESTFILECREATE
            | OFN_NOCHANGEDIR
            | OFN_PATHMUSTEXIST
            | OFN_EXPLORER
            | if !video && !long { OFN_ENABLEHOOK } else { 0 },
        ..Default::default()
    };
    if unsafe { GetSaveFileNameW(&mut ofn) } == 0 {
        let error = unsafe { CommDlgExtendedError() };
        return if error == 0 {
            Ok(None)
        } else {
            Err(format!(
                "无法打开保存对话框 · CommDlgExtendedError 0x{error:04X}"
            ))
        };
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let destination = PathBuf::from(OsString::from_wide(&buf[..len]));
    let ext = destination
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if video && ext != "mp4" {
        return Err("录屏文件请使用 .mp4 扩展名".into());
    }
    if long && ext != "png" {
        return Err("长截图请使用 .png 扩展名".into());
    }
    if !video && !long && !matches!(ext.as_str(), "png" | "jpg" | "jpeg") {
        return Err("图片请使用 .png、.jpg 或 .jpeg 扩展名".into());
    }
    Ok(Some(destination))
}
pub fn prepare_image(
    img: &RgbaImage,
    dst: &Path,
) -> Result<(tempfile::NamedTempFile, PathBuf), String> {
    use image::ImageFormat;
    let parent = dst
        .parent()
        .ok_or("无效的保存路径")?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let name = dst.file_name().ok_or("无效的保存文件名")?;
    let jpeg = dst
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg"));
    let mut tmp = tempfile::NamedTempFile::new_in(&parent).map_err(|e| e.to_string())?;
    let mut writer = std::io::BufWriter::new(tmp.as_file_mut());
    if jpeg {
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut writer, 90)
            .encode_image(img)
            .map_err(|e| e.to_string())?
    } else {
        img.write_to(&mut writer, ImageFormat::Png)
            .map_err(|e| e.to_string())?
    }
    std::io::Write::flush(&mut writer).map_err(|e| e.to_string())?;
    drop(writer);
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    Ok((tmp, parent.join(name)))
}
