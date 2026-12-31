//! Separate process. No platform data, plugin loader, action dispatcher or
//! logging paths. Only locally observed, admitted right clicks can be replayed.
use super::*;
use std::os::windows::io::AsRawHandle;
use windows_sys::Win32::System::Threading::{INFINITE, WaitForMultipleObjects};

type Queue = mpsc::SyncSender<Report>;

struct Press {
    target: Arc<target::Target>,
    origin: replay::Endpoint,
    threshold: Point,
    phase: Phase,
}

struct Input {
    queue: Queue,
    clicks: mpsc::Sender<replay::Click>,
    press: Option<Press>,
    skip_injected: bool,
    cancel: CancelInput,
}

thread_local! {
    static INPUT_STATE: RefCell<Option<Input>> = const { RefCell::new(None) };
}

fn forward(input: impl FnOnce(&mut Input) -> bool) -> bool {
    INPUT_STATE.with(|slot| {
        slot.try_borrow_mut()
            .ok()
            .is_some_and(|mut state| state.as_mut().is_some_and(input))
    })
}

impl Input {
    fn notify(&self, event: Event) {
        if self
            .queue
            .try_send(Report {
                event,
                answer: None,
            })
            .is_err()
        {
            // No blocking IPC on a hook. Terminate rather than lose an UP and
            // leave a frozen wheel in the other process.
            unsafe { PostQuitMessage(1) };
        }
    }

    fn begin(&mut self, p: Point, time: u32, injected: bool) -> bool {
        if self.press.is_some() {
            return true;
        }
        let Ok(target) = target::Target::assisted_at(p) else {
            return false;
        };
        let origin = replay::Endpoint::capture(p);
        let kind = if injected { INJECTED_PRESS } else { PRESS };
        let mut event = Event::new(kind, p, time);
        event.data = Event::surface(&target);
        let (tx, rx) = mpsc::sync_channel(1);
        if self
            .queue
            .try_send(Report {
                event,
                answer: Some(tx),
            })
            .is_err()
        {
            return false;
        }
        // Neither a busy Host nor a delayed permission reply may eat a click.
        // Coordinates, receivers and key states never come from the Host.
        let Ok(admission) = rx.recv_timeout(PRESS_LIMIT) else {
            self.notify(Event::new(CANCEL, p, time));
            return false;
        };
        let Some(admission) = admission else {
            return false;
        };
        if (injected && admission.skip_injected) || !target.valid() || !target.still_at(p) {
            self.notify(Event::new(CANCEL, p, time));
            return false;
        }
        self.skip_injected = admission.skip_injected;
        self.press = Some(Press {
            target: Arc::new(target),
            origin,
            threshold: admission.threshold,
            phase: Phase::Pending,
        });
        true
    }

    fn cancel_key(&mut self, key: CancelKey, down: bool) -> bool {
        let phase = self.press.as_mut().map(|press| &mut press.phase);
        let (swallow, hide) = self.cancel.route(phase, key, down);
        if hide {
            self.notify(Event::new(CANCEL, Point(0, 0), 0));
        }
        swallow
    }

    fn mouse(&mut self, msg: u32, p: Point, time: u32, data: u32, injected: bool) -> bool {
        if injected && self.skip_injected && (self.press.is_some() || msg != WM_RBUTTONDOWN) {
            return false;
        }
        if msg == WM_RBUTTONDOWN {
            return self.begin(p, time, injected);
        }
        if matches!(msg, WM_LBUTTONDOWN | WM_LBUTTONUP) {
            return self.cancel_key(CancelKey::Left, msg == WM_LBUTTONDOWN);
        }
        let Some(press) = &mut self.press else {
            return false;
        };
        if press.phase != Phase::Cancelled
            && unsafe { GetForegroundWindow() } != press.target.hwnd()
        {
            press.phase = Phase::Cancelled;
            self.notify(Event::new(CANCEL, p, time));
        }
        match msg {
            WM_MOUSEMOVE => {
                let press = self.press.as_mut().unwrap();
                press.phase.motion(p, press.origin.point, press.threshold);
                if press.phase == Phase::Opening {
                    self.notify(Event::new(MOVE, p, time));
                }
                false
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                if self.press.as_ref().unwrap().phase != Phase::Opening {
                    return false;
                }
                if msg == WM_MOUSEWHEEL {
                    let mut event = Event::new(SCROLL, p, time);
                    event.data[0] = (data >> 16) as i16 as i32 as u32;
                    self.notify(event);
                }
                true
            }
            WM_RBUTTONUP => {
                let mut press = self.press.take().unwrap();
                press.phase.motion(p, press.origin.point, press.threshold);
                if press.phase == Phase::Pending {
                    self.notify(Event::new(CANCEL, p, time));
                    if press.target.valid() && press.target.still_at(p) {
                        let up = replay::Endpoint::capture(p);
                        replay::Click::new(press.target, press.origin, up, 0, 0)
                            .queue(&self.clicks);
                    }
                } else if press.phase == Phase::Opening {
                    self.notify(Event::new(RELEASE, p, time));
                }
                true
            }
            _ => false,
        }
    }
}

unsafe extern "system" fn mouse_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && l != 0 {
        let info = unsafe { &*(l as *const MSLLHOOKSTRUCT) };
        let p = Point(info.pt.x, info.pt.y);
        let msg = w as u32;
        let right = matches!(msg, WM_RBUTTONDOWN | WM_RBUTTONUP);
        let down = msg == WM_RBUTTONDOWN;
        let injected = info.flags & LLMHF_INJECTED != 0;
        if injected
            && (right || msg == WM_MOUSEMOVE)
            && replay::tagged(info.dwExtraInfo, info.time).is_some()
        {
            let allow = if right {
                replay::allow_tagged(info.dwExtraInfo, down, info.time)
            } else {
                replay::allow_tagged_move(info.dwExtraInfo, info.time)
            };
            if !allow {
                return 1;
            }
        } else {
            replay::note_mouse_activity(msg, p);
            if !injected || replay::external_input(info) {
                if right {
                    replay::note_trigger_right(down);
                }
                if forward(|input| input.mouse(msg, p, info.time, info.mouseData, injected)) {
                    return 1;
                }
            }
            if right {
                replay::note_forwarded_right(down);
            }
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, w, l) }
}

unsafe extern "system" fn cancel_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && l != 0 {
        replay::note_input_activity();
        let info = unsafe { &*(l as *const KBDLLHOOKSTRUCT) };
        if info.vkCode == u32::from(VK_ESCAPE)
            && info.flags & LLKHF_INJECTED == 0
            && forward(|i| {
                i.cancel_key(
                    CancelKey::Escape,
                    matches!(w as u32, WM_KEYDOWN | WM_SYSKEYDOWN),
                )
            })
        {
            return 1;
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, w, l) }
}

fn relay(
    mut client: transport::Client,
    events: mpsc::Receiver<Report>,
    ready: mpsc::SyncSender<()>,
) -> io::Result<()> {
    client.send(Event::new(READY, Point(0, 0), 0).encode())?;
    if client.reply()? != ACCEPT {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    ready
        .send(())
        .map_err(|_| io::ErrorKind::ConnectionAborted)?;
    loop {
        match events.recv_timeout(Duration::from_millis(50)) {
            Ok(report) => {
                client.send(report.event.encode())?;
                if let Some(reply) = report.answer {
                    let _ = reply.try_send(Admission::decode(client.reply()?)?);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => client.check()?,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}

fn pump_messages(handles: &[HANDLE; 2]) -> io::Result<()> {
    // Recheck both handles between messages even under continuous mouse traffic.
    unsafe {
        let mut msg = MSG::default();
        loop {
            let wake = MsgWaitForMultipleObjectsEx(
                2,
                handles.as_ptr(),
                INFINITE,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            );
            if wake == WAIT_FAILED {
                break Err(io::Error::last_os_error());
            }
            if wake != WAIT_OBJECT_0 + 2 {
                break Ok(());
            }
            if PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) == 0 {
                continue;
            }
            if msg.message == WM_QUIT {
                break Ok(());
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

pub(super) fn run(host: u32, id: &str) -> io::Result<()> {
    let (parent, client) = transport::Client::connect(host, id)?;
    let (queue, rx) = mpsc::sync_channel::<Report>(256);
    // Keep synchronous pipe I/O off the hook thread, including the initial handshake.
    let (ready, accepted) = mpsc::sync_channel(1);
    let deadline = Instant::now() + Duration::from_secs(5);
    let reports = std::thread::Builder::new()
        .name("lesportal-wheel-reports".into())
        .spawn(move || relay(client, rx, ready))?;
    accepted
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|error| match error {
            mpsc::RecvTimeoutError::Timeout => io::ErrorKind::TimedOut,
            mpsc::RecvTimeoutError::Disconnected => io::ErrorKind::BrokenPipe,
        })?;
    let handles = [parent.as_raw_handle(), reports.as_raw_handle()];
    let stop = Arc::new(AtomicBool::new(false));
    let errors = queue.clone();
    let (clicks, workers) = replay::start(
        move |failure| {
            if !failure.stale {
                let mut event = Event::new(REPLAY_ERROR, Point(0, 0), 0);
                event.data[0] = failure.win32.unwrap_or_default();
                let _ = errors.try_send(Report {
                    event,
                    answer: None,
                });
            }
        },
        stop.clone(),
    )
    .map_err(io::Error::other)?;
    unsafe {
        if SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_null() {
            return Err(io::Error::last_os_error());
        }
        PeekMessageW(&mut MSG::default(), null_mut(), 0, 0, PM_NOREMOVE);
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if WaitForMultipleObjects(2, handles.as_ptr(), 0, 0) != WAIT_TIMEOUT {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        INPUT_STATE.set(Some(Input {
            queue,
            clicks,
            press: None,
            skip_injected: true,
            cancel: CancelInput::default(),
        }));
        let module = GetModuleHandleW(null());
        let keyboard = SetWindowsHookExW(WH_KEYBOARD_LL, Some(cancel_hook), module, 0);
        let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), module, 0);
        let result = if keyboard.is_null() || mouse.is_null() {
            Err(io::Error::last_os_error())
        } else {
            pump_messages(&handles)
        };
        stop.store(true, Ordering::Release);
        INPUT_STATE.take();
        pump_sent_until(|| workers.iter().all(|worker| worker.is_finished()));
        if !mouse.is_null() {
            UnhookWindowsHookEx(mouse);
        }
        if !keyboard.is_null() {
            UnhookWindowsHookEx(keyboard);
        }
        result
    }
}
