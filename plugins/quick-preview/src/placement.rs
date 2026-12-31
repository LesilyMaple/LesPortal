//! Call native window functions outside GPUI update closures.
use std::{
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow},
    System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
    UI::{
        HiDpi::{
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
            SetProcessDpiAwarenessContext,
        },
        Shell::{SHOpenFolderAndSelectItems, SHParseDisplayName, ShellExecuteW},
        WindowsAndMessaging::*,
    },
};

pub type Fault = (&'static str, Option<u32>);

pub fn enable_per_monitor_dpi() {
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

pub fn foreground() -> u64 {
    unsafe { GetForegroundWindow() as u64 }
}

fn last_error(step: &'static str) -> Fault {
    let code = std::io::Error::last_os_error().raw_os_error();
    (step, code.filter(|n| *n != 0).map(|n| n as u32))
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

pub fn place(hwnd: u64, source: u64, path: &Path, auto: bool, show: bool) -> Result<(), Fault> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let mut x = 96;
    let mut y = 96;
    unsafe {
        let monitor = MonitorFromWindow(source as HWND, MONITOR_DEFAULTTONEAREST);
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return Err(last_error("WINDOW_WORK_AREA"));
        }
        let hr = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y);
        if hr < 0 {
            return Err(("WINDOW_MONITOR_DPI", Some(hr as u32)));
        }
    }
    let RECT {
        left,
        right,
        top,
        bottom,
    } = info.rcWork;
    let (w, h) = if !auto {
        (900, 680)
    } else {
        match extension(path).as_str() {
            "pdf" => (850, 980),
            "md" | "markdown" => (820, 820),
            "docx" | "docm" | "dotx" | "dotm" => (760, 700),
            "ppt" | "pptx" | "pptm" | "potx" | "potm" | "ppsx" | "ppsm" => (960, 650),
            "xls" | "xlsx" | "xlsm" | "xltx" | "xltm" => (960, 560),
            "zip" | "rar" | "7z" => (840, 500),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "ico" | "bmp" | "svg" => (1060, 760),
            "txt" | "log" => (820, 720),
            "mp3" | "wav" => (720, 380),
            "mp4" | "mov" => (1060, 780),
            _ => (1024, 780),
        }
    };
    let width = (w * x as i32 / 96).min((right - left) * 85 / 100);
    let height = (h * y as i32 / 96).min((bottom - top) * 85 / 100);
    let position = |flags| unsafe {
        if SetWindowPos(
            hwnd as HWND,
            null_mut(),
            left + (right - left - width) / 2,
            top + (bottom - top - height) / 2,
            width,
            height,
            SWP_NOACTIVATE | SWP_NOZORDER | flags,
        ) == 0
        {
            Err(last_error("WINDOW_POSITION"))
        } else {
            Ok(())
        }
    };
    if unsafe { IsZoomed(hwnd as HWND) } == 0 {
        position(0)?;
    }
    if show && foreground() == source {
        position(SWP_SHOWWINDOW)?;
    } else if show {
        return Err(("WINDOW_ORIGIN_CHANGED", None));
    }
    Ok(())
}

pub fn pin(hwnd: u64, pinned: bool) -> bool {
    let order = if pinned { HWND_TOPMOST } else { HWND_NOTOPMOST };
    unsafe {
        SetWindowPos(
            hwnd as HWND,
            order,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        ) != 0
    }
}

// Do not pass scripts or executable associations to the shell's open verb.
pub fn can_open(path: &Path) -> bool {
    matches!(
        extension(path).as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "bmp"
            | "webp"
            | "gif"
            | "ico"
            | "svg"
            | "pdf"
            | "docx"
            | "xlsx"
            | "pptx"
            | "mp3"
            | "wav"
            | "mp4"
            | "mov"
            | "zip"
            | "7z"
            | "rar"
            | "md"
            | "markdown"
            | "txt"
            | "log"
            | "json"
            | "jsonc"
            | "yaml"
            | "yml"
            | "toml"
            | "ini"
            | "cfg"
            | "conf"
            | "xml"
    )
}

// Only an explicit open or reveal gesture can reach this worker. No command line.
pub fn launch(path: &Path, reveal: bool) -> bool {
    if !crate::content::supported(path) || (!reveal && !can_open(path)) {
        return false;
    }
    let Some(path) = path.to_str() else {
        return false;
    };
    let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    unsafe {
        if CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) < 0 {
            return false;
        }
        let ok = if reveal {
            let mut item = null_mut();
            if SHParseDisplayName(wide.as_ptr(), null_mut(), &mut item, 0, null_mut()) < 0
                || item.is_null()
            {
                false
            } else {
                let hr = SHOpenFolderAndSelectItems(item, 0, null(), 0);
                CoTaskMemFree(item.cast());
                hr >= 0
            }
        } else {
            ShellExecuteW(
                null_mut(),
                windows_sys::w!("open"),
                wide.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            ) as isize
                > 32
        };
        CoUninitialize();
        ok
    }
}
