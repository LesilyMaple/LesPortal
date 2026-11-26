use super::{Notices, geometry::Point, replay_tag, target::Target, timing};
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
    Replay(u32),
    Directed(u32),
}

#[derive(Default)]
struct ButtonStream {
    owner: Mutex<RightOwner>,
    repaired: Mutex<Option<(u32, bool)>>,
    observed: Condvar,
}

thread_local! {
    // One owner per hook installation, also shared with its directed-message worker.
    static RIGHT: Arc<ButtonStream> = Arc::default();
}

// The x64 input stream orders the repair relative to real button presses.
// A new press can arrive after the replay thread's last check but before insertion.
pub(super) fn repair_current(extra: usize, message: u32) -> Option<bool> {
    (extra as u32 == REPAIR_RELEASE_TAG).then(|| {
        RIGHT.with(|right| {
            let id = ((extra as u64) >> 32) as u32;
            let mut owner = right.owner.lock().unwrap();
            let current = message == WM_RBUTTONUP && *owner == RightOwner::Replay(id);
            if current {
                *owner = RightOwner::Released;
            }
            drop(owner);
            *right.repaired.lock().unwrap() = Some((id, current));
            right.observed.notify_one();
            current
        })
    })
}

pub(super) fn route_replay(id: u32, down: bool) -> bool {
    RIGHT.with(|right| {
        let mut owner = right.owner.lock().unwrap();
        if *owner == RightOwner::Native || (!down && *owner != RightOwner::Replay(id)) {
            return false;
        }
        *owner = if down {
            RightOwner::Replay(id)
        } else {
            RightOwner::Released
        };
        true
    })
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
            timing::mark(self.id, "send_input_begin");
            let delivered = unsafe { SendInput(2, events.as_ptr(), size_of::<INPUT>() as i32) };
            timing::mark(self.id, "send_input_end");
            if delivered == 1 {
                // The hook accepts this repair only while the inserted DOWN
                // still owns the button; a consumed wheel gesture never takes it.
                let mouse = MOUSEINPUT {
                    dwFlags: MOUSEEVENTF_RIGHTUP,
                    dwExtraInfo: (((self.replay_id as u64) << 32) | u64::from(REPAIR_RELEASE_TAG))
                        as usize,
                    ..Default::default()
                };
                let release = INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 { mi: mouse },
                };
                let id = self.replay_id as u32;
                right.repaired.lock().unwrap().take();
                if !finish_release(|| {
                    if *right.owner.lock().unwrap() == RightOwner::Native {
                        return None;
                    }
                    Some(unsafe { SendInput(1, &release, size_of::<INPUT>() as i32) } == 1)
                }) {
                    return false;
                }
                // Insertion alone does not acknowledge the ownership decision.
                // Never insert the UP twice if another hook suppresses the receipt.
                let (seen, _) = right
                    .observed
                    .wait_timeout_while(
                        right.repaired.lock().unwrap(),
                        MAX_REDIRECT_AGE,
                        |receipt| receipt.is_none_or(|(seen_id, _)| seen_id != id),
                    )
                    .unwrap();
                return *seen == Some((id, true));
            }
            return delivered == 2;
        }
        // A stable click can survive scheduling delays. After the user has moved
        // on, only redirect a recent click to its original live recipient.
        if !can_deliver() {
            return false;
        }
        timing::mark(self.id, "direct_click_begin");
        let delivered = self.deliver_direct(
            &right.owner,
            stopping,
            || !stopping.load(Ordering::Acquire) && fresh() && self.input_unchanged(),
            can_deliver,
        );
        timing::mark(self.id, "direct_click_end");
        delivered
    }

    fn deliver_direct(
        &self,
        right: &Mutex<RightOwner>,
        stopping: &AtomicBool,
        can_activate: impl Fn() -> bool,
        can_deliver: impl Fn() -> bool,
    ) -> bool {
        let Some((down, up)) =
            self.target
                .directed_messages(self.down, self.up, can_activate, can_deliver)
        else {
            return false;
        };
        let id = RightOwner::Directed(self.replay_id as u32);
        {
            // Serialize only the nonblocking Posts with forwarded right-button
            // ownership. Never hold this lock over SendInput or a target query.
            let mut owner = right.lock().unwrap();
            if *owner == RightOwner::Native || stopping.load(Ordering::Acquire) {
                return false;
            }
            if let Some(down) = down {
                if !self.target.post_button(&down) {
                    return false;
                }
                *owner = id;
            } else {
                // The activation decision ate the DOWN, so there is no debt.
                return self.target.post_button(&up);
            }
            if self.target.post_button(&up) {
                *owner = RightOwner::Released;
                return true;
            }
        }
        finish_release(|| {
            if !self.target.recipient_valid() {
                return None;
            }
            let mut owner = right.lock().unwrap();
            if *owner != id {
                return None;
            }
            let posted = self.target.post_button(&up);
            if posted {
                *owner = RightOwner::Released;
            }
            Some(posted)
        })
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
