use super::{
    Notices,
    geometry::Point,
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

mod tokens;
use tokens::{NativePair, NativeQueue, ReleasePost};

#[derive(Clone, Copy, Default, PartialEq)]
enum RightOwner {
    #[default]
    Released,
    Native,
    Replay(u32, MouseRecipient),
    Directed,
}

#[derive(Default)]
struct ButtonStream {
    owner: Mutex<RightOwner>,
    native: Mutex<NativeQueue>,
    observed: Condvar,
}

impl ButtonStream {
    fn native_token(&self, mut candidate: impl FnMut() -> u32) -> Option<u32> {
        // Only the replay worker starts new pairs. Hooks can only release slots.
        if !self.native.lock().unwrap().can_insert() {
            return None;
        }
        loop {
            let token = candidate();
            // The Windows touch/pen signature must not be used for mouse clicks.
            if token == 0 || token & 0xffff_ff00 == 0xff51_5700 {
                continue;
            }
            let queue = self.native.lock().unwrap();
            if queue.trace_id(token).is_none()
                && !matches!(*self.owner.lock().unwrap(), RightOwner::Replay(owner, _) if owner == token)
            {
                return Some(token);
            }
        }
    }

    fn post_pair(
        &self,
        stopping: &AtomicBool,
        down: Option<impl FnOnce() -> bool>,
        mut up: impl FnMut() -> bool,
        recipient_valid: impl Fn() -> bool,
    ) -> bool {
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
            *owner = RightOwner::Directed;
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
            if *owner != RightOwner::Directed {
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
        let Some(pair) = native.active.as_mut().filter(|pair| pair.token == id) else {
            // A slow hook can outlive the sender's bounded wait. Only an UP for
            // the very same previously forwarded DOWN may still pass.
            return native.route_late(id, down, recipient, &mut self.owner.lock().unwrap());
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
            let allowed = pair.forwarded_down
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
            .active
            .as_mut()
            .filter(|p| p.token == id && p.down == Some(true))
        {
            pair.forwarded_down = forwarded;
            if !forwarded {
                pair.down = Some(false);
            }
        }
        let mut owner = self.owner.lock().unwrap();
        native.acknowledge_late(id, forwarded, &mut owner);
        if !forwarded && matches!(*owner, RightOwner::Replay(current, _) if current == id) {
            *owner = RightOwner::Released;
        }
        self.observed.notify_one();
    }

    fn insert_pair<Post: FnOnce() -> bool + Send + 'static>(
        &self,
        id: u32,
        trace_id: usize,
        recipient: MouseRecipient,
        stopping: &AtomicBool,
        insert: impl FnOnce() -> u32,
        mut release: impl FnMut() -> bool,
        prepare_directed_up: impl FnOnce() -> Option<Post>,
    ) -> bool {
        if stopping.load(Ordering::Acquire) {
            return false;
        }
        self.native.lock().unwrap().active = Some(NativePair {
            token: id,
            trace_id,
            recipient,
            down: None,
            forwarded_down: false,
            up: None,
        });
        let inserted = insert();
        let enqueued = match inserted {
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
        if inserted > 0 {
            // Keep pumping for an outstanding UP or for a DOWN still inside a
            // downstream hook. Neither is proof that the target received it.
            (pair, _) = self
                .observed
                .wait_timeout_while(pair, MAX_REDIRECT_AGE, |queue| {
                    queue
                        .active
                        .as_ref()
                        .is_some_and(|p| (enqueued && p.up.is_none()) || p.awaiting_down_ack())
                })
                .unwrap();
        }
        let mut post = None;
        if pair
            .active
            .as_ref()
            .is_some_and(|p| p.down == Some(true) && p.up != Some(true))
        {
            // The target lookup may contact another UI thread. Never do that in
            // the hook or under the registry lock. ACKs may arrive during it.
            drop(pair);
            post = prepare_directed_up().map(|post| Box::new(post) as ReleasePost);
            pair = self.native.lock().unwrap();
        }
        let observed = pair.retire(inserted, enqueued, &mut post);
        if observed.up == Some(true) {
            return true;
        }
        let Some(post) = post else { return false };
        if !observed.forwarded_down || (enqueued && observed.up != Some(false)) {
            return false;
        }
        drop(pair);
        let mut owner = self.owner.lock().unwrap();
        if *owner != RightOwner::Replay(id, recipient) {
            return false;
        }
        let sent = post();
        *owner = RightOwner::Released;
        sent
    }
}

thread_local! {
    // One owner per hook installation, also shared with its directed-message worker.
    static RIGHT: Arc<ButtonStream> = Arc::default();
}

// Only events carrying a token from this installation may change replay ownership.
pub(super) fn tagged(extra: usize) -> Option<(u32, usize)> {
    let token = u32::try_from(extra).ok().filter(|&token| token != 0)?;
    RIGHT.with(|right| {
        right
            .native
            .lock()
            .unwrap()
            .trace_id(token)
            .map(|trace| (token, trace))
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

fn repair_release(token: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: MOUSEEVENTF_RIGHTUP,
                dwExtraInfo: token as usize,
                ..Default::default()
            },
        },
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
    pub(super) target: Arc<Target>,
    pub(super) down: Endpoint,
    pub(super) up: Endpoint,
    pub(super) id: usize,
    queued: Instant,
    presses: usize,
    foreground: usize,
}

impl Click {
    pub(super) fn new(target: Target, down: Endpoint, up: Endpoint, id: usize) -> Self {
        Self {
            target: Arc::new(target),
            down,
            up,
            id,
            queued: Instant::now(),
            presses: PHYSICAL_PRESSES.load(Ordering::Relaxed),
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
            && let Some(token) = right.native_token(|| uuid::Uuid::new_v4().as_fields().0)
            && let Some(events) = Self::native_events(self.down.point, self.up.point, token)
            && self.at_release_target() == Some(true)
            && can_deliver()
        {
            return right.insert_pair(
                token,
                self.id,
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
                    let release = repair_release(token);
                    (unsafe { SendInput(1, &release, size_of::<INPUT>() as i32) }) == 1
                },
                || {
                    let up = self.target.directed_release(self.down, self.up)?;
                    let target = self.target.clone();
                    Some(move || target.post_button(&up))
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
                stopping,
                down.as_ref().map(|event| || self.target.post_button(event)),
                || self.target.post_button(&up),
                || self.target.recipient_valid(),
            )
        });
        timing::mark(self.id, "direct_click_end");
        delivered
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
