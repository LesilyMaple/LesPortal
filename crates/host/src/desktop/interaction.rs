//! A desktop lease lives in exactly one accepted invocation. Dropping its IPC
//! worker or its in-flight record releases the mouse even after a crash.
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::{
    Arc, Weak,
    atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
    mpsc::{self, Receiver, TryRecvError},
};
use std::time::{Duration, Instant};
use windows_sys::Win32::{
    Foundation::HWND,
    Graphics::Dwm::DwmFlush,
    UI::WindowsAndMessaging::{IsIconic, IsWindowVisible, PostThreadMessageW, SW_HIDE, ShowWindow},
};

static DESKTOP: AtomicBool = AtomicBool::new(false);
static WHEEL: AtomicU32 = AtomicU32::new(0);
static FLUSH_PENDING: AtomicBool = AtomicBool::new(false);
static NEXT: AtomicUsize = AtomicUsize::new(1);
static OWNER: AtomicUsize = AtomicUsize::new(0);
static RETIRED_WHEEL: AtomicUsize = AtomicUsize::new(0);

pub(super) fn set_desktop(installed: bool) {
    DESKTOP.store(installed, Ordering::Release);
}

pub(super) fn set_wheel(thread: u32) {
    WHEEL.store(thread, Ordering::Release);
}

/// Suppress new wheel gestures and passive Host hints from the moment an
/// invocation acquires the desktop until its lease is released, even on crash.
pub(crate) fn busy() -> bool {
    OWNER.load(Ordering::Acquire) != 0
}

pub(super) fn owns(token: usize) -> bool {
    token != 0 && OWNER.load(Ordering::Acquire) == token
}

pub(super) fn wheel_retired(token: usize) {
    RETIRED_WHEEL.store(token, Ordering::Release);
}

/// The originating UI owns the strong reference until its transient surface
/// has disappeared. Background and hotkey invocations have no such surface.
pub(crate) struct Origin(usize);

impl Origin {
    pub(crate) fn from_handle(hwnd: usize) -> Arc<Self> {
        Arc::new(Self(hwnd))
    }

    pub(crate) fn hwnd(&self) -> usize {
        self.0
    }

    pub(crate) fn new(window: &gpui_kit::Window) -> Arc<Self> {
        let hwnd = HasWindowHandle::window_handle(window)
            .ok()
            .and_then(|w| match w.as_raw() {
                RawWindowHandle::Win32(native) => Some(native.hwnd.get() as usize),
                _ => None,
            });
        Arc::new(Self(hwnd.unwrap_or(0)))
    }

    pub(crate) fn hide_transient(&self) {
        if self.0 != 0 {
            unsafe { ShowWindow(self.0 as HWND, SW_HIDE) };
        }
    }

    pub(crate) fn visible(&self) -> bool {
        self.0 == 0
            || unsafe { IsWindowVisible(self.0 as HWND) != 0 && IsIconic(self.0 as HWND) == 0 }
    }
}

pub(crate) struct Lease {
    token: usize,
    deadline: Instant,
    origin: Weak<Origin>,
    retiring_hint: Option<Receiver<()>>,
    flush: Option<Receiver<bool>>,
    ready: bool,
}

impl Lease {
    pub(crate) fn begin(origin: Weak<Origin>) -> Result<Self, &'static str> {
        if !DESKTOP.load(Ordering::Acquire) {
            return Err("INTERACTION_UNAVAILABLE");
        }
        let token = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |next| {
                Some(next.wrapping_add(1).max(1))
            })
            .expect("desktop token always advances");
        OWNER
            .compare_exchange(0, token, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| "INTERACTION_BUSY")?;
        let mut lease = Self {
            token,
            deadline: Instant::now() + Duration::from_secs(5),
            origin,
            retiring_hint: None,
            flush: None,
            ready: false,
        };
        let thread = WHEEL.load(Ordering::Acquire);
        if thread != 0 && unsafe { PostThreadMessageW(thread, super::wheel::RETIRE, token, 0) } == 0
        {
            return Err("INTERACTION_UNAVAILABLE");
        }
        // The UI observes OWNER before displaying any further hint. A private
        // receipt prevents a late dismissal from satisfying a subsequent lease.
        lease.retiring_hint = Some(crate::library_ui::retire_hint());
        Ok(lease)
    }

    /// Emit a single decision. Waiting for the compositor never blocks IPC,
    /// cancellation, shutdown, the mouse hook, or the GPUI thread.
    pub(crate) fn poll(&mut self, execution: &str) -> Option<Result<(), &'static str>> {
        if self.ready {
            return None;
        }
        if !DESKTOP.load(Ordering::Acquire) {
            return Some(Err("INTERACTION_NOT_READY"));
        }
        if let Some(retiring) = &self.retiring_hint {
            match retiring.try_recv() {
                Ok(()) => self.retiring_hint = None,
                Err(TryRecvError::Empty) if Instant::now() < self.deadline => return None,
                Err(reason) => {
                    let step = match reason {
                        TryRecvError::Empty => "capture_hint_retire_timeout",
                        TryRecvError::Disconnected => "capture_hint_retire_disconnected",
                    };
                    crate::platform_log::record(step, Some(execution), None);
                    return Some(Err("INTERACTION_NOT_READY"));
                }
            }
        }
        if Instant::now() >= self.deadline {
            return Some(Err("INTERACTION_NOT_READY"));
        }
        if self.origin.upgrade().is_some_and(|origin| origin.visible())
            || (WHEEL.load(Ordering::Acquire) != 0
                && RETIRED_WHEEL.load(Ordering::Acquire) != self.token)
        {
            return None;
        }
        if self.flush.is_none() {
            // A stalled compositor can occupy at most one worker process-wide.
            if FLUSH_PENDING.swap(true, Ordering::AcqRel) {
                return None;
            }
            let (tx, rx) = mpsc::channel();
            if std::thread::Builder::new()
                .name("desktop-composition".into())
                .spawn(move || {
                    let applied = unsafe { DwmFlush() } >= 0;
                    FLUSH_PENDING.store(false, Ordering::Release);
                    let _ = tx.send(applied);
                })
                .is_err()
            {
                FLUSH_PENDING.store(false, Ordering::Release);
                return Some(Err("INTERACTION_NOT_READY"));
            }
            self.flush = Some(rx);
        }
        match self.flush.as_ref()?.try_recv() {
            Ok(true) => {
                self.ready = true;
                Some(Ok(()))
            }
            Ok(false) | Err(TryRecvError::Disconnected) => Some(Err("INTERACTION_NOT_READY")),
            Err(TryRecvError::Empty) => None,
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if OWNER
            .compare_exchange(self.token, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            crate::library_ui::resume_hints();
        }
    }
}
