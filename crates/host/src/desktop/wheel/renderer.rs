//! The hook owns gesture decisions. The renderer owns both windows and all drawing resources.
use super::{
    Relay, bridge,
    geometry::{Hover, Point},
    overlay::{Canvas, Frame},
    shell::ShellMonitor,
    target::Target,
};
use crate::desktop::interaction;
use std::{
    sync::{
        Arc, OnceLock, Weak,
        atomic::{AtomicBool, AtomicU16, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::Instant,
};
use windows_sys::Win32::{
    System::Threading::{AttachThreadInput, GetCurrentThreadId},
    UI::{HiDpi::*, WindowsAndMessaging::*},
};

pub(super) enum Request {
    Open(Box<Opening>),
    Switch(Box<Frame>),
    Select(usize),
    Hide(usize),
    Hold(usize, Instant),
    AfterSelection(Weak<Relay>, mpsc::SyncSender<()>),
    Claim(Weak<Relay>, Instant),
    Retire(usize),
    Warm(Arc<super::Inputs>),
}

pub(super) enum Reply {
    Shown(usize, bool),
    Rejected(usize),
    Failed(usize, String),
}

pub(super) struct Opening {
    pub frame: Frame,
    pub target: Arc<Target>,
    pub tray_point: Option<Point>,
    pub pointer: Arc<Pointer>,
}

const CENTER: u8 = 24;

// Publish the slot and arc length together so coalescing never mixes two rings.
fn packed(hover: Hover) -> u16 {
    u16::from_le_bytes([hover.slot.unwrap_or(CENTER), hover.progress])
}

// The renderer matches the OS message against one admitted UP. Keep only
// a weak ticket here: the reservation already owns its pointer.
struct NativeRelease {
    start: crate::desktop::foreground::Previous,
    slot: u8,
    point: Point,
    time: u32,
    selected_at: Instant,
    relay: Weak<Relay>,
    receipt: mpsc::SyncSender<()>,
}

pub(super) struct Pointer {
    native_slots: AtomicU16,
    canvas: OnceLock<usize>,
    release: OnceLock<NativeRelease>,
    cancelled: AtomicBool,
    selection: AtomicU16,
    queued: AtomicBool,
}

impl Default for Pointer {
    fn default() -> Self {
        Self {
            native_slots: AtomicU16::new(0),
            canvas: OnceLock::new(),
            release: OnceLock::new(),
            cancelled: AtomicBool::new(false),
            selection: AtomicU16::new(packed(Hover::default())),
            queued: AtomicBool::new(false),
        }
    }
}

impl Pointer {
    pub fn set_native_slots(&self, mask: u16) {
        self.native_slots.store(mask, Ordering::Release);
    }

    fn eligible(&self, slot: u8) -> bool {
        slot < 16 && (self.native_slots.load(Ordering::Acquire) & (1 << slot)) != 0
    }

    pub fn arm_release(
        &self,
        relay: &Arc<Relay>,
        start: crate::desktop::foreground::Previous,
        slot: u8,
        point: Point,
        time: u32,
        selected_at: Instant,
    ) -> Result<mpsc::Receiver<()>, &'static str> {
        if !self.current() {
            return Err("gesture_inactive");
        }
        if !self.eligible(slot) {
            return Err("slot_not_armed");
        }
        Target::check_canvas_hit(point, *self.canvas.get().ok_or("canvas_pending")?)?;
        let (receipt, rx) = mpsc::sync_channel(1);
        self.release
            .set(NativeRelease {
                start,
                slot,
                point,
                time,
                selected_at,
                relay: Arc::downgrade(relay),
                receipt,
            })
            .map_err(|_| "already_armed")?;
        Ok(rx)
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn current(&self) -> bool {
        !self.cancelled.load(Ordering::Acquire) && !interaction::busy()
    }

    pub fn set(&self, hover: Hover) {
        self.selection.store(packed(hover), Ordering::Release);
    }

    // One notification per pending repaint. No pointer history is replayed after a slow frame.
    pub fn changed(&self, hover: Hover) -> bool {
        let value = packed(hover);
        self.selection.swap(value, Ordering::AcqRel) != value
            && !self.queued.swap(true, Ordering::AcqRel)
    }

    pub fn latest(&self) -> Hover {
        let [slot, progress] = self.selection.load(Ordering::Acquire).to_le_bytes();
        Hover {
            slot: (slot < CENTER).then_some(slot),
            progress,
        }
    }

    fn consume(&self) {
        self.queued.swap(false, Ordering::AcqRel);
    }
}

pub(super) fn start(
    replies: bridge::Sender<Reply>,
    shell: ShellMonitor,
    stopping: Arc<AtomicBool>,
) -> Result<(bridge::Sender<Request>, JoinHandle<()>), String> {
    let (ready, started) = mpsc::sync_channel(1);
    let thread = thread::Builder::new()
        .name("lesportal-wheel-render".into())
        .spawn(move || {
            let result = run(&ready, replies, shell, stopping);
            if let Err(reason) = result {
                crate::platform_log::record("wheel_render_thread_failed", None, None);
                let _ = ready.try_send(Err(reason));
            }
            lesportal_ui::WheelBackdrop::shutdown_thread();
        })
        .map_err(|e| e.to_string())?;
    let send = started.recv().map_err(|e| e.to_string())??;
    Ok((send, thread))
}

fn run(
    ready: &mpsc::SyncSender<Result<bridge::Sender<Request>, String>>,
    replies: bridge::Sender<Reply>,
    shell: ShellMonitor,
    stopping: Arc<AtomicBool>,
) -> Result<(), String> {
    if unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }.is_null()
    {
        return Err(lesportal_ui::zh!("wheel.runtime.awareness").into());
    }
    let (send, requests) = bridge::channel()?;
    let mut renderer = Renderer {
        canvas: Canvas::create()?,
        active: None,
        hold_until: None,
        detach_failed: false,
        shell,
        replies,
    };
    if ready.send(Ok(send)).is_err() {
        return Ok(());
    }
    let mut msg = MSG::default();
    while !renderer.detach_failed && !stopping.load(Ordering::Acquire) {
        // Keep the deadline independent of IPC, even if the submission worker stalls.
        let wait = if let Some(until) = renderer.hold_until {
            if Instant::now() >= until {
                // Only a native claim can own the foreground before Ready.
                if let Some(up) = renderer
                    .active
                    .as_ref()
                    .and_then(|a| a.pointer.release.get())
                    && let Some(relay) = up.relay.upgrade()
                    && relay.target.get().is_none()
                {
                    relay.retire(if relay.native.get().is_some() {
                        "native_ready_timeout"
                    } else {
                        "native_release_timeout"
                    });
                }
                renderer.hold_until = None;
                renderer.hide();
                continue;
            }
            until.saturating_duration_since(Instant::now()).as_millis() as u32 + 1
        } else if renderer.active.is_none() && renderer.canvas.has_work() {
            0
        } else {
            u32::MAX
        };
        match requests.next(&mut msg, wait)? {
            bridge::Next::Quit => break,
            bridge::Next::Item(request) => renderer.handle(request),
            bridge::Next::Idle if renderer.active.is_none() => renderer.canvas.warm_one(),
            bridge::Next::Idle => continue,
            bridge::Next::Message => {
                if msg.hwnd == renderer.canvas.handle() && msg.message == WM_RBUTTONUP {
                    renderer.native_release(&msg);
                } else if msg.hwnd == renderer.canvas.handle()
                    && msg.message == super::overlay::CLOSE_RELAY
                {
                    renderer.handle(Request::Hide(msg.wParam));
                } else if renderer.canvas.marker_message(&msg) {
                    renderer.animate();
                } else if renderer.canvas.refresh_message(&msg) {
                    renderer.refresh();
                } else {
                    unsafe {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
        }
    }
    Ok(())
}

struct Renderer {
    canvas: Canvas,
    active: Option<Box<Opening>>,
    hold_until: Option<Instant>,
    detach_failed: bool,
    shell: ShellMonitor,
    replies: bridge::Sender<Reply>,
}

// Only the original, responsive foreground application may share input with
// the canvas. Never probe a window from the low-level hook or while attached.
fn translation_thread(relay: &Relay, target: &Target) -> Result<u32, &'static str> {
    let source = target.hwnd();
    if target.assisted || !relay.previous.matches(source as usize) {
        return Err("not_source");
    }
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        let thread = GetWindowThreadProcessId(source, std::ptr::null_mut());
        if thread == 0
            || thread == GetCurrentThreadId()
            || GetGUIThreadInfo(thread, &mut info) == 0
            || info.hwndActive != source
            || !info.hwndCapture.is_null()
            || !info.hwndMenuOwner.is_null()
            || !info.hwndMoveSize.is_null()
        {
            return Err("busy");
        }
        // Probe while queues are separate. A slow application keeps the
        // ordinary unlinked request and cannot stall this probe indefinitely.
        if SendMessageTimeoutW(
            source,
            WM_NULL,
            0,
            0,
            SMTO_BLOCK | SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
            32,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err("unresponsive");
        }
        Ok(thread)
    }
}

impl Renderer {
    fn update_hit(&self) {
        if let Some(active) = &self.active
            && self.canvas.visible()
            && self.hold_until.is_none()
        {
            let _ = active.pointer.canvas.set(self.canvas.handle() as usize);
            self.canvas.accept_release(
                active.pointer.current()
                    && active
                        .frame
                        .hover
                        .slot
                        .is_some_and(|slot| active.pointer.eligible(slot)),
            );
        }
    }

    // This runs on the thread that owns the visible canvas, while handling
    // the original WM_RBUTTONUP. Never activate from the low-level hook.
    fn native_release(&mut self, msg: &MSG) {
        let Some(active) = &self.active else { return };
        let pointer = active.pointer.clone();
        let Some(up) = pointer.release.get() else {
            return;
        };
        if up.time != msg.time
            || up.point != Point(msg.pt.x, msg.pt.y)
            || active.frame.geometry.hit(up.point) != Some(up.slot)
            || !pointer.eligible(up.slot)
        {
            return;
        }
        let Some(relay) = up.relay.upgrade() else {
            return;
        };
        if relay.hwnd.get().is_some() || !relay.live() {
            return;
        }
        // The OS input queue may win the race with Request::Hold.
        self.hold_until = Some(relay.until);
        self.canvas.accept_release(false);
        if up.selected_at.elapsed() >= super::RELEASE_TIMEOUT || !up.start.can_relay() {
            relay.retire("native_release_stale");
        } else if !relay.defer_for_selection {
            self.claim_release(&relay, up);
        }
        // Selection reads need the original focus. The submit worker will
        // resume this release after capture, without blocking the renderer.
        let _ = up.receipt.try_send(());
    }

    fn claim_release(&mut self, relay: &Relay, up: &NativeRelease) {
        // Only a matched UP can opt out of NOACTIVATE. Recheck after capture
        // and again in claim after changing the style.
        if !relay.live() || relay.hwnd.get().is_some() || !up.start.can_relay() {
            return;
        }
        let style = if self.canvas.set_no_activate(false) {
            "cleared"
        } else {
            "unconfirmed"
        };
        self.claim(relay, relay.until, Some((up, style)));
        if !self.canvas.set_no_activate(true) {
            relay.retire("wheel_style_restore_failed");
            self.hide();
        }
    }

    fn handle(&mut self, request: Request) {
        match request {
            Request::Open(opening) => {
                self.hide();
                // A selection notification may have preceded OPEN while another
                // gesture was finishing. Read its latest value in the first frame.
                opening.pointer.consume();
                self.active = Some(opening);
                self.refresh();
            }
            Request::Select(id) => {
                let Some(active) = self.active.as_mut().filter(|a| a.frame.gesture_id == id) else {
                    return;
                };
                active.pointer.consume();
                if active.pointer.current()
                    && self.canvas.visible()
                    && active.frame.update_hover(active.pointer.latest())
                {
                    if let Err(reason) = self.canvas.repaint(&active.frame) {
                        self.fail(id, reason);
                    } else {
                        self.update_hit();
                    }
                }
            }
            Request::Switch(frame) => {
                let id = frame.gesture_id;
                let Some(active) = self.active.as_mut().filter(|a| a.frame.gesture_id == id) else {
                    return;
                };
                if active.pointer.current() {
                    active.frame = *frame;
                    active.frame.hover = active.pointer.latest();
                    match self.canvas.switch(&active.frame) {
                        Ok(()) => {
                            self.update_hit();
                            self.replies.send(Reply::Shown(id, true));
                        }
                        Err(reason) => self.fail(id, reason),
                    }
                }
            }
            Request::Hold(id, until) => {
                if let Some(a) = &self.active
                    && a.frame.gesture_id == id
                    && self.hold_until.is_none()
                {
                    self.hold_until = Some(if let Some(up) = a.pointer.release.get() {
                        up.selected_at + super::RELEASE_TIMEOUT
                    } else {
                        self.canvas.accept_release(false);
                        until
                    });
                }
            }
            Request::AfterSelection(ticket, done) => {
                if let Some(relay) = ticket.upgrade()
                    && relay.defer_for_selection
                    && Instant::now() < relay.until
                    && self
                        .active
                        .as_ref()
                        .is_some_and(|a| Arc::ptr_eq(&a.pointer, &relay.pointer))
                    && let Some(up) = relay.pointer.release.get()
                    && Weak::ptr_eq(&up.relay, &ticket)
                {
                    self.claim_release(&relay, up);
                }
                let _ = done.try_send(());
            }
            Request::Claim(ticket, until) => {
                if let Some(relay) = ticket.upgrade() {
                    self.claim(&relay, until, None);
                }
            }
            Request::Hide(id) => {
                if self
                    .active
                    .as_ref()
                    .is_some_and(|a| a.frame.gesture_id == id)
                {
                    self.hide();
                }
            }
            Request::Retire(token) => {
                if interaction::owns(token) {
                    self.hide();
                    interaction::wheel_retired(token);
                }
            }
            Request::Warm(inputs) => self.canvas.schedule(inputs),
        }
    }

    fn claim(
        &mut self,
        relay: &Relay,
        until: Instant,
        native: Option<(&NativeRelease, &'static str)>,
    ) {
        use crate::performance::foreground_event;
        use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, GetLastError, SetLastError};
        let current = self.active.as_ref().is_some_and(|a| {
            a.frame.gesture_id == relay.id
                && Arc::ptr_eq(&a.pointer, &relay.pointer)
                && a.target.valid()
                && !a.target.blacklisted_during(Some(relay))
                && self.shell.request(a.tray_point).allowed()
        });
        let hwnd = self.canvas.handle();
        if relay.live() && Instant::now() >= relay.until.min(until) {
            relay.claimed(false, "reservation_expired", None);
            return;
        }
        if !current
            || self.hold_until != Some(relay.until)
            || !self.canvas.visible()
            || unsafe { IsWindowVisible(hwnd) } == 0
            || !relay.live()
        {
            foreground_event("wheel_claim", "stale");
            relay.retire("wheel_stale");
            return;
        }
        if relay.native.get().is_some() {
            // Ready joins the existing transfer without a second activation.
            self.hold_until = Some(until);
            return;
        }
        if !relay.previous.can_relay() {
            // Let the session classify a concurrent transition, including a
            // transient zero or a target that already came to the foreground.
            relay.claimed(false, "source_changed", None);
            return;
        }
        // Publish the only admissible intermediate HWND before Windows can notify
        // the observer. The overlay remains hit-transparent and never activates on hover.
        // For a deferred claim the UP was already matched within the release
        // deadline. Capture and the request share the reservation's deadline.
        if !relay.defer_for_selection
            && native.is_some_and(|(up, _)| up.selected_at.elapsed() >= super::RELEASE_TIMEOUT)
        {
            relay.retire("native_release_timeout");
            return;
        }
        let link = match (&self.active, native) {
            (Some(active), Some(_)) if relay.translation => {
                translation_thread(relay, &active.target)
            }
            _ => Err(""),
        };
        if relay.translation
            && native.is_some()
            && (Instant::now() >= relay.until.min(until)
                || !relay.previous.can_relay()
                || self
                    .active
                    .as_ref()
                    .is_none_or(|a| !a.target.valid() || a.target.blacklisted_during(Some(relay))))
        {
            relay.retire("wheel_source_changed");
            return;
        }
        if !relay.live() || relay.hwnd.set(hwnd as usize).is_err() {
            return;
        }
        self.hold_until = Some(until);
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, relay.id as isize);
        }
        // Session-wide ticks can repeat or go backwards. Never use them as a
        // permission check or store raw input times in the handoff trace.
        let evidence = native.map(|(up, style)| {
            let tick = match crate::desktop::panel_activation::last_input_time() {
                Some(t) if t == up.time => "same",
                Some(_) => "different",
                None => "unknown",
            };
            (up.selected_at.elapsed(), style, tick)
        });
        // Keep the association strictly local to this one request. In
        // particular, no rendering, selection reads or IPC while attached.
        let request = || {
            unsafe { SetLastError(0) };
            let requested = unsafe { SetForegroundWindow(hwnd) } != 0;
            let code = (!requested)
                .then(|| unsafe { GetLastError() })
                .filter(|&v| v != 0);
            (requested, code)
        };
        let owner = unsafe { GetCurrentThreadId() };
        let ((requested, code), input_link) = match link {
            Ok(source) if unsafe { AttachThreadInput(owner, source, 1) } != 0 => {
                let mut detached = false;
                let guard = std::mem::DropGuard::new((), |()| {
                    detached = unsafe { AttachThreadInput(owner, source, 0) } != 0;
                });
                let result = (relay.live()
                    && Instant::now() < relay.until.min(until)
                    && relay.previous.matches(crate::desktop::foreground::front()))
                .then(request);
                drop(guard);
                if !detached {
                    relay.retire("wheel_detach_failed");
                    crate::platform_log::record("wheel_detach_failed", None, None);
                    // Do not reuse a renderer with an unconfirmed queue separation.
                    self.detach_failed = true;
                    return;
                }
                let Some(result) = result else {
                    relay.retire("wheel_source_changed");
                    return;
                };
                (result, "attached")
            }
            Ok(_) => (request(), "refused"),
            Err(reason) => (request(), reason),
        };
        if let Some((elapsed, style, tick)) = evidence {
            let sampled = crate::desktop::foreground::front() == hwnd as usize;
            let keyboard = crate::platform_log::keyboard_focus(hwnd as usize);
            let _ = relay.native.set(super::NativeClaim {
                elapsed_us: elapsed.as_micros() as u64,
                style,
                tick,
                input_link,
                sampled,
                keyboard,
            });
            foreground_event("wheel_keyboard", keyboard);
        }
        let result = match (requested, code) {
            (true, _) => "requested",
            (false, None) => "rejected_no_code",
            (false, Some(ERROR_ACCESS_DENIED)) => "access_denied",
            (false, Some(_)) => "rejected_with_code",
        };
        relay.claimed(requested, result, code);
    }

    fn animate(&mut self) {
        // A pending selection or release takes priority over an old timer tick.
        if let Some(active) = &self.active
            && active.pointer.current()
            && active.pointer.latest() == active.frame.hover
            && let Err(reason) = self.canvas.repaint(&active.frame)
        {
            self.fail(active.frame.gesture_id, reason);
        }
    }

    fn refresh(&mut self) {
        let Some(active) = self.active.as_mut() else {
            self.canvas.resume();
            return;
        };
        let id = active.frame.gesture_id;
        if !active.pointer.current() {
            self.hide();
            self.replies.send(Reply::Rejected(id));
            return;
        }
        // A reset or an already queued material timer cannot change a live
        // wheel. Only hidden openings and idle warmup wait for commits.
        if self.canvas.visible() {
            return;
        }
        match self.canvas.open(active, &self.shell) {
            Ok(None) => {} // Material commit still pending.
            Ok(Some(true)) => {
                self.update_hit();
                self.replies.send(Reply::Shown(id, false));
            }
            Ok(Some(false)) => {
                self.hide();
                self.replies.send(Reply::Rejected(id));
            }
            Err(reason) => self.fail(id, reason),
        }
    }

    fn fail(&mut self, id: usize, reason: String) {
        crate::platform_log::record("wheel_present_failed", None, None);
        self.hide();
        self.replies.send(Reply::Failed(id, reason));
    }

    fn hide(&mut self) {
        if let Some(active) = self.active.take() {
            if self.hold_until.take().is_some() {
                active.pointer.cancel();
            }
            self.canvas.hide();
        }
    }
}
