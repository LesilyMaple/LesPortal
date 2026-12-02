use gpui_kit::{Pixels, Size, Window, px};
use windows_sys::Win32::{
    Foundation::POINT,
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint},
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        WindowsAndMessaging::{
            GetCursorPos, GetForegroundWindow, IsIconic, IsWindowVisible, SW_SHOWNOACTIVATE,
            SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos, ShowWindow,
        },
    },
};

const WIDTH: i32 = 640;
const HEIGHT: i32 = 520;

pub(super) fn size() -> Size<Pixels> {
    gpui_kit::size(px(WIDTH as f32), px(HEIGHT as f32))
}

pub(super) fn is_foreground(window: &Window) -> bool {
    let hwnd = lesportal_ui::foreground_window_handle(window);
    hwnd != 0 && unsafe { GetForegroundWindow() } as usize as u64 == hwnd
}

pub(super) fn restore_if_minimized(handle: u64) -> bool {
    let hwnd = handle as _;
    unsafe {
        if IsIconic(hwnd) != 0 {
            // Host accepts only a visible, unminimized window for foreground handoff.
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0
    }
}

pub(super) fn center_on_pointer_display(window: &Window) {
    let hwnd = lesportal_ui::foreground_window_handle(window);
    let mut pointer = POINT::default();
    unsafe {
        if hwnd == 0 || GetCursorPos(&mut pointer) == 0 {
            return;
        }
        let monitor = MonitorFromPoint(pointer, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return;
        }
        let fallback = (96. * window.scale_factor()) as u32;
        let (mut xdpi, mut ydpi) = (fallback, fallback);
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut xdpi, &mut ydpi) < 0 {
            (xdpi, ydpi) = (fallback, fallback);
        }
        let area = info.rcWork;
        let available_width = area.right - area.left;
        let available_height = area.bottom - area.top;
        let width = (WIDTH * xdpi as i32 / 96).min(available_width);
        let height = (HEIGHT * ydpi as i32 / 96).min(available_height);
        SetWindowPos(
            hwnd as _,
            std::ptr::null_mut(),
            area.left + (available_width - width) / 2,
            area.top + (available_height - height) / 2,
            width,
            height,
            SWP_NOACTIVATE | SWP_NOZORDER,
        );
    }
}
