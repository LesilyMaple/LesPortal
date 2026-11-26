use super::{geometry::Point, target};
use std::{
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    UI::{HiDpi::*, Shell::*, WindowsAndMessaging::*},
};

const REFRESH_INTERVAL: Duration = Duration::from_millis(200);
const MAX_AGE: Duration = Duration::from_millis(400);
const CHECK_LIMIT: Duration = Duration::from_millis(35);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ShellState {
    Available,
    Native,
    Unavailable,
}

struct Snapshot {
    started: Instant,
    foreground: Foreground,
    available: bool,
    tray: Option<(usize, Option<RECT>)>,
}

struct Probe {
    started: Instant,
    tray_point: Option<Point>,
    reply: mpsc::SyncSender<ShellState>,
}

pub(in crate::desktop) struct ShellCheck {
    started: Instant,
    receiver: mpsc::Receiver<ShellState>,
}

impl ShellCheck {
    pub(in crate::desktop) fn allowed(&self) -> bool {
        let budget = CHECK_LIMIT.saturating_sub(self.started.elapsed());
        matches!(
            self.receiver.recv_timeout(budget),
            Ok(ShellState::Available)
        )
    }
}

#[derive(Clone)]
pub(super) struct ShellMonitor {
    snapshot: Arc<Mutex<Option<Snapshot>>>,
    requests: mpsc::SyncSender<Probe>,
}

impl ShellMonitor {
    pub(super) fn start(tray_owner: usize) -> Result<Self, String> {
        let snapshot = Arc::new(Mutex::new(None));
        let output = snapshot.clone();
        let (requests, inbox) = mpsc::sync_channel(2);
        let (ready, startup) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("lesportal-wheel-shell".into())
            .spawn(move || {
                if let Err(error) = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok() {
                    let _ = ready.send(Err(error.to_string()));
                    return;
                }
                if unsafe {
                    SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
                }
                .is_null()
                {
                    let _ = ready.send(Err(lesportal_ui::zh!("wheel.runtime.awareness").into()));
                } else if ready.send(Ok(())).is_ok() {
                    monitor(tray_owner, &output, inbox);
                }
                unsafe { CoUninitialize() };
            })
            .map_err(|e| e.to_string())?;
        startup.recv().map_err(|e| e.to_string())??;
        Ok(Self { snapshot, requests })
    }

    pub(super) fn press(&self, tray_surface: Option<usize>, p: Point) -> ShellState {
        let foreground = foreground();
        let snapshot = self.snapshot.try_lock().ok();
        let Some(current) = snapshot
            .as_deref()
            .and_then(Option::as_ref)
            .filter(|s| s.started.elapsed() <= MAX_AGE && Some(s.foreground) == foreground)
        else {
            return if tray_surface.is_some() {
                ShellState::Native
            } else {
                ShellState::Unavailable
            };
        };
        if let Some(surface) = tray_surface {
            let rect = current
                .tray
                .filter(|(root, _)| *root == surface)
                .and_then(|(_, rect)| rect);
            if rect.is_none_or(|rect| contains(rect, p)) {
                return ShellState::Native;
            }
        }
        if current.available {
            ShellState::Available
        } else {
            ShellState::Unavailable
        }
    }

    /// The hook only enqueues. The consumer checks the reply on its own thread.
    pub(super) fn request(&self, tray_point: Option<Point>) -> ShellCheck {
        let started = Instant::now();
        let (reply, receiver) = mpsc::sync_channel(1);
        let _ = self.requests.try_send(Probe {
            started,
            tray_point,
            reply,
        });
        ShellCheck { started, receiver }
    }
}

fn monitor(owner: usize, snapshot: &Mutex<Option<Snapshot>>, inbox: mpsc::Receiver<Probe>) {
    let mut next = Instant::now();
    loop {
        // A queued authoritative probe takes precedence over the next speculative refresh.
        match inbox.recv_timeout(next.saturating_duration_since(Instant::now())) {
            Ok(probe) => {
                let mut state = ShellState::Unavailable;
                if probe.started.elapsed() < CHECK_LIMIT {
                    state = if probe
                        .tray_point
                        .is_some_and(|p| tray_rect(owner).is_none_or(|rect| contains(rect, p)))
                    {
                        ShellState::Native
                    } else if notifications_available() {
                        ShellState::Available
                    } else {
                        ShellState::Unavailable
                    };
                }
                if probe.started.elapsed() > CHECK_LIMIT {
                    state = ShellState::Unavailable;
                }
                let _ = probe.reply.try_send(state);
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let started = Instant::now();
                let sample = foreground().and_then(|before| {
                    let available = notifications_available();
                    let tray = cursor_tray_surface().map(|root| (root, tray_rect(owner)));
                    (Some(before) == foreground()).then_some(Snapshot {
                        started,
                        foreground: before,
                        available,
                        tray,
                    })
                });
                if let Ok(mut slot) = snapshot.lock() {
                    *slot = sample;
                }
                next = Instant::now() + REFRESH_INTERVAL;
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Foreground {
    window: usize,
    pid: u32,
    bounds: [i32; 4],
}

fn foreground() -> Option<Foreground> {
    let hwnd = unsafe { GetForegroundWindow() };
    let mut pid = 0;
    let mut rect = RECT::default();
    // Switching a window to full screen can change its bounds without changing its HWND.
    if unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid) == 0 || GetWindowRect(hwnd, &mut rect) == 0
    } {
        return None;
    }
    Some(Foreground {
        window: hwnd as usize,
        pid,
        bounds: [rect.left, rect.top, rect.right, rect.bottom],
    })
}

fn cursor_tray_surface() -> Option<usize> {
    unsafe {
        let mut p = POINT::default();
        if GetPhysicalCursorPos(&mut p) == 0 {
            return None;
        }
        let hwnd = GetAncestor(WindowFromPhysicalPoint(p), GA_ROOT);
        let mut pid = 0;
        if GetWindowThreadProcessId(hwnd, &mut pid) == 0 || !target::tray_surface(hwnd, pid) {
            return None;
        }
        Some(hwnd as usize)
    }
}

fn tray_rect(owner: usize) -> Option<RECT> {
    let icon = NOTIFYICONIDENTIFIER {
        cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: owner as HWND,
        uID: super::super::TRAY_ICON_ID,
        ..Default::default()
    };
    let mut rect = RECT::default();
    (unsafe { Shell_NotifyIconGetRect(&icon, &mut rect) } == 0
        && rect.left < rect.right
        && rect.top < rect.bottom)
        .then_some(rect)
}

fn contains(rect: RECT, p: Point) -> bool {
    (rect.left..rect.right).contains(&p.0) && (rect.top..rect.bottom).contains(&p.1)
}

fn notifications_available() -> bool {
    let mut state = 0;
    (unsafe { SHQueryUserNotificationState(&mut state) } >= 0)
        && !matches!(
            state,
            QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE | QUNS_BUSY | QUNS_NOT_PRESENT
        )
}
