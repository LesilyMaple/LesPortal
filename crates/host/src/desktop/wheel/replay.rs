use super::{
    geometry::Point,
    target::{Target, TargetError},
    timing,
};
use lesportal_ui::zh;
use std::{
    cell::Cell,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{GetLastError, POINT, SetLastError},
    System::SystemServices::{
        MK_CONTROL, MK_LBUTTON, MK_MBUTTON, MK_SHIFT, MK_XBUTTON1, MK_XBUTTON2,
    },
    UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const MAX_REDIRECT_AGE: Duration = Duration::from_millis(250);
static INPUT_ACTIVITY: AtomicUsize = AtomicUsize::new(0);

mod tokens;
use tokens::{ButtonRoute, Tags};

#[derive(Clone, Copy, Debug)]
pub(super) struct ReplayFailure {
    pub(super) id: usize,
    pub(super) stage: &'static str,
    pub(super) inserted: Option<u32>,
    pub(super) win32: Option<u32>,
    pub(super) stale: bool,
}

#[derive(Default)]
struct ButtonStream {
    generation: usize,
    trigger_down: bool,
    forwarded_down: bool,
    tags: Tags,
}

thread_local! {
    // The hook and both workers share the same button stream. Never call
    // SendInput or synchronously message a target window under this lock.
    static RIGHT: Arc<Mutex<ButtonStream>> = Arc::default();
    static LAST_POINTER: Cell<Option<Point>> = const { Cell::new(None) };
}

pub(super) fn note_input_activity() {
    INPUT_ACTIVITY.fetch_add(1, Ordering::Release);
}

fn input_activity() -> usize {
    INPUT_ACTIVITY.load(Ordering::Acquire)
}

pub(super) fn note_mouse_activity(message: u32, point: Point) {
    if LAST_POINTER.with(|last| mouse_activity_changed(last, message, point)) {
        note_input_activity();
    }
}

fn mouse_activity_changed(last: &Cell<Option<Point>>, message: u32, point: Point) -> bool {
    // Windows may report another MOVE at the physical UP coordinates. A
    // movement away and back still supersedes an outstanding click.
    let previous = last.replace(Some(point));
    message != WM_MOUSEMOVE || previous != Some(point)
}

pub(super) fn allow_tagged_move(extra: usize, time: u32) -> bool {
    RIGHT.with(|right| {
        let route = {
            let mut state = right.lock().unwrap();
            let generation = state.generation;
            state
                .tags
                .move_route(extra as u32, time, generation, input_activity())
        };
        forward(route, super::diagnostics::report_from_hook)
    })
}

// The Host and helper have separate token tables. Mark native submissions
// for the other hook too. Only the issuer validates the token and timestamp.
const REPLAY_MARKER: usize = 0x4c50_5752_0000_0000;

pub(super) fn external_input(info: &MSLLHOOKSTRUCT) -> bool {
    // Never turn a lower-integrity injection into a click at our own level.
    info.flags & LLMHF_LOWER_IL_INJECTED == 0 && info.dwExtraInfo >> 32 != REPLAY_MARKER >> 32
}

pub(super) fn tagged(extra: usize, time: u32) -> Option<usize> {
    // Keep recognizing our low 32-bit token if the marker was truncated.
    let token = if extra >> 32 == REPLAY_MARKER >> 32 {
        extra as u32
    } else {
        u32::try_from(extra).ok()?
    };
    RIGHT.with(|right| right.lock().unwrap().tags.trace_id(token, time))
}

pub(super) fn allow_tagged(extra: usize, down: bool, time: u32) -> bool {
    RIGHT.with(|right| {
        route_button(
            right,
            extra as u32,
            down,
            time,
            super::diagnostics::report_from_hook,
        )
    })
}

fn route_button(
    right: &Mutex<ButtonStream>,
    token: u32,
    down: bool,
    time: u32,
    report: impl FnOnce(&ReplayFailure),
) -> bool {
    let route = {
        let mut state = right.lock().unwrap();
        let generation = state.generation;
        state
            .tags
            .route(token, down, time, generation, input_activity())
    };
    forward(route, report)
}

fn forward(route: ButtonRoute, report: impl FnOnce(&ReplayFailure)) -> bool {
    match route {
        ButtonRoute::Forward => true,
        ButtonRoute::Suppress => false,
        ButtonRoute::Superseded(id) | ButtonRoute::PairSuperseded(id) => {
            let repair = matches!(route, ButtonRoute::Superseded(_));
            report(&ReplayFailure {
                id,
                stage: if repair {
                    "partial_superseded"
                } else {
                    "native_superseded"
                },
                inserted: repair.then_some(1),
                win32: None,
                stale: true,
            });
            false
        }
    }
}

pub(super) fn note_trigger_right(down: bool) {
    RIGHT.with(|right| {
        let mut state = right.lock().unwrap();
        if down {
            state.generation = state.generation.wrapping_add(1);
        }
        state.trigger_down = down;
    });
}

pub(super) fn note_forwarded_right(down: bool) {
    RIGHT.with(|right| {
        let mut state = right.lock().unwrap();
        state.generation = state.generation.wrapping_add(1);
        state.forwarded_down = down;
    });
}

fn mouse_input(flags: u32, token: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: flags,
                dwExtraInfo: REPLAY_MARKER | token as usize,
                ..Default::default()
            },
        },
    }
}

fn insert(events: &[INPUT]) -> (u32, Option<u32>) {
    unsafe {
        SetLastError(0);
        let count = SendInput(
            events.len() as u32,
            events.as_ptr(),
            size_of::<INPUT>() as i32,
        );
        // A partial return does not promise to set last error.
        let code = GetLastError();
        (
            count,
            (count < events.len() as u32 && code != 0).then_some(code),
        )
    }
}

/// The client-message key flags at one physical endpoint. The right button
/// itself is supplied by the down/up message, before User32 updates its async state.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Endpoint {
    pub(super) point: Point,
    pub(super) keys: usize,
}

impl Endpoint {
    pub(super) fn capture(point: Point) -> Self {
        let mut keys = 0;
        for (vk, flag) in [
            (VK_SHIFT, MK_SHIFT),
            (VK_CONTROL, MK_CONTROL),
            (VK_LBUTTON, MK_LBUTTON),
            (VK_MBUTTON, MK_MBUTTON),
            (VK_XBUTTON1, MK_XBUTTON1),
            (VK_XBUTTON2, MK_XBUTTON2),
        ] {
            if unsafe { GetAsyncKeyState(i32::from(vk)) } < 0 {
                keys |= flag as usize;
            }
        }
        Self { point, keys }
    }
}

pub(super) struct Click {
    target: Arc<Target>,
    down: Endpoint,
    up: Endpoint,
    id: usize,
    trace: usize,
    queued: Instant,
    generation: usize,
    foreground: usize,
    activity: usize,
}

impl Click {
    pub(super) fn new(
        target: Arc<Target>,
        down: Endpoint,
        up: Endpoint,
        id: usize,
        trace: usize,
    ) -> Self {
        Self {
            target,
            down,
            up,
            id,
            trace,
            queued: Instant::now(),
            generation: RIGHT.with(|right| right.lock().unwrap().generation),
            foreground: unsafe { GetForegroundWindow() } as usize,
            activity: input_activity(),
        }
    }

    fn failure(&self, stage: &'static str, stale: bool) -> ReplayFailure {
        ReplayFailure {
            id: self.id,
            stage,
            inserted: None,
            win32: None,
            stale,
        }
    }

    fn cursor_at_release(&self) -> Result<bool, ReplayFailure> {
        let mut point = POINT::default();
        if unsafe { GetPhysicalCursorPos(&mut point) } == 0 {
            let code = unsafe { GetLastError() };
            return Err(ReplayFailure {
                win32: (code != 0).then_some(code),
                ..self.failure("cursor_position", false)
            });
        }
        Ok(self.up.point == Point(point.x, point.y))
    }

    fn input_current(&self, stopping: &AtomicBool) -> bool {
        !stopping.load(Ordering::Acquire)
            && self.queued.elapsed() <= MAX_REDIRECT_AGE
            && self.activity == input_activity()
    }

    fn current(&self, foreground: usize, stopping: &AtomicBool) -> bool {
        self.input_current(stopping)
            && foreground == unsafe { GetForegroundWindow() } as usize
            && !self.target.blacklisted()
    }

    pub(super) fn queue(self, worker: &mpsc::Sender<Click>) {
        timing::mark(self.trace, "replay_queued");
        if let Err(error) = worker.send(self) {
            timing::mark(error.0.trace, "replay_failed");
            super::diagnostics::report_from_hook(&error.0.failure("replay_queue_closed", false));
        }
    }

    fn submit(
        self,
        right: &Mutex<ButtonStream>,
        directed: &mpsc::Sender<Click>,
        stopping: &AtomicBool,
    ) -> Result<(), ReplayFailure> {
        timing::mark(self.trace, "replay_start");
        if !self.current(self.foreground, stopping) || !self.cursor_at_release()? {
            return Err(self.failure("native_superseded", true));
        }
        let at = super::target::MouseRecipient::at(self.up.point);
        let stationary = self.down.point == self.up.point;
        let eligible = self.target.native_surface(at, stationary)
            && (stationary || self.target.still_at(self.down.point));
        timing::mark(self.trace, "target_checked");
        if self.target.assisted && (!eligible || !self.target.valid()) {
            return Err(self.failure("helper_target_changed", true));
        }
        if stationary && !eligible {
            return Err(self.failure("release_target_changed", true));
        }
        if eligible
            && self.down.keys == self.up.keys
            && self.up == Endpoint::capture(self.up.point)
            && let Some(events) = Self::native_events(self.down.point, self.up.point, 0)
        {
            return self.submit_native(right, stopping, events);
        }
        // An elevated replay is limited to a local short click. Never send
        // directed messages or activate another window from the helper.
        if self.target.assisted {
            return Err(self.failure("helper_input_changed", true));
        }
        timing::mark(self.trace, "direct_queued");
        directed
            .send(self)
            .map_err(|error| error.0.failure("direct_queue_closed", false))
    }

    fn submit_native(
        &self,
        right: &Mutex<ButtonStream>,
        stopping: &AtomicBool,
        mut events: [INPUT; 2],
    ) -> Result<(), ReplayFailure> {
        if !self.current(self.foreground, stopping) || !self.cursor_at_release()? {
            return Err(self.failure("native_superseded", true));
        }
        let now = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() };
        let generation = {
            let mut state = right.lock().unwrap();
            if !self.input_current(stopping)
                || state.generation != self.generation
                || state.trigger_down
                || state.forwarded_down
            {
                return Err(self.failure("native_superseded", true));
            }
            state.generation = state.generation.wrapping_add(1);
            let generation = state.generation;
            let (token, time) =
                state
                    .tags
                    .normal(self.id, self.trace, generation, self.activity, now);
            for event in &mut events {
                let mut mouse = unsafe { event.Anonymous.mi };
                mouse.dwExtraInfo = REPLAY_MARKER | token as usize;
                mouse.time = time;
                event.Anonymous.mi = mouse;
            }
            state.generation
        };
        submit_pair(
            right,
            generation,
            self.id,
            self.trace,
            &events,
            || self.repair_move_activity(stopping),
            insert,
        )
    }

    fn repair_move_activity(&self, stopping: &AtomicBool) -> Option<usize> {
        if self.down.point == self.up.point
            || !self.current(self.foreground, stopping)
            || self.up != Endpoint::capture(self.up.point)
            || !self.target.still_at(self.down.point)
            || !self
                .target
                .native_surface(super::target::MouseRecipient::at(self.up.point), false)
        {
            return None;
        }
        let mut cursor = POINT::default();
        if unsafe { GetPhysicalCursorPos(&mut cursor) } == 0 {
            return None;
        }
        // Only undo the original pair's synthetic move to DOWN. If the cursor
        // is already at UP or has moved on, a plain button release suffices.
        repair_at_origin(
            self.down.point,
            Point(cursor.x, cursor.y),
            self.activity,
            input_activity(),
        )
    }

    fn native_events(down: Point, up: Point, token: u32) -> Option<[INPUT; 2]> {
        // User32 applies native hit-testing and activation to both endpoints in order.
        // SendInput inserts the pair together, ending at the physical release position.
        let mut events = [MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP].map(|flags| MOUSEINPUT {
            dwFlags: flags,
            dwExtraInfo: token as usize,
            ..Default::default()
        });
        if down != up {
            let origin = unsafe {
                (
                    GetSystemMetrics(SM_XVIRTUALSCREEN),
                    GetSystemMetrics(SM_YVIRTUALSCREEN),
                )
            };
            let span = unsafe {
                (
                    GetSystemMetrics(SM_CXVIRTUALSCREEN),
                    GetSystemMetrics(SM_CYVIRTUALSCREEN),
                )
            };
            let absolute = |pixel: i32, start: i32, extent: i32| -> Option<i32> {
                let offset = i64::from(pixel) - i64::from(start);
                if !(1..=65536).contains(&extent) || !(0..i64::from(extent)).contains(&offset) {
                    return None;
                }
                // Integer normalized values mapping to this pixel form a half-open interval.
                let extent = i64::from(extent);
                let first = (offset * 65536 + extent - 1) / extent;
                let after = ((offset + 1) * 65536 + extent - 1) / extent;
                Some(((first + after - 1) / 2) as i32)
            };
            for (event, point) in events.iter_mut().zip([down, up]) {
                event.dx = absolute(point.0, origin.0, span.0)?;
                event.dy = absolute(point.1, origin.1, span.1)?;
                event.dwFlags |= MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
            }
        }
        Some(events.map(|mi| INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 { mi },
        }))
    }

    fn direct(
        &self,
        right: &Mutex<ButtonStream>,
        stopping: &AtomicBool,
    ) -> Result<(), ReplayFailure> {
        let foreground = Cell::new(self.foreground);
        let current = || {
            self.current(foreground.get(), stopping)
                && right.lock().unwrap().generation == self.generation
        };
        if !current() || !self.cursor_at_release()? {
            return Err(self.failure("direct_superseded", true));
        }
        timing::mark(self.trace, "direct_click_begin");
        let translate = |err: TargetError| ReplayFailure {
            win32: err.win32,
            ..self.failure(err.stage, err.stale)
        };
        let (down, up) = self
            .target
            .directed_messages(self.down, self.up, current, || {
                foreground.set(self.target.hwnd() as usize)
            })
            .map_err(|error| {
                if current() {
                    translate(error)
                } else {
                    self.failure("direct_superseded", true)
                }
            })?;
        if !current() || !self.cursor_at_release()? {
            return Err(self.failure("direct_superseded", true));
        }
        post_directed(
            right,
            self.generation,
            || self.input_current(stopping),
            down.as_ref().map(|event| || self.target.post_button(event)),
            || self.target.post_button(&up),
            || self.target.recipient_valid(),
        )
        .map_err(translate)?;
        timing::mark(self.trace, "direct_click_end");
        Ok(())
    }
}

fn post_directed(
    right: &Mutex<ButtonStream>,
    generation: usize,
    current: impl Fn() -> bool,
    down: Option<impl FnOnce() -> Result<(), TargetError>>,
    mut up: impl FnMut() -> Result<(), TargetError>,
    recipient_valid: impl Fn() -> bool,
) -> Result<(), TargetError> {
    let stale = |stage| TargetError {
        stage,
        win32: None,
        stale: true,
    };
    let owner = generation.wrapping_add(1);
    let mut last_error = {
        let mut state = right.lock().unwrap();
        if !current()
            || state.generation != generation
            || state.trigger_down
            || state.forwarded_down
        {
            return Err(stale("direct_superseded"));
        }
        let Some(down) = down else { return up() };
        down()?;
        match up() {
            Ok(()) => return Ok(()),
            Err(error) => {
                // A DOWN is already queued. Complete only its UP even during shutdown.
                state.generation = owner;
                error
            }
        }
    };
    for delay in [4, 12, 32] {
        thread::sleep(Duration::from_millis(delay));
        if !recipient_valid() {
            return Err(stale("direct_release_target_lost"));
        }
        let state = right.lock().unwrap();
        if state.generation != owner {
            return Err(stale("direct_release_superseded"));
        }
        match up() {
            Ok(()) => return Ok(()),
            Err(error) => last_error = error,
        }
    }
    Err(last_error)
}

fn repair_at_origin(
    down: Point,
    cursor: Point,
    original_activity: usize,
    current_activity: usize,
) -> Option<usize> {
    (cursor == down && original_activity == current_activity).then_some(original_activity)
}

fn submit_pair(
    right: &Mutex<ButtonStream>,
    generation: usize,
    id: usize,
    trace: usize,
    events: &[INPUT; 2],
    repair_move: impl FnOnce() -> Option<usize>,
    mut send: impl FnMut(&[INPUT]) -> (u32, Option<u32>),
) -> Result<(), ReplayFailure> {
    let failure = |stage, inserted, win32, stale| ReplayFailure {
        id,
        stage,
        inserted: Some(inserted),
        win32,
        stale,
    };
    timing::mark(trace, "send_input_begin");
    let (count, code) = send(events);
    timing::mark(trace, "send_input_end");
    match count {
        2 => Ok(()),
        1 => {
            let activity = repair_move();
            let repair = {
                let mut state = right.lock().unwrap();
                if state.generation != generation {
                    return Err(failure("partial_superseded", 1, code, true));
                }
                state
                    .tags
                    .repair(id, trace, generation, activity, unsafe {
                        events[0].Anonymous.mi.time
                    })
                    .ok_or_else(|| failure("partial_repair_capacity", 1, code, false))?
            };
            let mut release = mouse_input(MOUSEEVENTF_RIGHTUP, repair);
            if activity.is_some() {
                let mut mouse = unsafe { events[1].Anonymous.mi };
                mouse.dwExtraInfo = REPLAY_MARKER | repair as usize;
                release.Anonymous.mi = mouse;
            }
            let (sent, repair_error) = send(&[release]);
            if sent == 1 {
                timing::mark(trace, "partial_up_inserted");
                Ok(())
            } else {
                right.lock().unwrap().tags.cancel_repair(repair);
                Err(failure("partial_up_failed", 1, repair_error, false))
            }
        }
        _ => Err(failure("send_input", count, code, false)),
    }
}

pub(super) fn start(
    reporter: impl Fn(&ReplayFailure) + Clone + Send + 'static,
    stopping: Arc<AtomicBool>,
) -> Result<(mpsc::Sender<Click>, [JoinHandle<()>; 2]), String> {
    let right = RIGHT.with(Arc::clone);
    let direct_state = right.clone();
    let direct_stopping = stopping.clone();
    let (directed, direct_worker) =
        start_worker("lesportal-wheel-direct", reporter.clone(), move |click| {
            click.direct(&direct_state, &direct_stopping)
        })?;
    // Hit testing and activation of a redirected click can wait for another
    // application's UI thread. Keep those waits off the ordinary replay queue.
    let native = start_worker("lesportal-wheel-replay", reporter, move |click| {
        click.submit(&right, &directed, &stopping)
    });
    match native {
        Ok((send, worker)) => Ok((send, [worker, direct_worker])),
        Err(error) => {
            let _ = direct_worker.join();
            Err(error)
        }
    }
}

fn start_worker(
    name: &'static str,
    reporter: impl Fn(&ReplayFailure) + Send + 'static,
    process: impl Fn(Click) -> Result<(), ReplayFailure> + Send + 'static,
) -> Result<(mpsc::Sender<Click>, JoinHandle<()>), String> {
    let (send, clicks) = mpsc::channel::<Click>();
    let (ready, startup) = mpsc::sync_channel(1);
    let worker = thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let previous =
                unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
            if previous.is_null() {
                let _ = ready.send(Err(zh!("wheel.runtime.awareness").to_owned()));
                return;
            }
            if ready.send(Ok(())).is_err() {
                return;
            }
            for click in clicks {
                let trace = click.trace;
                if let Err(failure) = process(click) {
                    timing::mark(
                        trace,
                        if failure.stale {
                            "replay_superseded"
                        } else {
                            "replay_failed"
                        },
                    );
                    reporter(&failure);
                }
            }
        })
        .map_err(|e| e.to_string())?;
    startup.recv().map_err(|e| e.to_string())??;
    Ok((send, worker))
}

#[cfg(test)]
mod tests;
