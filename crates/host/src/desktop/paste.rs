//! Pin an external foreground window across plugin dispatch and transient UI.
pub(super) mod chord;
use std::{
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{GetLastError, HWND, SetLastError},
    System::DataExchange::{GetClipboardOwner, GetClipboardSequenceNumber},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

#[derive(Clone, Debug)]
pub(crate) struct Target(Arc<WindowMark>);

#[derive(Debug)]
struct WindowMark {
    window: usize,
    pid: u32,
    property: Vec<u16>,
}

// A recycled HWND (even within the same process) does not inherit its properties.
// A unique name lets independent command panels release their own marks.
impl Drop for WindowMark {
    fn drop(&mut self) {
        if self.current() {
            unsafe { RemovePropW(self.window as HWND, self.property.as_ptr()) };
        }
    }
}

impl WindowMark {
    fn current(&self) -> bool {
        self.verify().is_ok()
    }

    fn verify(&self) -> Result<(), (&'static str, Option<u32>)> {
        let window = self.window as HWND;
        let mut pid = 0;
        unsafe {
            SetLastError(0);
            if GetWindowThreadProcessId(window, &mut pid) == 0 {
                return Err(("VERIFY_WINDOW_OWNER", last_code()));
            }
            if self.pid != pid {
                return Err(("TARGET_CHANGED", None));
            }
            SetLastError(0);
            if GetPropW(window, self.property.as_ptr()).is_null() {
                return Err(("VERIFY_WINDOW_MARK", last_code()));
            }
        }
        Ok(())
    }
}

/// Shell backgrounds and taskbars do not represent application windows.
pub(super) fn shell_window(hwnd: HWND) -> bool {
    if unsafe { GetShellWindow() == hwnd || GetDesktopWindow() == hwnd } {
        return true;
    }
    let mut class = [0; 64];
    let len = unsafe { GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32) };
    matches!(
        String::from_utf16_lossy(&class[..len.max(0) as usize]).as_str(),
        "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Progman" | "WorkerW"
    )
}

impl Target {
    pub(super) fn checked_window(&self) -> Result<HWND, (&'static str, Option<u32>)> {
        self.0.verify()?;
        Ok(self.0.window as HWND)
    }

    pub(crate) fn pin(window: usize, pid: u32) -> Option<Self> {
        let hwnd = window as HWND;
        if hwnd.is_null() || shell_window(hwnd) {
            return None;
        }
        Self::pin_foreground(window, pid).ok()
    }

    pub(crate) fn pin_foreground(
        window: usize,
        pid: u32,
    ) -> Result<Self, (&'static str, Option<u32>)> {
        let hwnd = window as HWND;
        if hwnd.is_null() || pid == 0 || pid == std::process::id() {
            return Err(("PIN_EXTERNAL_WINDOW", None));
        }
        if unsafe { GetForegroundWindow() } != hwnd {
            return Err(("TARGET_CHANGED", None));
        }
        let mut observed = 0;
        unsafe { SetLastError(0) };
        if unsafe { GetWindowThreadProcessId(hwnd, &mut observed) } == 0 {
            return Err(("PIN_WINDOW_OWNER", last_code()));
        }
        if observed != pid {
            return Err(("TARGET_CHANGED", None));
        }
        let property: Vec<_> = format!("LesPortal.Target.{}", uuid::Uuid::new_v4())
            .encode_utf16()
            .chain(Some(0))
            .collect();
        unsafe { SetLastError(0) };
        if unsafe { SetPropW(hwnd, property.as_ptr(), 1usize as _) } == 0 {
            return Err(("PIN_WINDOW_MARK", last_code()));
        }
        let mark = Arc::new(WindowMark {
            window,
            pid,
            property,
        });
        mark.verify()?;
        if unsafe { GetForegroundWindow() } != hwnd {
            return Err(("TARGET_CHANGED", None));
        }
        Ok(Self(mark))
    }

    pub(crate) fn paste(
        &self,
        panel_window: u64,
        plugin_pid: u32,
        sequence: u32,
        running: impl Fn() -> bool,
    ) -> (&'static str, Option<u32>) {
        let Some(_output) = super::context::copy::reserve_output() else {
            return ("targetUnavailable", None);
        };
        let target = self.0.window as HWND;
        let panel = panel_window as HWND;
        let mut owner = 0;
        if !clipboard_current(sequence, plugin_pid) {
            return ("clipboardChanged", None);
        }
        if !self.0.current()
            || self.0.pid == plugin_pid
            || panel.is_null()
            || unsafe {
                GetWindowThreadProcessId(panel, &mut owner) == 0
                    || GetForegroundWindow() != panel
                    || IsWindowVisible(target) == 0
            }
            || owner != plugin_pid
        {
            return ("targetUnavailable", None);
        }
        unsafe {
            SetLastError(0);
        }
        if unsafe { SetForegroundWindow(target) } == 0 {
            return ("targetUnavailable", last_code());
        }
        let until = Instant::now() + Duration::from_millis(160);
        loop {
            let front = unsafe { GetForegroundWindow() };
            if !self.0.current() || (!front.is_null() && front != target && front != panel) {
                return ("targetUnavailable", None);
            }
            if !clipboard_current(sequence, plugin_pid) {
                return ("clipboardChanged", None);
            }
            if front == target
                && [VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN, VK_V]
                    .iter()
                    .all(|key| unsafe { GetAsyncKeyState(i32::from(*key)) } >= 0)
            {
                break;
            }
            if Instant::now() >= until {
                return ("targetUnavailable", None);
            }
            thread::sleep(Duration::from_millis(4));
        }
        let key = |key, flags| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: key,
                    dwFlags: flags,
                    ..Default::default()
                },
            },
        };
        // Ctrl+Enter may leave a physical Ctrl down. Preserve its ownership.
        let keys = [
            key(VK_CONTROL, 0),
            key(VK_V, 0),
            key(VK_V, KEYEVENTF_KEYUP),
            key(VK_CONTROL, KEYEVENTF_KEYUP),
        ];
        let keys = if unsafe { GetAsyncKeyState(i32::from(VK_CONTROL)) } < 0 {
            &keys[1..3]
        } else {
            &keys[..]
        };
        if !clipboard_current(sequence, plugin_pid) {
            return ("clipboardChanged", None);
        }
        if !running() || !self.0.current() || unsafe { GetForegroundWindow() } != target {
            return ("targetUnavailable", None);
        }
        unsafe {
            SetLastError(0);
        }
        let count =
            unsafe { SendInput(keys.len() as u32, keys.as_ptr(), size_of::<INPUT>() as i32) };
        if count == keys.len() as u32 {
            ("sent", None)
        } else {
            let error = last_code();
            // Release only our synthesized, still-down keys after a partial dispatch.
            if count > 0 {
                let cleanup = &keys[(keys.len() - count as usize).max(count as usize)..];
                unsafe {
                    SendInput(
                        cleanup.len() as u32,
                        cleanup.as_ptr(),
                        size_of::<INPUT>() as i32,
                    )
                };
            }
            ("inputRejected", error)
        }
    }
}

pub(crate) fn clipboard_current(sequence: u32, plugin_pid: u32) -> bool {
    let mut owner = 0;
    unsafe {
        sequence != 0
            && GetWindowThreadProcessId(GetClipboardOwner(), &mut owner) != 0
            && owner == plugin_pid
            && GetClipboardSequenceNumber() == sequence
    }
}

fn last_code() -> Option<u32> {
    let code = unsafe { GetLastError() };
    (code != 0).then_some(code)
}
