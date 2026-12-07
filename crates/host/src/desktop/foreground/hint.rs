use super::{GrantError, LaunchNotice, Source, front, observe::Observer, thread_pid};
use std::{
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{GetLastError, POINT, SetLastError},
    Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, MonitorFromWindow,
    },
    System::Threading::GetCurrentThreadId,
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        WindowsAndMessaging::{
            GetCursorPos, IsWindowVisible, SW_HIDE, SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW,
            SetForegroundWindow, SetWindowPos, ShowWindow,
        },
    },
};

struct Hint {
    hwnd: usize,
    thread: u32,
    commands: async_channel::Sender<HintCommand>,
    owner: Option<(usize, Weak<Source>)>,
}
static HINT: Mutex<Option<Hint>> = Mutex::new(None);
static NEXT: AtomicUsize = AtomicUsize::new(1);

pub(crate) enum HintCommand {
    Show {
        token: usize,
        deadline: Instant,
        reply: mpsc::SyncSender<Result<(), GrantError>>,
    },
    Hide {
        token: usize,
        retire: bool,
    },
    Notice(LaunchNotice),
}
impl HintCommand {
    /// Called on the GPUI thread outside any App/window update borrow.
    pub(crate) fn handle(self) -> Option<LaunchNotice> {
        match self {
            Self::Show {
                token,
                deadline,
                reply,
            } => {
                let _ = reply.try_send(show_now(token, deadline));
            }
            Self::Hide { token, retire } => hide_now(token, retire),
            Self::Notice(notice) => return Some(notice),
        }
        None
    }
}
pub(crate) fn connect_hint(
    desktop: &crate::desktop::Desktop,
    commands: async_channel::Sender<HintCommand>,
) -> Option<Observer> {
    let thread = unsafe { GetCurrentThreadId() };
    *HINT.lock().unwrap() = Some(Hint {
        hwnd: 0,
        thread,
        commands,
        owner: None,
    });
    Observer::start(desktop.window)
}
pub(crate) fn install_hint(hwnd: usize) {
    if let Some(hint) = HINT.lock().unwrap().as_mut()
        && hwnd != 0
        && thread_pid(hwnd) == (hint.thread, std::process::id())
    {
        hint.hwnd = hwnd;
    }
}
pub(crate) fn retire_hint(hwnd: usize) {
    let mut hint = HINT.lock().unwrap();
    if let Some(hint) = hint.as_mut()
        && hint.hwnd == hwnd
    {
        hint.hwnd = 0;
        hint.owner = None;
    }
}
pub(crate) fn cancel_hint() {
    let owner = HINT
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|h| h.owner.as_ref()?.1.upgrade());
    if let Some(source) = owner {
        source.cancel();
    }
}
pub(super) fn candidate() -> (usize, Option<usize>) {
    if let Some(h) = HINT.lock().unwrap().as_ref().filter(|h| h.hwnd != 0) {
        (h.hwnd, Some(NEXT.fetch_add(1, Ordering::Relaxed)))
    } else {
        (0, None)
    }
}
pub(super) fn show(source: &Arc<Source>) -> Result<(), GrantError> {
    let token = source.hint_id.ok_or(("unavailable", None))?;
    let (own_thread, commands) = {
        let mut state = HINT.lock().unwrap();
        let hint = state
            .as_mut()
            .filter(|h| h.hwnd == source.surface.hwnd() && h.owner.is_none())
            .ok_or(("unavailable", None))?;
        hint.owner = Some((token, Arc::downgrade(source)));
        (
            hint.thread == unsafe { GetCurrentThreadId() },
            hint.commands.clone(),
        )
    };
    let budget = Duration::from_millis(500);
    let deadline = Instant::now() + budget;
    if own_thread {
        return show_now(token, deadline);
    }
    // Only the dispatcher waits. The low-level wheel callbacks never send a show command.
    let (reply, rx) = mpsc::sync_channel(1);
    commands
        .try_send(HintCommand::Show {
            token,
            deadline,
            reply,
        })
        .map_err(|_| ("unavailable", None))?;
    rx.recv_timeout(budget).map_err(|_| ("timeout", None))?
}
fn show_now(token: usize, deadline: Instant) -> Result<(), GrantError> {
    if Instant::now() >= deadline {
        return Err(("timeout", None));
    }
    let (hwnd, owner) = {
        let state = HINT.lock().unwrap();
        let hint = state.as_ref().ok_or(("unavailable", None))?;
        let source = hint
            .owner
            .as_ref()
            .filter(|(id, _)| *id == token)
            .and_then(|(_, s)| s.upgrade())
            .ok_or(("cancelled", None))?;
        (hint.hwnd, source)
    };
    if owner.done() || owner.cancelled() {
        return Err(("cancelled", None));
    }
    if owner
        .stage
        .lock()
        .unwrap()
        .granted
        .is_some_and(|g| g.is_err())
    {
        return Err(("unavailable", None));
    }
    reveal(hwnd, owner.previous.hwnd)?;
    if unsafe { IsWindowVisible(hwnd as _) } == 0 {
        return Err(("unavailable", None));
    }
    if Instant::now() >= deadline {
        return Err(("timeout", None));
    }
    if front() == hwnd {
        return Ok(());
    }
    if owner.cancelled() {
        return Err(("cancelled", None));
    }
    unsafe {
        SetLastError(0);
    }
    if unsafe { SetForegroundWindow(hwnd as _) } == 0 {
        let code = unsafe { GetLastError() };
        return Err(("denied", (code != 0).then_some(code)));
    }
    Ok(())
}
fn reveal(hwnd: usize, previous: usize) -> Result<(), GrantError> {
    // GPUI keeps the requested bounds pending for an initially hidden window.
    // Apply DIP bounds on the original screen and reveal synchronously on its GUI thread.
    let monitor = unsafe {
        if previous != 0 {
            MonitorFromWindow(previous as _, MONITOR_DEFAULTTONEAREST)
        } else {
            let mut cursor = POINT::default();
            GetCursorPos(&mut cursor);
            MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST)
        }
    };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        return Err(last_error("unavailable"));
    }
    let (mut dpi_x, mut dpi_y) = (96, 96);
    if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) } < 0 {
        (dpi_x, dpi_y) = (96, 96);
    }
    let work = info.rcWork;
    let width = (336 * dpi_x as i32 / 96).min(work.right - work.left);
    let height = (122 * dpi_y as i32 / 96).min(work.bottom - work.top);
    let x = work.left + (work.right - work.left - width) / 2;
    let y = work.top + (work.bottom - work.top - height) / 2;
    unsafe {
        SetLastError(0);
    }
    if unsafe {
        SetWindowPos(
            hwnd as _,
            std::ptr::null_mut(),
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
        )
    } == 0
    {
        return Err(last_error("unavailable"));
    }
    Ok(())
}
fn last_error(reason: &'static str) -> GrantError {
    let code = unsafe { GetLastError() };
    (reason, (code != 0).then_some(code))
}
fn hide_now(token: usize, retire: bool) {
    let hwnd = {
        let state = HINT.lock().unwrap();
        let Some(hint) = state
            .as_ref()
            .filter(|h| h.owner.as_ref().is_some_and(|(id, _)| *id == token))
        else {
            return;
        };
        hint.hwnd
    };
    unsafe {
        ShowWindow(hwnd as _, SW_HIDE);
    }
    if retire
        && let Some(hint) = HINT.lock().unwrap().as_mut()
        && hint.owner.as_ref().is_some_and(|(id, _)| *id == token)
    {
        hint.owner = None;
    }
}
pub(super) fn hide(token: usize, retire: bool) {
    if let Some(hint) = HINT.lock().unwrap().as_ref()
        && hint.owner.as_ref().is_some_and(|(id, _)| *id == token)
    {
        let _ = hint.commands.try_send(HintCommand::Hide { token, retire });
    }
}
pub(super) fn notice(notice: LaunchNotice) {
    if let Some(hint) = HINT.lock().unwrap().as_ref() {
        let _ = hint.commands.try_send(HintCommand::Notice(notice));
    }
}
