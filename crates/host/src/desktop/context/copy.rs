//! A last resort for an explicitly authorized, still focused selection.
//! Never read an old clipboard value as context or switch windows here.
use super::{SelectionAuthority, SelectionPermit, SelectionTrigger, Stamp, Worker};
use crate::desktop::{interaction, paste, selection, wheel};
use clipboard::{Backup, Payload};
use std::{
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::HWND,
    System::DataExchange::GetClipboardSequenceNumber,
    UI::{Input::KeyboardAndMouse::GetAsyncKeyState, WindowsAndMessaging::*},
};

mod clipboard;
pub(crate) mod history;

static OWNER: AtomicUsize = AtomicUsize::new(0);
static OUTPUT: Mutex<()> = Mutex::new(());
const RESERVE: Duration = Duration::from_millis(32);

pub(in crate::desktop) fn configure(window: usize, enabled: bool) {
    OWNER.store(if enabled { window } else { 0 }, Ordering::Release);
}

pub(super) fn enabled() -> bool {
    OWNER.load(Ordering::Acquire) != 0
}

pub(in crate::desktop) fn reserve_output() -> Option<MutexGuard<'static, ()>> {
    OUTPUT.try_lock().ok()
}

pub(super) fn files(
    authority: &SelectionAuthority,
    stamp: Stamp,
    deadline: Instant,
    verify: impl Fn() -> bool,
) -> Option<Vec<String>> {
    match request(authority, stamp, deadline, true, verify)? {
        Payload::Files(paths) => Some(paths),
        _ => None,
    }
}

pub(super) fn text(
    authority: &SelectionAuthority,
    stamp: Stamp,
    deadline: Instant,
    verify: impl Fn() -> bool,
) -> Option<String> {
    match request(authority, stamp, deadline, false, verify)? {
        Payload::Text(value) => Some(value),
        _ => None,
    }
}

// Hold UIA objects only on their original apartment. Clipboard owners can
// block during delayed rendering, so isolate them from ordinary UIA reads.
struct Job {
    stamp: Stamp,
    permit: SelectionPermit,
    files: bool,
    native: Option<u32>,
    deadline: Instant,
    ready: mpsc::SyncSender<mpsc::SyncSender<()>>,
    reply: mpsc::SyncSender<Payload>,
}

static JOBS: Worker<Job> = Worker::new("lesportal-selection-copy", 1, |jobs| {
    for job in jobs {
        if let Some(value) = job.run() {
            let _ = job.reply.try_send(value);
        }
    }
});

fn request(
    authority: &SelectionAuthority,
    stamp: Stamp,
    deadline: Instant,
    files: bool,
    verify: impl Fn() -> bool,
) -> Option<Payload> {
    if !enabled()
        || deadline.saturating_duration_since(Instant::now()) <= RESERVE
        || interaction::busy()
        || authority.copied.swap(true, Ordering::AcqRel)
    {
        return None;
    }
    let native = stamp.copy_range()?;
    if (files && native.is_some())
        || !safe_surface(stamp.window as HWND)
        || !safe_surface(stamp.copy_focus()?)
        || !wheel::target::copy_allowed(stamp.window, stamp.pid)
        || !verify()
    {
        return None;
    }
    // Refresh the action, permissions and preference as one revocable grant.
    let mut grant = authority.clone();
    grant.trigger = SelectionTrigger::Copy {
        origin: Box::new(grant.trigger),
        files,
    };
    let permit = grant.permit(deadline).ok()??;
    if !permit.ready_now() {
        return None;
    }
    let (ready, start) = mpsc::sync_channel(1);
    let (reply, result) = mpsc::sync_channel(1);
    JOBS.enqueue(Job {
        stamp,
        permit: permit.clone(),
        files,
        native,
        deadline,
        ready,
        reply,
    })
    .ok()?;
    let remaining = || deadline.saturating_duration_since(Instant::now());
    let proceed = start.recv_timeout(remaining()).ok()?;
    if !permit.ready_now() || !verify() {
        return None;
    }
    proceed.try_send(()).ok()?;
    let value = result.recv_timeout(remaining()).ok()?;
    (verify()
        && stamp.copy_range() == Some(native)
        && permit.ready_now()
        && enabled()
        && Instant::now() < deadline)
        .then_some(value)
}

// Windows console surfaces can interpret Ctrl+C as an interrupt. Reject
// these window classes for every process, including hosted controls.
fn safe_surface(hwnd: HWND) -> bool {
    let mut name = [0u16; 256];
    let n = unsafe { GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32) };
    if n <= 0 || n as usize >= name.len() - 1 {
        return false;
    }
    let class = String::from_utf16_lossy(&name[..n as usize]).to_ascii_lowercase();
    !["console", "terminal", "cascadia_hosting_window_class"]
        .iter()
        .any(|term| class.contains(term))
}

impl Job {
    fn run(&self) -> Option<Payload> {
        let Self {
            stamp,
            files,
            native,
            deadline,
            ..
        } = *self;
        let send_by = deadline.checked_sub(RESERVE)?;
        let current = || {
            enabled()
                && self.permit.ready_now()
                && stamp.copy_focus().is_some()
                && !interaction::busy()
        };
        if Instant::now() >= send_by || !current() {
            return None;
        }
        let target = paste::Target::pin(stamp.window, stamp.pid)?;
        let _output = reserve_output()?;
        let Some(backup) = Backup::capture(send_by) else {
            crate::platform_log::record("selection_copy_backup_skipped", None, None);
            return None;
        };
        let baseline = backup.sequence();
        let Some(guard) = history::begin(stamp.pid, baseline, send_by) else {
            crate::platform_log::record("selection_copy_history_unavailable", None, None);
            return None;
        };
        // The authorization and UIA check must still hold after the backup,
        // the history acknowledgement and the physical key release.
        let released = || (1..=254).all(|vk| unsafe { GetAsyncKeyState(vk) } >= 0);
        let until = send_by.min(Instant::now() + Duration::from_millis(48));
        while !released() {
            if Instant::now() >= until || !current() {
                return None;
            }
            std::thread::sleep(Duration::from_millis(3));
        }
        let (tx, rx) = mpsc::sync_channel(1);
        self.ready.try_send(tx).ok()?;
        rx.recv_timeout(send_by.saturating_duration_since(Instant::now()))
            .ok()?;
        let input = selection::input_revision();
        if stamp.copy_range()? != native
            || !current()
            || !backup.current()
            || !released()
            || Instant::now() >= send_by
        {
            return None;
        }
        let sent = if native.is_some() {
            let hwnd = stamp.copy_focus()?;
            let timeout = send_by
                .saturating_duration_since(Instant::now())
                .as_millis()
                .min(40) as u32;
            if timeout == 0 || !self.permit.ready_now() || !backup.current() {
                return None;
            }
            unsafe {
                SendMessageTimeoutW(
                    hwnd,
                    WM_COPY,
                    0,
                    0,
                    SMTO_BLOCK | SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
                    timeout,
                    std::ptr::null_mut(),
                ) != 0
            }
        } else {
            let permit = self.permit.clone();
            let report = target.copy_chord(send_by, move || {
                Instant::now() < send_by
                    && enabled()
                    && permit.ready_now()
                    && stamp.copy_focus().is_some()
                    && !interaction::busy()
                    && unsafe { GetClipboardSequenceNumber() } == baseline
            });
            if report.0 == "cancelled" {
                crate::platform_log::record("selection_copy_input_cancelled", None, None);
                return None;
            }
            report.0 == "sent"
        };
        // Revocation prevents reading. Restoration is separate and must not
        // overwrite a later user copy, even from the same process.
        let (payload, temporary, restored) = backup.finish(
            stamp.pid,
            deadline,
            || sent && current() && Instant::now() < deadline,
            !files,
            files,
            || selection::input_revision() == input,
        );
        guard.finish(temporary, restored);
        if payload.is_none() {
            crate::platform_log::record("selection_copy_no_result", None, None);
        }
        if let (Some(pair), Some(Payload::Text(text))) = (native, &payload) {
            // RichEdit may expand paragraph marks into CRLF on copy.
            let span = ((pair >> 16) - (pair & 0xffff)) as usize;
            if text.encode_utf16().count() != span
                && text.replace("\r\n", "\n").encode_utf16().count() != span
            {
                return None;
            }
        }
        payload
    }
}
