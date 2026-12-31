use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::{
        GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
        MonitorFromWindow,
    },
    UI::{
        HiDpi::{
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
            SetProcessDpiAwarenessContext,
        },
        WindowsAndMessaging::{
            GetCursorPos, GetForegroundWindow, GetWindowRect, GetWindowTextW,
            GetWindowThreadProcessId, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE,
            SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetWindowPos,
        },
    },
};

pub const WIDTH: f32 = 376.;
pub type Fault = (&'static str, Option<u32>);

pub fn enable_per_monitor_dpi() {
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

fn last_error(step: &'static str) -> Fault {
    let code = std::io::Error::last_os_error().raw_os_error();
    (step, code.filter(|n| *n != 0).map(|n| n as u32))
}

#[derive(Clone, Copy)]
pub struct Anchor {
    work: RECT,
    scale_x: f32,
    scale_y: f32,
}

impl Anchor {
    pub fn at_pointer() -> Result<Self, Fault> {
        let mut p = POINT::default();
        if unsafe { GetCursorPos(&mut p) } == 0 {
            return Err(last_error("WINDOW_POINTER"));
        }
        Self::on_monitor(unsafe { MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST) })
    }

    fn on_monitor(monitor: HMONITOR) -> Result<Self, Fault> {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            if GetMonitorInfoW(monitor, &mut info) == 0 {
                return Err(last_error("WINDOW_WORK_AREA"));
            }
            let (mut x, mut y) = (96, 96);
            let hr = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y);
            if hr < 0 {
                return Err(("WINDOW_MONITOR_DPI", Some(hr as u32)));
            }
            Ok(Self {
                work: info.rcWork,
                scale_x: x as f32 / 96.,
                scale_y: y as f32 / 96.,
            })
        }
    }

    pub fn show(&self, hwnd: u64, height: f32) -> Result<(), Fault> {
        self.place(hwnd, height, None)
    }

    // A new session changes the list height. Keep the popup where the user dragged
    // it, including when the new monitor has a different DPI.
    pub fn resize(hwnd: u64, height: f32) -> Result<(), Fault> {
        let mut current = RECT::default();
        if unsafe { GetWindowRect(hwnd as HWND, &mut current) } == 0 {
            return Err(last_error("WINDOW_POSITION"));
        }
        let monitor = unsafe { MonitorFromWindow(hwnd as HWND, MONITOR_DEFAULTTONEAREST) };
        Self::on_monitor(monitor)?.place(hwnd, height, Some(current))
    }

    fn place(&self, hwnd: u64, height: f32, current: Option<RECT>) -> Result<(), Fault> {
        let area = self.work;
        let available = area.right - area.left;
        let width = ((WIDTH * self.scale_x).round() as i32).min(available);
        let top = area.top + (area.bottom - area.top) / 6;
        let height = ((height * self.scale_y).ceil() as i32).min(area.bottom - top);
        let (left, top) = match current {
            Some(rect) => (
                rect.left.clamp(area.left, area.right - width),
                rect.top.clamp(area.top, area.bottom - height),
            ),
            None => (area.left + (available - width) / 2, top),
        };
        let place = |extra| unsafe {
            if SetWindowPos(
                hwnd as HWND,
                std::ptr::null_mut(),
                left,
                top,
                width,
                height,
                SWP_NOACTIVATE | SWP_NOZORDER | extra,
            ) == 0
            {
                Err(last_error("WINDOW_POSITION"))
            } else {
                Ok(())
            }
        };
        // WM_DPICHANGED can apply a suggested rectangle during the first move.
        // Position the hidden HWND before revealing it at the final target pixels.
        let Some(actual) = current else {
            place(0)?;
            return place(SWP_SHOWWINDOW);
        };
        if (actual.left, actual.top, actual.right, actual.bottom)
            != (left, top, left + width, top + height)
        {
            place(0)?;
        }
        Ok(())
    }
}

pub fn foreground() -> u64 {
    unsafe { GetForegroundWindow() as usize as u64 }
}

/// Older Hosts can also foreground a launch window before dispatching volume.mixer.
pub fn is_launch_surface(hwnd: u64, host: u32) -> bool {
    let mut pid = 0;
    let mut title = [0u16; 96];
    unsafe {
        if GetWindowThreadProcessId(hwnd as HWND, &mut pid) == 0 || pid != host {
            return false;
        }
        let n = GetWindowTextW(hwnd as HWND, title.as_mut_ptr(), title.len() as i32);
        let title = &title[..n as usize];
        [
            lesportal_ui::zh!("palette.title"),
            lesportal_ui::zh!("foreground.title"),
        ]
        .iter()
        .any(|s| title.iter().copied().eq(s.encode_utf16()))
    }
}

fn z_order(hwnd: u64, after: HWND) -> Result<(), Fault> {
    if unsafe {
        SetWindowPos(
            hwnd as HWND,
            after,
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
        )
    } == 0
    {
        return Err(last_error("WINDOW_Z_ORDER"));
    }
    Ok(())
}

pub fn yield_topmost(hwnd: u64, foreground: u64) -> Result<(), Fault> {
    z_order(hwnd, HWND_NOTOPMOST)?;
    if self::foreground() == foreground {
        z_order(hwnd, foreground as HWND)?;
    }
    Ok(())
}

pub fn restore_topmost(hwnd: u64) -> Result<(), Fault> {
    z_order(hwnd, HWND_TOPMOST)
}
