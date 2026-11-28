use super::{
    Notices,
    geometry::Point,
    replay_tag,
    target::{MouseRecipient, Target},
    timing,
};
use lesportal_ui::zh;
use std::{
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::POINT,
    System::SystemServices::{
        MK_CONTROL, MK_LBUTTON, MK_MBUTTON, MK_SHIFT, MK_XBUTTON1, MK_XBUTTON2,
    },
    UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const MAX_REDIRECT_AGE: Duration = Duration::from_millis(250);
static PHYSICAL_PRESSES: AtomicUsize = AtomicUsize::new(0);

const REPAIR_RELEASE_TAG: u32 = 0x4c505255;
static NEXT_REPLAY: AtomicUsize = AtomicUsize::new(1);

#[derive(Clone, Copy, Default, PartialEq)]
enum RightOwner {
    #[default]
    Released,
    Native,
    Replay(u32, MouseRecipient),
    Directed(u32),
}

#[derive(Default)]
struct ButtonStream {
    owner: Mutex<RightOwner>,
    native: Mutex<Option<NativePair>>,
    observed: Condvar,
}

// Only the replay worker inserts pairs. Low-level hook callbacks may arrive
// after SendInput returns, including when User32 accepted both events.
struct NativePair {
    id: u32,
    recipient: MouseRecipient,
    down: Option<bool>,
    forwarded_down: bool,
    up: Option<bool>,
}

impl ButtonStream {
    fn post_pair(
        &self,
        id: u32,
        stopping: &AtomicBool,
        down: Option<impl FnOnce() -> bool>,
        mut up: impl FnMut() -> bool,
        recipient_valid: impl Fn() -> bool,
    ) -> bool {
        let id = RightOwner::Directed(id);
        {
            // Serialize the nonblocking Posts with forwarded right-button ownership.
            // Do not hold this lock over SendInput or a target query.
            let mut owner = self.owner.lock().unwrap();
            if *owner == RightOwner::Native || stopping.load(Ordering::Acquire) {
                return false;
            }
            let Some(down) = down else { return up() };
            if !down() {
                return false;
            }
            *owner = id;
            if up() {
                *owner = RightOwner::Released;
                return true;
            }
        }
        finish_release(|| {
            if !recipient_valid() {
                return None;
            }
            let mut owner = self.owner.lock().unwrap();
            if *owner != id {
                return None;
            }
            let posted = up();
            if posted {
                *owner = RightOwner::Released;
            }
            Some(posted)
        })
    }

    fn route_native(&self, id: u32, down: bool, recipient: Option<MouseRecipient>) -> bool {
        let mut native = self.native.lock().unwrap();
        let Some(pair) = native.as_mut().filter(|pair| pair.id == id) else {
            // A slow hook can outlive the sender's bounded wait. Only an UP for
            // the very same previously forwarded DOWN may still pass.
            let mut owner = self.owner.lock().unwrap();
            if !down && recipient.is_some_and(|target| *owner == RightOwner::Replay(id, target)) {
                *owner = RightOwner::Released;
                return true;
            }
            return false;
        };
        let mut owner = self.owner.lock().unwrap();
        if down {
            if pair.down.is_some() {
                return false;
            }
            let allowed = *owner != RightOwner::Native && recipient == Some(pair.recipient);
            if allowed {
                *owner = RightOwner::Replay(id, pair.recipient);
            }
            pair.down = Some(allowed);
            allowed
        } else {
            if pair.up.is_some() {
                return false;
            }
            let allowed = pair.down == Some(true)
                && recipient == Some(pair.recipient)
                && *owner == RightOwner::Replay(id, pair.recipient);
            if allowed {
                *owner = RightOwner::Released;
            }
            pair.up = Some(allowed);
            self.observed.notify_one();
            allowed
        }
    }

    fn acknowledge_down(&self, id: u32, forwarded: bool) {
        let mut native = self.native.lock().unwrap();
        if let Some(pair) = native
            .as_mut()
            .filter(|p| p.id == id && p.down == Some(true))
        {
            pair.forwarded_down = forwarded;
            if !forwarded {
                pair.down = Some(false);
            }
        }
        if !forwarded {
            let mut owner = self.owner.lock().unwrap();
            if matches!(*owner, RightOwner::Replay(current, _) if current == id) {
                *owner = RightOwner::Released;
            }
        }
    }

    fn insert_pair<Post: FnOnce() -> bool>(
        &self,
        id: u32,
        recipient: MouseRecipient,
        stopping: &AtomicBool,
        insert: impl FnOnce() -> u32,
        mut release: impl FnMut() -> bool,
        prepare_directed_up: impl FnOnce() -> Option<Post>,
    ) -> bool {
        if stopping.load(Ordering::Acquire) {
            return false;
        }
        *self.native.lock().unwrap() = Some(NativePair {
            id,
            recipient,
            down: None,
            forwarded_down: false,
            up: None,
        });
        let enqueued = match insert() {
            2 => true,
            1 => finish_release(|| {
                if *self.owner.lock().unwrap() == RightOwner::Native {
                    return None;
                }
                Some(release())
            }),
            _ => false,
        };
        let mut pair = self.native.lock().unwrap();
        if enqueued {
            // Wait for the hook's ownership decision for the ordinary UP too.
            // A missing callback never justifies inserting another successful UP.
            (pair, _) = self
                .observed
                .wait_timeout_while(pair, MAX_REDIRECT_AGE, |pair| {
                    pair.as_ref().is_some_and(|p| p.up.is_none())
                })
                .unwrap();
        }
        let Some(observed) = pair.take() else {
            return false;
        };
        if observed.up == Some(true) {
            return true;
        }
        if !observed.forwarded_down || observed.up != Some(false) {
            return false;
        }
        {
            let mut owner = self.owner.lock().unwrap();
            if *owner != RightOwner::Replay(id, recipient) {
                return false;
            }
            // Reserve this one confirmed missing UP before late callbacks can run.
            *owner = RightOwner::Directed(id);
        }
        drop(pair);
        let post = prepare_directed_up();
        let mut owner = self.owner.lock().unwrap();
        if *owner != RightOwner::Directed(id) {
            return false;
        }
        let sent = post.is_some_and(|post| post());
        *owner = RightOwner::Released;
        sent
    }
}

thread_local! {
    // One owner per hook installation, also shared with its directed-message worker.
    static RIGHT: Arc<ButtonStream> = Arc::default();
}

// The x64 input stream orders the repair relative to real button presses.
// A new press can arrive after the replay thread's last check but before insertion.
pub(super) fn repair_current(extra: usize, message: u32, point: Point) -> Option<bool> {
    (extra as u32 == REPAIR_RELEASE_TAG).then(|| {
        message == WM_RBUTTONUP && route_replay(((extra as u64) >> 32) as u32, false, point)
    })
}

pub(super) fn route_replay(id: u32, down: bool, point: Point) -> bool {
    let recipient = MouseRecipient::at(point);
    RIGHT.with(|right| right.route_native(id, down, recipient))
}

pub(super) fn acknowledge_down(id: u32, forwarded: bool) {
    RIGHT.with(|right| right.acknowledge_down(id, forwarded));
}

pub(super) fn note_forwarded_right(down: bool) {
    RIGHT.with(|right| {
        *right.owner.lock().unwrap() = if down {
            RightOwner::Native
        } else {
            RightOwner::Released
        }
    });
}

// A zero result means the release was never queued. Retry only that release,
// and stop immediately when the original recipient or ownership is gone.
fn finish_release(mut attempt: impl FnMut() -> Option<bool>) -> bool {
    for delay in [0, 4, 12, 32] {
        if delay != 0 {
            thread::sleep(Duration::from_millis(delay));
        }
        match attempt() {
            Some(true) => return true,
            None => return false,
            Some(false) => {}
        }
    }
    false
}

pub(super) fn note_physical_press() {
    PHYSICAL_PRESSES.fetch_add(1, Ordering::Relaxed);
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
    pub(super) target: Target,
    pub(super) down: Endpoint,
    pub(super) up: Endpoint,
    pub(super) id: usize,
    queued: Instant,
    presses: usize,
    replay_id: usize,
    foreground: usize,
}

impl Click {
    pub(super) fn new(target: Target, down: Endpoint, up: Endpoint, id: usize) -> Self {
        Self {
            target,
            down,
            up,
            id,
            queued: Instant::now(),
            presses: PHYSICAL_PRESSES.load(Ordering::Relaxed),
            // Diagnostic clicks already carry an ID. Ordinary clicks need a
            // distinct owner as well when two short clicks are queued together.
            replay_id: if id == 0 {
                NEXT_REPLAY.fetch_add(1, Ordering::Relaxed)
            } else {
                id
            },
            foreground: unsafe { GetForegroundWindow() } as usize,
        }
    }

    fn input_unchanged(&self) -> bool {
        self.presses == PHYSICAL_PRESSES.load(Ordering::Relaxed)
            && self.foreground == unsafe { GetForegroundWindow() } as usize
    }

    fn at_release_target(&self) -> Option<bool> {
        let mut cursor = POINT::default();
        if unsafe { GetPhysicalCursorPos(&mut cursor) } == 0 {
            return None;
        }
        Some(
            self.input_unchanged()
                && Point(cursor.x, cursor.y) == self.up.point
                && self.target.still_at(self.up.point),
        )
    }

    fn deliver(&self, right: &ButtonStream, stopping: &AtomicBool) -> bool {
        let valid = self.target.valid();
        timing::mark(self.id, "target_checked");
        if !valid {
            return false;
        }
        let Some(stationary) = self.at_release_target() else {
            return false;
        };
        let fresh = || self.queued.elapsed() <= MAX_REDIRECT_AGE;
        // Only an already-active receiver may get a stable click past its redirect deadline.
        let can_deliver = || {
            !stopping.load(Ordering::Acquire)
                && (fresh()
                    || (stationary
                        && self.target.hwnd() == unsafe { GetForegroundWindow() }
                        && self.at_release_target() == Some(true)))
        };
        if stationary
            && self.down.keys == self.up.keys
            && self.up == Endpoint::capture(self.up.point)
            && self.target.still_at(self.down.point)
            && let Some(events) = self.native_events()
            && self.at_release_target() == Some(true)
            && can_deliver()
        {
            return right.insert_pair(
                self.replay_id as u32,
                self.target.receiver(),
                stopping,
                || {
                    timing::mark(self.id, "send_input_begin");
                    let inserted =
                        unsafe { SendInput(2, events.as_ptr(), size_of::<INPUT>() as i32) };
                    timing::mark(self.id, "send_input_end");
                    inserted
                },
                || {
                    if !self.target.recipient_valid() {
                        return false;
                    }
                    // The hook accepts this repair only while the inserted DOWN
                    // still owns the button; a consumed wheel gesture never takes it.
                    let mouse = MOUSEINPUT {
                        dwFlags: MOUSEEVENTF_RIGHTUP,
                        dwExtraInfo: (((self.replay_id as u64) << 32)
                            | u64::from(REPAIR_RELEASE_TAG))
                            as usize,
                        ..Default::default()
                    };
                    let release = INPUT {
                        r#type: INPUT_MOUSE,
                        Anonymous: INPUT_0 { mi: mouse },
                    };
                    (unsafe { SendInput(1, &release, size_of::<INPUT>() as i32) }) == 1
                },
                || {
                    let up = self.target.directed_release(self.down, self.up)?;
                    Some(move || self.target.post_button(&up))
                },
            );
        }
        // A stable click can survive scheduling delays. After the user has moved
        // on, only redirect a recent click to its original live recipient.
        if !can_deliver() {
            return false;
        }
        timing::mark(self.id, "direct_click_begin");
        let messages = self.target.directed_messages(
            self.down,
            self.up,
            || !stopping.load(Ordering::Acquire) && fresh() && self.input_unchanged(),
            can_deliver,
        );
        let delivered = messages.is_some_and(|(down, up)| {
            right.post_pair(
                self.replay_id as u32,
                stopping,
                down.as_ref().map(|event| || self.target.post_button(event)),
                || self.target.post_button(&up),
                || self.target.recipient_valid(),
            )
        });
        timing::mark(self.id, "direct_click_end");
        delivered
    }

    fn native_events(&self) -> Option<[INPUT; 2]> {
        // User32 applies native hit-testing and activation to both endpoints in order.
        // SendInput inserts the pair together, ending at the physical release position.
        let mut events = [MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP].map(|flags| MOUSEINPUT {
            dwFlags: flags,
            dwExtraInfo: replay_tag(self.replay_id),
            ..Default::default()
        });
        if self.down.point != self.up.point {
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
            for (event, point) in events.iter_mut().zip([self.down.point, self.up.point]) {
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
}

pub(super) fn start(
    notices: Notices,
    stopping: Arc<AtomicBool>,
) -> Result<(mpsc::Sender<Click>, JoinHandle<()>), String> {
    let (send, clicks) = mpsc::channel::<Click>();
    let (ready, startup) = mpsc::sync_channel(1);
    let right = RIGHT.with(Arc::clone);
    let worker = thread::Builder::new()
        .name("lesportal-wheel-replay".into())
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
                if stopping.load(Ordering::Acquire) {
                    break;
                }
                timing::mark(click.id, "replay_start");
                if !click.deliver(&right, &stopping) {
                    timing::mark(click.id, "replay_failed");
                    let _ = notices.try_send(zh!("wheel.runtime.replay").into());
                }
            }
        })
        .map_err(|e| e.to_string())?;
    startup.recv().map_err(|e| e.to_string())??;
    Ok((send, worker))
}

#[cfg(test)]
mod tests;
