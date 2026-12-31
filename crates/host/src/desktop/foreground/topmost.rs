//! One LesPortal pin across command panels, wheel gestures and shortcuts.
mod ownership;
use super::{ForegroundTarget, sync_chord_history};
use crate::desktop::paste::shell_window;
use ownership::Pin;
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_ACCESS_DENIED, ERROR_INVALID_WINDOW_HANDLE, GetLastError, HWND, SetLastError,
    },
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow},
    UI::WindowsAndMessaging::*,
};

type Error = (&'static str, &'static str, Option<u32>);

// Hold across discovery, release and promotion, including both readbacks.
static TOGGLE: Mutex<()> = Mutex::new(());

fn last_error() -> Option<u32> {
    let code = unsafe { GetLastError() };
    (code != 0).then_some(code)
}

fn target_error((step, code): (&'static str, Option<u32>)) -> Error {
    // A destroyed window, a missing identity mark or a changed PID ends the
    // gesture. A denied native call is a failed operation and retains its code.
    let status = if code == Some(ERROR_INVALID_WINDOW_HANDLE)
        || (code != Some(ERROR_ACCESS_DENIED)
            && matches!(
                step,
                "PIN_EXTERNAL_WINDOW" | "TARGET_CHANGED" | "VERIFY_WINDOW_MARK"
            )) {
        "cancelled"
    } else {
        "failed"
    };
    (status, step, code)
}

fn is_topmost(hwnd: HWND) -> Result<bool, Error> {
    unsafe { SetLastError(0) };
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
    if style == 0
        && let Some(code) = last_error()
    {
        return Err(target_error(("READ_WINDOW_STYLE", Some(code))));
    }
    Ok(style as u32 & WS_EX_TOPMOST != 0)
}

fn monitor_point(hwnd: HWND) -> Result<[i32; 2], Error> {
    unsafe { SetLastError(0) };
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if monitor.is_null() {
        return Err(("failed", "LOCATE_MONITOR", last_error()));
    }
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe { SetLastError(0) };
    if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        return Err(("failed", "LOCATE_MONITOR", last_error()));
    }
    Ok([
        info.rcWork.left.midpoint(info.rcWork.right),
        info.rcWork.top.midpoint(info.rcWork.bottom),
    ])
}

fn set_topmost(pin: Pin<'_>, desired: bool) -> Result<(), Error> {
    let pin = if desired {
        pin.check()?;
        pin
    } else {
        // A late promotion has now been observed. A subsequent demotion can
        // also time out and must not leave a stale pending promotion behind.
        pin.confirm()?
    };
    unsafe { SetLastError(0) };
    let applied = unsafe {
        SetWindowPos(
            pin.hwnd,
            if desired {
                HWND_TOPMOST
            } else {
                HWND_NOTOPMOST
            },
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS,
        )
    };
    if applied == 0 {
        let error = target_error(("SET_WINDOW_POS", last_error()));
        if desired {
            pin.clear()?;
        }
        return Err(error);
    }

    // A submitted operation can outlive the deadline. Keep the mark until
    // Windows confirms the result so a late pin cannot race the next one.
    let until = Instant::now() + Duration::from_millis(500);
    loop {
        pin.check()?;
        if is_topmost(pin.hwnd)? == desired {
            return if desired {
                pin.confirm().map(|_| ())
            } else {
                pin.clear()
            };
        }
        if Instant::now() >= until {
            return Err(("failed", "VERIFY_TOPMOST", None));
        }
        std::thread::sleep(Duration::from_millis(4));
    }
}

fn release_previous(pin: Pin<'_>) -> Result<(), Error> {
    pin.check()?;
    if is_topmost(pin.hwnd)? {
        set_topmost(pin, false)
    } else if pin.pending() {
        Err(("failed", "PIN_PENDING", None))
    } else {
        // The application already returned its window to the ordinary band.
        pin.clear()
    }
}

impl ForegroundTarget {
    pub(crate) fn toggle_topmost(
        &self,
        running: impl Fn() -> bool,
    ) -> Result<(bool, [i32; 2]), Error> {
        let target = self.target().map_err(target_error)?;
        let ready = || {
            if !running() {
                return Err(("cancelled", "EXECUTION_STOPPED", None));
            }
            self.guard().map_err(|step| ("cancelled", step, None))
        };
        let until = Instant::now() + Duration::from_millis(500);
        while !ready()? {
            if Instant::now() >= until {
                return Err(("cancelled", "WAIT_FOR_FOREGROUND", None));
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        let _serial = TOGGLE.lock().unwrap();
        if !running() {
            return Err(("cancelled", "EXECUTION_STOPPED", None));
        }
        // A window can be hidden, minimized or reparented without losing
        // its identity while we wait for the history barrier or the old pin.
        let checked_window = || {
            let hwnd = target.checked_window().map_err(target_error)?;
            if unsafe {
                GetAncestor(hwnd, GA_ROOT) != hwnd
                    || IsWindowVisible(hwnd) == 0
                    || IsIconic(hwnd) != 0
            } {
                return Err(("cancelled", "UNSUPPORTED_WINDOW", None));
            }
            Ok(hwnd)
        };
        let hwnd = checked_window()?;
        if shell_window(hwnd) {
            return Err(("cancelled", "UNSUPPORTED_WINDOW", None));
        }
        let point = monitor_point(hwnd)?;
        let key = ownership::property_name()?;
        let previous = Pin::find(key, hwnd)?;
        let check_target = || {
            checked_window()?;
            if !ready()? {
                return Err(("cancelled", "TARGET_CHANGED", None));
            }
            Ok(())
        };
        let validate = || {
            sync_chord_history(std::time::Duration::MAX)
                .map_err(|(step, code)| ("failed", step, code))?;
            check_target()
        };
        validate()?;
        if is_topmost(hwnd)? {
            // Never adopt or demote an application's own always-on-top window.
            let pin =
                previous
                    .filter(|pin| pin.hwnd == hwnd)
                    .ok_or(("failed", "OTHER_OWNER", None))?;
            set_topmost(pin, false)?;
            return Ok((false, point));
        }

        if let Some(pin) = previous {
            release_previous(pin).map_err(|error| match error {
                ("failed", "SET_WINDOW_POS", code) => ("failed", "RELEASE_PREVIOUS", code),
                ("failed", "VERIFY_TOPMOST", code) => ("failed", "VERIFY_PREVIOUS", code),
                _ => error,
            })?;
            // Releasing an unresponsive window can take time. The original
            // gesture must still be valid before we change the new window.
            validate()?;
            if is_topmost(hwnd)? {
                return Err(("failed", "OTHER_OWNER", None));
            }
        }
        let pin = Pin::claim(key, hwnd)?;
        // Marking and changing the window are separate calls. If the gesture
        // expired or the app promoted itself, undo only our pending mark.
        let can_promote = || {
            check_target()?;
            if is_topmost(hwnd)? {
                return Err(("failed", "OTHER_OWNER", None));
            }
            Ok(())
        };
        if let Err(error) = can_promote() {
            pin.clear()?;
            return Err(error);
        }
        set_topmost(pin, true)?;
        Ok((true, point))
    }
}
