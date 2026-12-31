//! A selection copy can arrive before the host knows its sequence number.
//! Defer only a matching notification, before opening the clipboard. The
//! session thread can resolve it without calling the listener or history store.
use std::{
    sync::{Condvar, Mutex},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    System::DataExchange::{GetClipboardOwner, GetClipboardSequenceNumber},
    UI::WindowsAndMessaging::GetWindowThreadProcessId,
};

struct Active {
    request_id: u64,
    source_pid: u32,
    host_pid: u32,
    baseline: u32,
    expires: Instant,
}

struct State {
    active: Option<Active>,
    // Notifications may arrive after End, even after the owner HWND disappeared.
    recent: Option<(Instant, [u32; 2])>,
}

const LIMIT: Duration = Duration::from_millis(800);
static STATE: Mutex<State> = Mutex::new(State {
    active: None,
    recent: None,
});
static RESOLVED: Condvar = Condvar::new();

pub(crate) fn begin(request_id: u64, source_pid: u32, host_pid: u32, baseline: u32) -> bool {
    let mut state = STATE.lock().unwrap();
    let now = Instant::now();
    if source_pid == 0 || baseline == 0 || state.active.as_ref().is_some_and(|a| now < a.expires) {
        return false;
    }
    state.active = Some(Active {
        request_id,
        source_pid,
        host_pid,
        baseline,
        expires: now + LIMIT,
    });
    true
}

pub(crate) fn end(request_id: u64, temporary: u32, restored: u32) {
    let mut state = STATE.lock().unwrap();
    if let Some(active) = &state.active
        && active.request_id == request_id
    {
        if temporary != 0 || restored != 0 {
            state.recent = Some((Instant::now() + LIMIT, [temporary, restored]));
        }
        state.active = None;
        RESOLVED.notify_one();
    }
}

pub(super) fn ignored(seq: u32) -> bool {
    let mut state = STATE.lock().unwrap();
    let mut waiting = None;
    loop {
        let now = Instant::now();
        if state
            .recent
            .is_some_and(|(until, ignored)| seq != 0 && now < until && ignored.contains(&seq))
        {
            return true;
        }
        let Some(active) = &state.active else {
            return false;
        };
        if now >= active.expires {
            state.active = None;
            // Missing End: discard only the candidate already under review.
            return waiting.is_some();
        }
        if seq == 0 || seq == active.baseline {
            return false;
        }
        if let Some(id) = waiting {
            if id != active.request_id {
                return false;
            }
        } else {
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(GetClipboardOwner(), &mut pid) };
            if pid == 0 || (pid != active.source_pid && pid != active.host_pid) {
                return false;
            }
            waiting = Some(active.request_id);
        }
        // Leave the pump available for a subsequent, unrelated user copy
        // even if the host becomes unavailable before sending End.
        if unsafe { GetClipboardSequenceNumber() } != seq {
            return true;
        }
        let wait = (active.expires - now).min(Duration::from_millis(10));
        state = RESOLVED.wait_timeout(state, wait).unwrap().0;
    }
}
