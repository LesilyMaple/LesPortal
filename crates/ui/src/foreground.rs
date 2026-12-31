use gpui_kit::{App, Bounds, DisplayId, Pixels, Size, Window, WindowBounds, WindowOptions, point};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::{
    Foundation::{GetLastError, HWND, SetLastError},
    System::Threading::GetCurrentThreadId,
    UI::WindowsAndMessaging::{
        GA_ROOT, GetAncestor, GetForegroundWindow, GetWindowThreadProcessId, IsWindowVisible,
        SetForegroundWindow,
    },
};

/// GPUI's Windows backend identifies displays by their HMONITOR.
pub fn pointer_display() -> Option<DisplayId> {
    use windows_sys::Win32::{
        Foundation::POINT,
        Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint},
        UI::WindowsAndMessaging::GetCursorPos,
    };
    let mut cursor = POINT::default();
    if unsafe { GetCursorPos(&mut cursor) } == 0 {
        return None;
    }
    let monitor = unsafe { MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST) };
    (!monitor.is_null()).then(|| DisplayId::from(monitor as usize as u64))
}

pub enum PointerPlacement {
    Center,
    UpperSixth,
    MainWindow,
}

/// Choose the display and logical client rectangle together, before GPUI
/// creates the HWND. Coordinates on mixed-DPI desktops are display-relative.
pub fn pointer_window_options(
    preferred: Size<Pixels>,
    placement: PointerPlacement,
    cx: &App,
) -> WindowOptions {
    let display = pointer_display()
        .and_then(|id| cx.find_display(id))
        .or_else(|| cx.primary_display());
    let Some(display) = display else {
        return WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, preferred, cx)),
            ..Default::default()
        };
    };
    let work = display.visible_bounds();
    let fit = |requested: Pixels, available: Pixels| {
        if matches!(placement, PointerPlacement::MainWindow) && requested > available {
            available * 0.9
        } else {
            requested.min(available)
        }
    };
    let size = gpui_kit::size(
        fit(preferred.width, work.size.width),
        fit(preferred.height, work.size.height),
    );
    let free_height = work.size.height - size.height;
    let y = match placement {
        PointerPlacement::UpperSixth => (work.size.height / 6.).min(free_height),
        _ => free_height / 2.,
    };
    let origin = work.origin + point((work.size.width - size.width) / 2., y);
    WindowOptions {
        display_id: Some(display.id()),
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(origin, size))),
        ..Default::default()
    }
}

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
