//! Space belongs to Explorer until a worker has confirmed a single previewable
//! file in the focused Shell view. The keyboard callback never walks the Shell,
//! reads a file, waits for a worker or replays a key.
mod native;
mod shell;

pub(super) use native::native_message;

use super::{OPEN_FILE_PREVIEW, blacklist, foreground::Previous, interaction, selection};
use crate::library::quick_preview::Filters;
use shell::Candidate;
pub(super) use shell::Focus;
use std::{
    cell::Cell,
    sync::{
        Arc, Mutex, RwLock, Weak,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        Input::KeyboardAndMouse::*,
        WindowsAndMessaging::*,
    },
};

static SERVICE: RwLock<Option<Service>> = RwLock::new(None);
static SEQUENCE: AtomicUsize = AtomicUsize::new(1);
thread_local! {
    static CAPTURED: Cell<bool> = const { Cell::new(false) };
}

struct Service {
    session: Arc<Session>,
    jobs: async_channel::Sender<Job>,
    ime_hook: usize,
}

struct Session {
    host: usize,
    filters: Filters,
    active: AtomicBool,
    ime_owner: AtomicUsize,
    refreshing: AtomicBool,
    candidate: Mutex<Result<Arc<Candidate>, &'static str>>,
    pending: Mutex<Option<(usize, Request)>>,
}

enum Job {
    Refresh,
    Miss(&'static str),
    Trigger(Trigger, Arc<super::foreground::Source>),
    Restore(Request, usize),
}

struct Trigger {
    candidate: Arc<Candidate>,
    previous: Previous,
    revision: u64,
    started: Instant,
}

#[derive(Clone)]
pub(crate) struct Request {
    pub(crate) path: String,
    pub(crate) neighbors: Vec<String>,
    pub(crate) index: usize,
    pub(super) source: Arc<super::foreground::Source>,
    focus: Focus,
    positions: Vec<i32>,
    revision: u64,
    session: Weak<Session>,
}

// A path or even a single filename may contain private content.
impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QuickPreview").finish_non_exhaustive()
    }
}

impl Request {
    pub(crate) fn hwnd(&self) -> usize {
        self.focus.root
    }

    fn same_session(&self) -> bool {
        SERVICE.read().unwrap().as_ref().is_some_and(|service| {
            self.session.ptr_eq(&Arc::downgrade(&service.session))
                && service.session.ime_owner.load(Ordering::Acquire) != self.hwnd()
        })
    }

    pub(crate) fn is_current(&self) -> bool {
        let previous = self.source.origin_window();
        self.same_session()
            && selection::revision() == self.revision
            && !interaction::busy()
            && previous.still_foreground()
            && blacklist::allows_hotkey(previous, false)
            && Focus::current() == Some(self.focus)
    }

    /// The plugin returns only an index. Never use a plugin-supplied path as
    /// the destination of a Shell selection.
    pub(crate) fn restore_selection(&self, index: usize) {
        if index != self.index
            && index < self.neighbors.len()
            && index < self.positions.len()
            && let Some(service) = SERVICE.read().unwrap().as_ref()
            && self.session.ptr_eq(&Arc::downgrade(&service.session))
        {
            let _ = service.jobs.try_send(Job::Restore(self.clone(), index));
        }
    }
}

pub(super) fn configure(host: usize, filters: Option<Filters>, rules_changed: bool) {
    let mut service = SERVICE.write().unwrap();
    let Some(filters) = filters else {
        service.take();
        return;
    };
    if let Some(service) = service.as_ref()
        && service.session.filters == filters
        && service.session.host == host
    {
        if rules_changed {
            service.refresh();
        }
        return;
    }
    service.take();
    // IME composition can leave native focus on the list itself. Observe
    // visibility only, without requesting any IME text or sending messages.
    let ime_hook = unsafe {
        SetWinEventHook(
            EVENT_OBJECT_IME_SHOW,
            EVENT_OBJECT_IME_HIDE,
            std::ptr::null_mut(),
            Some(ime_visibility),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };
    if ime_hook.is_null() {
        return;
    }
    let (jobs, rx) = async_channel::bounded(4);
    let session = Arc::new(Session {
        host,
        filters,
        active: AtomicBool::new(false),
        ime_owner: AtomicUsize::new(0),
        refreshing: AtomicBool::new(false),
        candidate: Mutex::new(Err("preview_pending")),
        pending: Mutex::default(),
    });
    let worker = session.clone();
    let next = Service {
        session,
        jobs,
        ime_hook: ime_hook as usize,
    };
    if std::thread::Builder::new()
        .name("shell-preview".into())
        .spawn(move || worker.run(rx))
        .is_ok()
    {
        service.insert(next).refresh();
    }
}

// Service is installed and retired only by the owning desktop window thread.
impl Drop for Service {
    fn drop(&mut self) {
        unsafe { UnhookWinEvent(self.ime_hook as HWINEVENTHOOK) };
    }
}

unsafe extern "system" fn ime_visibility(
    hook: HWINEVENTHOOK,
    event: u32,
    _: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    if let Ok(service) = SERVICE.try_read()
        && let Some(service) = service.as_ref()
        && service.ime_hook == hook as usize
    {
        let owner = if event == EVENT_OBJECT_IME_SHOW && shell::possible_foreground() {
            super::foreground::front()
        } else {
            0
        };
        if service.session.ime_owner.swap(owner, Ordering::AcqRel) != 0 && owner == 0 {
            service.refresh();
        }
    }
}

impl Service {
    fn refresh(&self) {
        if !self.session.refreshing.swap(true, Ordering::AcqRel)
            && self.jobs.try_send(Job::Refresh).is_err()
        {
            self.session.refreshing.store(false, Ordering::Release);
        }
    }
}

pub(super) fn refresh(foreground_change: bool) {
    if let Ok(service) = SERVICE.try_read()
        && let Some(service) = service.as_ref()
    {
        if foreground_change {
            service.session.ime_owner.store(0, Ordering::Release);
        }
        if service.session.active.load(Ordering::Acquire) || shell::possible_foreground() {
            service.refresh();
        }
    }
}

pub(super) fn refresh_if_active() {
    if let Ok(service) = SERVICE.try_read()
        && let Some(service) = service.as_ref()
        && service.session.active.load(Ordering::Acquire)
    {
        service.refresh();
    }
}

// None follows normal key routing. A handled press goes to the OS hotkey
// (Some(false)); only repeated downs are swallowed (Some(true)).
pub(super) fn space(message: u32, info: &KBDLLHOOKSTRUCT) -> Option<bool> {
    if info.flags & LLKHF_INJECTED != 0 {
        return None;
    }
    // Finish a pair even if the destination changed or the feature was turned
    // off between down and up. A held Space can never activate a second time.
    if CAPTURED.get() {
        if matches!(message, WM_KEYUP | WM_SYSKEYUP) {
            CAPTURED.set(false);
            native::released();
            return Some(false);
        }
        return Some(true);
    }
    let Ok(service) = SERVICE.try_read() else {
        return None;
    };
    let Some(service) = service.as_ref() else {
        return None;
    };
    if message != WM_KEYDOWN
        || interaction::busy()
        || [
            VK_SPACE, VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN, VK_LBUTTON, VK_RBUTTON,
            VK_MBUTTON,
        ]
        .into_iter()
        .any(|key| unsafe { GetAsyncKeyState(i32::from(key)) < 0 })
        || !blacklist::allows_preview()
    {
        return None;
    }
    // No filesystem, COM or diagnostic writer calls from the keyboard hook.
    let miss = |stage| {
        let _ = service.jobs.try_send(Job::Miss(stage));
        None
    };
    let focus = match Focus::inspect() {
        Ok(focus) => focus,
        Err("preview_external") => return None,
        Err(reason) => return miss(reason),
    };
    let candidate = match service.session.candidate.try_lock() {
        Ok(slot) => match &*slot {
            Ok(candidate) => candidate.clone(),
            Err(reason) => return miss(*reason),
        },
        Err(_) => return miss("preview_pending"),
    };
    let previous = Previous::current();
    if candidate.revision != selection::revision() || candidate.focus != focus {
        return miss("preview_stale");
    }
    if service.session.ime_owner.load(Ordering::Acquire) == candidate.focus.root {
        return miss("preview_composing");
    }
    selection::note_input();
    let trigger = Trigger {
        revision: candidate.revision.wrapping_add(1),
        candidate,
        previous,
        started: Instant::now(),
    };
    if trigger.revision != selection::revision() {
        return miss("preview_selection_changed");
    }
    if !native::arm(service, trigger, info.time) {
        return miss("preview_registration_failed");
    }
    CAPTURED.set(true);
    // Yield the real press to Windows without counting it again in key_down.
    Some(false)
}

// Only the matching internally queued request can consume a window message.
// An unsolicited message carries no path and cannot initiate a preview.
pub(super) fn take(host: usize, sequence: usize) -> Option<Request> {
    let request = {
        let service = SERVICE.read().unwrap();
        let session = &service.as_ref()?.session;
        let mut pending = session.pending.lock().unwrap();
        if host != session.host || pending.as_ref()?.0 != sequence {
            return None;
        }
        pending.take()?.1
    };
    if !request.is_current() {
        crate::platform_log::record("preview_origin_changed", None, None);
        return None;
    }
    Some(request)
}

impl Session {
    fn run(self: Arc<Self>, jobs: async_channel::Receiver<Job>) {
        let shell = shell::Shell::new(self.filters);
        let mut last_miss: Option<(&'static str, Instant)> = None;
        while let Ok(job) = jobs.recv_blocking() {
            if jobs.is_closed() {
                break;
            }
            match job {
                Job::Miss(stage) => {
                    if last_miss.is_none_or(|(prev, time)| {
                        prev != stage || time.elapsed() > Duration::from_secs(5)
                    }) {
                        crate::platform_log::record(stage, None, None);
                        last_miss = Some((stage, Instant::now()));
                    }
                }
                Job::Refresh => {
                    // Coalesce the focus, selection and button events of a click.
                    std::thread::sleep(Duration::from_millis(10));
                    self.refreshing.store(false, Ordering::Release);
                    let probe = || {
                        let focus = Focus::inspect();
                        self.active.store(focus.is_ok(), Ordering::Release);
                        let focus = focus?;
                        if self.ime_owner.load(Ordering::Acquire) == focus.root {
                            return Err("preview_composing");
                        }
                        shell.probe(focus)
                    };
                    let mut next = probe();
                    // A click can precede Shell selection, UIA or activation
                    // of the view. Retry once unless a newer event is queued.
                    if matches!(
                        &next,
                        Err("preview_focus"
                            | "preview_focus_busy"
                            | "preview_caret"
                            | "preview_external"
                            | "preview_view"
                            | "preview_single"
                            | "preview_focus_unavailable"
                            | "preview_selection_changed"
                            | "preview_not_list")
                    ) && shell::possible_foreground()
                        && !self.refreshing.load(Ordering::Acquire)
                    {
                        std::thread::sleep(Duration::from_millis(55));
                        if !self.refreshing.load(Ordering::Acquire) {
                            next = probe();
                        }
                    }
                    *self.candidate.lock().unwrap() = next.map(Arc::new);
                }
                Job::Trigger(key, source) => {
                    match shell.request(key, source, Arc::downgrade(&self)) {
                        Ok(request) if request.is_current() => {
                            let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
                            let mut pending = self.pending.lock().unwrap();
                            *pending = Some((sequence, request));
                            if unsafe {
                                PostMessageW(self.host as _, OPEN_FILE_PREVIEW, sequence, 0)
                            } == 0
                            {
                                pending.take();
                                crate::platform_log::record(
                                    "preview_post_failed",
                                    None,
                                    std::io::Error::last_os_error().raw_os_error(),
                                );
                            }
                        }
                        Ok(_) => crate::platform_log::record("preview_origin_changed", None, None),
                        Err(stage) => crate::platform_log::record(stage, None, None),
                    }
                    refresh_if_active();
                }
                Job::Restore(request, index) => {
                    // Allow focus events from the closing preview to settle.
                    std::thread::sleep(Duration::from_millis(25));
                    shell.restore(&request, index);
                    refresh_if_active();
                }
            }
        }
    }
}
