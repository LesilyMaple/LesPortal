//! Only recent foreground HWNDs and their Win32 event times are kept in memory.
//! Capture a watermark in the input callback; a short trip to another window must
//! invalidate the invocation even if the original foreground has already returned.
use std::{
    collections::VecDeque,
    ptr::null_mut,
    sync::{
        LazyLock, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use windows_sys::Win32::{
    Foundation::HWND,
    System::SystemInformation::GetTickCount,
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        WindowsAndMessaging::{
            EVENT_SYSTEM_FOREGROUND, GetWindowThreadProcessId, WINEVENT_OUTOFCONTEXT,
        },
    },
};

mod marker;
pub(crate) use marker::sync_chord_history;

static SEQUENCE: AtomicU64 = AtomicU64::new(0);
static INSTALLED: AtomicBool = AtomicBool::new(false);
static EVENTS: LazyLock<Mutex<VecDeque<Event>>> = LazyLock::new(Default::default);
const LIMIT: usize = 128;
const MAX_AGE_MS: u32 = 30_000;

#[derive(Clone, Copy, Default, Debug)]
pub(super) struct Stamp {
    sequence: u64,
    time: u32,
}
impl Stamp {
    pub(super) fn now() -> Self {
        Self {
            sequence: sequence(),
            time: unsafe { GetTickCount() },
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Event {
    pub hwnd: usize,
    pub thread: u32,
    stamp: Stamp,
}
impl Event {
    pub(super) fn covers(self, earlier: Self) -> bool {
        self.hwnd == earlier.hwnd && earlier.stamp.sequence <= self.stamp.sequence
    }

    pub(super) fn follows(self, stamp: Stamp) -> bool {
        self.stamp.sequence > stamp.sequence && self.stamp.time.wrapping_sub(stamp.time) as i32 >= 0
    }
}

pub(crate) struct Observer {
    foreground: HWINEVENTHOOK,
    _marker: Option<marker::Hook>,
}
impl Observer {
    pub(crate) fn start(host: usize) -> Option<Self> {
        let hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                null_mut(),
                Some(changed),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        if hook.is_null() {
            return None;
        }
        INSTALLED.store(true, Ordering::Release);
        Some(Self {
            foreground: hook,
            _marker: marker::Hook::install(host),
        })
    }
}
impl Drop for Observer {
    fn drop(&mut self) {
        INSTALLED.store(false, Ordering::Release);
        unsafe {
            UnhookWinEvent(self.foreground);
        }
        EVENTS.lock().unwrap().clear();
    }
}
pub(super) fn sequence() -> u64 {
    SEQUENCE.load(Ordering::Acquire)
}

pub(super) fn installed() -> bool {
    INSTALLED.load(Ordering::Acquire)
}

unsafe extern "system" fn changed(
    hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _: u32,
    time: u32,
) {
    if event != EVENT_SYSTEM_FOREGROUND {
        marker::acknowledge(hook, event, hwnd, object, child);
        return;
    }
    if hwnd.is_null() {
        return;
    }
    // The WinEvent's sender can differ from the thread that owns the target HWND.
    let thread = unsafe { GetWindowThreadProcessId(hwnd, null_mut()) };
    let mut events = EVENTS.lock().unwrap();
    while events.len() >= LIMIT
        || events
            .front()
            .is_some_and(|e| time.wrapping_sub(e.stamp.time) > MAX_AGE_MS)
    {
        events.pop_front();
    }
    let sequence = SEQUENCE.load(Ordering::Relaxed) + 1;
    events.push_back(Event {
        hwnd: hwnd as usize,
        thread,
        stamp: Stamp { sequence, time },
    });
    SEQUENCE.store(sequence, Ordering::Release);
    drop(events);
    crate::desktop::blacklist::notify(hwnd as usize);
}

pub(super) fn all_since(start: Stamp, mut allowed: impl FnMut(Event) -> bool) -> bool {
    let events = EVENTS.lock().unwrap();
    if !retained(&events, start) {
        return false;
    }
    events
        .iter()
        .copied()
        .filter(|event| event.follows(start))
        .all(&mut allowed)
}

// A keyboard hook cannot wait for the WinEvent callback. If there is any
// doubt about the original focus, pass the key through to the current app.
pub(super) fn unchanged_at_key(start: Stamp, hwnd: usize, key_time: u32) -> bool {
    let Ok(events) = EVENTS.try_lock() else {
        return false;
    };
    key_time.wrapping_sub(start.time) <= MAX_AGE_MS
        && retained(&events, start)
        && events
            .iter()
            .all(|event| !event.follows(start) || event.hwnd == hwnd)
}

pub(super) fn observable(start: Stamp) -> bool {
    retained(&EVENTS.lock().unwrap(), start)
}
fn retained(events: &VecDeque<Event>, start: Stamp) -> bool {
    installed()
        && unsafe { GetTickCount() }.wrapping_sub(start.time) <= MAX_AGE_MS
        && events
            .front()
            .is_none_or(|first| first.stamp.sequence <= start.sequence.saturating_add(1))
}
