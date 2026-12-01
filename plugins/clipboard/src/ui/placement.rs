use gpui_kit::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::{
    Foundation::{FILETIME, POINT, SYSTEMTIME},
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint},
    System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        WindowsAndMessaging::{
            GetCursorPos, GetForegroundWindow, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos,
        },
    },
};

pub(super) fn hwnd(window: &Window) -> u64 {
    match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get() as u64,
        _ => 0,
    }
}

pub(super) fn is_foreground(window: &Window) -> bool {
    let handle = hwnd(window);
    handle != 0 && unsafe { GetForegroundWindow() } as usize as u64 == handle
}

pub(super) fn position(window: &Window) {
    let handle = hwnd(window);
    if handle == 0 {
        return;
    }
    unsafe {
        let mut point = POINT::default();
        if GetCursorPos(&mut point) == 0 {
            return;
        }
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let mut area = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut area) == 0 {
            return;
        }
        let (mut dpi_x, mut dpi_y) = (96, 96);
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) < 0 {
            dpi_x = (window.scale_factor() * 96.) as u32;
            dpi_y = dpi_x;
        }
        let rect = area.rcWork;
        let available = (rect.right - rect.left, rect.bottom - rect.top);
        let width = ((740 * dpi_x / 96) as i32).min(available.0);
        let height = ((548 * dpi_y / 96) as i32).min(available.1);
        let x = rect.left + (available.0 - width) / 2;
        let y = rect.top + (available.1 / 6).min(available.1 - height);
        SetWindowPos(
            handle as _,
            std::ptr::null_mut(),
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE | SWP_NOZORDER,
        );
    }
}

pub(super) fn local_time(ms: i64) -> String {
    let Some(ticks) = u64::try_from(ms)
        .ok()
        .and_then(|n| n.checked_mul(10_000))
        .and_then(|n| n.checked_add(116_444_736_000_000_000))
    else {
        return "未知".into();
    };
    let time = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        if FileTimeToSystemTime(&time, &mut utc) == 0
            || SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) == 0
        {
            return "未知".into();
        }
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute
    )
}
