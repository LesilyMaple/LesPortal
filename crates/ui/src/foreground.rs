use gpui_kit::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::{
    Foundation::{GetLastError, HWND, SetLastError},
    System::Threading::GetCurrentThreadId,
    UI::WindowsAndMessaging::{
        GA_ROOT, GetAncestor, GetForegroundWindow, GetWindowThreadProcessId, IsWindowVisible,
        SetForegroundWindow,
    },
};

pub fn foreground_window_handle(window: &Window) -> u64 {
    match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get() as u64,
        _ => 0,
    }
}

/// Make one foreground request from the thread owning this visible plugin window.
/// Host independently checks which window actually received the foreground.
pub fn request_window_foreground(hwnd: u64, expected_foreground: u64) -> Result<(), Option<u32>> {
    let window = hwnd as HWND;
    let mut pid = 0;
    unsafe {
        if window.is_null()
            || GetWindowThreadProcessId(window, &mut pid) != GetCurrentThreadId()
            || pid != std::process::id()
            || GetAncestor(window, GA_ROOT) != window
            || IsWindowVisible(window) == 0
        {
            return Err(None);
        }
        let foreground = GetForegroundWindow();
        if foreground == window {
            return Ok(());
        }
        if foreground as usize as u64 != expected_foreground {
            return Err(None);
        }
        SetLastError(0);
        if SetForegroundWindow(window) == 0 {
            let code = GetLastError();
            return Err((code != 0).then_some(code));
        }
    }
    Ok(())
}
