use super::{PanelRequest, foreground::Previous, hotkey};
use crate::library::Command;
use std::{
    io,
    ptr::null_mut,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{GetLastError, HWND, SetLastError},
    System::{SystemInformation::GetTickCount64, Threading::GetCurrentThreadId},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const WINDOW_WAIT: Duration = Duration::from_secs(2);
static LATEST: Mutex<u64> = Mutex::new(0);

#[derive(Clone, Copy, Debug)]
pub(crate) struct PanelActivationError {
    pub stage: &'static str,
    pub code: Option<u32>,
}

impl PanelActivationError {
    fn at(stage: &'static str) -> Self {
        Self { stage, code: None }
    }

    fn win32(stage: &'static str) -> Self {
        let code = unsafe { GetLastError() };
        Self {
            stage,
            code: (code != 0).then_some(code),
        }
    }
}

type ResultReceiver = async_channel::Receiver<Result<(), PanelActivationError>>;

struct ActivateWindow {
    hwnd: usize,
    reply: async_channel::Sender<Result<(), PanelActivationError>>,
}

#[derive(Clone)]
pub(crate) struct PanelActivation(Arc<Entrance>);

struct Entrance {
    id: u64,
    entry: &'static str,
    started: Instant,
    previous: Previous,
    guard: Previous,
    tray_owner: usize,
    worker: Option<mpsc::Sender<ActivateWindow>>,
    cancelled: AtomicBool,
}

impl PanelActivation {
    fn new(
        entry: &'static str,
        previous: Previous,
        tray_owner: usize,
        worker: Option<mpsc::Sender<ActivateWindow>>,
    ) -> Self {
        let mut latest = LATEST.lock().unwrap();
        *latest += 1;
        Self(Arc::new(Entrance {
            id: *latest,
            entry,
            started: Instant::now(),
            previous,
            // Tray menus may remain open indefinitely. Keep the original HWND
            // for the plugin, and guard *new* focus changes after menu selection.
            guard: if entry == "tray" {
                previous.from_now()
            } else {
                previous
            },
            tray_owner,
            worker,
            cancelled: AtomicBool::new(false),
        }))
    }

    pub(crate) fn host() -> Self {
        Self::new("host", Previous::current(), 0, None)
    }

    pub(super) fn tray(previous: Previous, owner: usize) -> Self {
        Self::new("tray", previous, owner, None)
    }

    pub(crate) fn id(&self) -> u64 {
        self.0.id
    }
    pub(crate) fn entry(&self) -> &'static str {
        self.0.entry
    }
    pub(crate) fn elapsed(&self) -> Duration {
        self.0.started.elapsed()
    }
    pub(crate) fn previous(&self) -> Previous {
        self.0.previous
    }

    pub(crate) fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Release);
    }

    pub(crate) fn check(&self, hwnd: usize) -> Result<(), PanelActivationError> {
        if self.0.cancelled.load(Ordering::Acquire) || *LATEST.lock().unwrap() != self.id() {
            return Err(PanelActivationError::at("superseded"));
        }
        if hwnd != 0 {
            let mut pid = 0;
            let thread = unsafe { GetWindowThreadProcessId(hwnd as HWND, &mut pid) };
            if thread == 0 || pid != std::process::id() {
                return Err(PanelActivationError::at("target"));
            }
        }
        self.0
            .guard
            .panel_path(self.0.tray_owner, hwnd)
            .map_err(PanelActivationError::at)
    }

    /// Run on the GUI thread. Showing without activation preserves the original
    /// input queue until the user entrance requests its one foreground transfer.
    pub(crate) fn reveal(&self, hwnd: usize) -> Result<(), PanelActivationError> {
        self.check(hwnd)?;
        let h = hwnd as HWND;
        unsafe {
            if IsIconic(h) != 0 || IsWindowVisible(h) == 0 {
                ShowWindow(h, SW_SHOWNOACTIVATE);
            }
            if IsIconic(h) != 0 || IsWindowVisible(h) == 0 {
                return Err(PanelActivationError::at("show"));
            }
        }
        Ok(())
    }

    pub(crate) fn activate(&self, hwnd: usize) -> ResultReceiver {
        let (reply, result) = async_channel::bounded(1);
        if let Some(worker) = &self.0.worker {
            if let Err(err) = worker.send(ActivateWindow { hwnd, reply }) {
                let _ = err
                    .0
                    .reply
                    .try_send(Err(PanelActivationError::at("waiting_for_window")));
            }
        } else {
            let _ = reply.try_send(self.set_foreground(hwnd));
        }
        result
    }

    fn set_foreground(&self, hwnd: usize) -> Result<(), PanelActivationError> {
        self.check(hwnd)?;
        if hwnd == 0 {
            return Err(PanelActivationError::at("target"));
        }
        if super::foreground::front() == hwnd {
            return Ok(());
        }
        unsafe {
            SetLastError(0);
        }
        if unsafe { SetForegroundWindow(hwnd as HWND) } == 0 {
            return Err(PanelActivationError::win32("set_foreground"));
        }
        Ok(())
    }

    pub(super) fn deliver(
        &self,
        open: &async_channel::Sender<PanelRequest>,
        commands: &mpsc::Sender<Command>,
        request: PanelRequest,
    ) -> bool {
        let latest = LATEST.lock().unwrap();
        if *latest != self.id() {
            return false;
        }
        let sent = open.force_send(request);
        drop(latest);
        match sent {
            Ok(replaced) => {
                if let Some(previous) = replaced {
                    previous.activation().cancel();
                }
                true
            }
            Err(_) => {
                self.cancel();
                let _ = commands.send(Command::PanelActivationFailed(
                    crate::platform_log::PanelFailure {
                        request_id: self.id(),
                        entry: self.entry(),
                        stage: "dispatch",
                        status: "disconnected",
                        reused: false,
                        elapsed: self.elapsed(),
                        system_code: None,
                    },
                ));
                false
            }
        }
    }
}

/// A registered hotkey is delivered to its registering thread. Keep that
/// handler alive while GPUI obtains context and prepares the actual HWND.
pub(super) struct PanelHotkey {
    thread: u32,
    stopping: Arc<AtomicBool>,
    stopped: mpsc::Receiver<()>,
}

impl PanelHotkey {
    pub(super) fn register(
        id: i32,
        modifiers: u32,
        vk: u32,
        open: async_channel::Sender<PanelRequest>,
        commands: mpsc::Sender<Command>,
    ) -> io::Result<Self> {
        let (ready, result) = mpsc::sync_channel(1);
        let (done, stopped) = mpsc::channel();
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = stopping.clone();
        thread::Builder::new()
            .name("lesportal-panel-hotkey".into())
            .spawn(move || {
                let mut message = MSG::default();
                unsafe {
                    PeekMessageW(&mut message, null_mut(), 0, 0, PM_NOREMOVE);
                }
                if unsafe { RegisterHotKey(null_mut(), id, modifiers | MOD_NOREPEAT, vk) } == 0 {
                    let _ = ready.send(Err(io::Error::last_os_error()));
                    return;
                }
                let since = unsafe { GetTickCount64() };
                if ready.send(Ok(unsafe { GetCurrentThreadId() })).is_ok() {
                    while !stop.load(Ordering::Acquire)
                        && unsafe { GetMessageW(&mut message, null_mut(), 0, 0) } > 0
                    {
                        if message.message == WM_HOTKEY
                            && message.wParam == id as usize
                            && super::registered_at(since, message.time)
                        {
                            let (target, chord, previous) = hotkey::take_panel(id, message.time);
                            let (send, window) = mpsc::channel();
                            let activation =
                                PanelActivation::new("hotkey", previous, 0, Some(send));
                            let mut request = PanelRequest::pinned(target, chord);
                            request.arm(activation.clone());
                            if activation.deliver(&open, &commands, request) {
                                let entrance = Arc::downgrade(&activation.0);
                                drop(activation);
                                wait_for_window(entrance, &window, &stop);
                            }
                        }
                    }
                }
                unsafe {
                    UnregisterHotKey(null_mut(), id);
                }
                let _ = done.send(());
            })?;
        let thread = result
            .recv()
            .map_err(|_| io::Error::other("panel hotkey thread stopped"))??;
        Ok(Self {
            thread,
            stopping,
            stopped,
        })
    }
}

fn wait_for_window(
    entrance: Weak<Entrance>,
    window: &mpsc::Receiver<ActivateWindow>,
    stop: &AtomicBool,
) {
    let mut pending = MSG::default();
    loop {
        let Some(activation) = entrance.upgrade().map(PanelActivation) else {
            return;
        };
        if stop.load(Ordering::Acquire)
            || unsafe {
                PeekMessageW(&mut pending, null_mut(), WM_HOTKEY, WM_HOTKEY, PM_NOREMOVE) != 0
            }
        {
            activation.cancel();
            return;
        }
        if activation.elapsed() >= WINDOW_WAIT || activation.0.cancelled.load(Ordering::Acquire) {
            return;
        }
        drop(activation);
        match window.recv_timeout(Duration::from_millis(10)) {
            Ok(request) => {
                let Some(activation) = entrance.upgrade().map(PanelActivation) else {
                    return;
                };
                let result = if stop.load(Ordering::Acquire)
                    || unsafe {
                        PeekMessageW(&mut pending, null_mut(), WM_HOTKEY, WM_HOTKEY, PM_NOREMOVE)
                            != 0
                    } {
                    activation.cancel();
                    Err(PanelActivationError::at("superseded"))
                } else {
                    activation.set_foreground(request.hwnd)
                };
                let _ = request.reply.try_send(result);
                return;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

impl Drop for PanelHotkey {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        unsafe {
            PostThreadMessageW(self.thread, WM_QUIT, 0, 0);
        }
        // A rebind may immediately register the same chord on the UI thread.
        // The worker checks stopping while waiting for a HWND and never waits
        // on the UI before releasing the registration on shutdown.
        let _ = self.stopped.recv_timeout(Duration::from_millis(100));
    }
}
