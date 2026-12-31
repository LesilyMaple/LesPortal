use gpui_kit::Window;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, IsIconic, IsWindowVisible, SW_SHOWNOACTIVATE, ShowWindow,
};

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
