//! A user gesture permits at most one plugin window to request the foreground.
//! Clipboard destinations have their own independent window identity.
mod observe;
mod target;
mod topmost;
pub(super) use observe::Observer;
pub(crate) use observe::sync_chord_history;
pub(crate) use target::ForegroundTarget;

use super::{interaction::Origin, wheel::Relay};
use crate::platform_log::ForegroundTrace;
use observe::Stamp;
use std::{
    collections::BTreeMap,
    sync::{
        Arc, LazyLock, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, GetLastError, HANDLE, SetLastError, WAIT_TIMEOUT},
    System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    UI::WindowsAndMessaging::*,
};

type GrantError = (&'static str, Option<u32>);
type Grant = Result<u32, GrantError>;

// Reserved for a verified Explorer or desktop selection, not a saved shortcut.
pub(crate) const SHELL_SELECTION: &str = "shell_selection";

static PEERS: LazyLock<Mutex<BTreeMap<String, (u32, usize)>>> = LazyLock::new(Default::default);
pub(crate) struct Peer(String, usize);
impl Peer {
    pub(crate) fn register(plugin: &str, pid: u32, features: &[String]) -> Option<Self> {
        if !features
            .iter()
            .any(|f| f == lesportal_protocol::FOREGROUND_HANDOFF)
        {
            return None;
        }
        // Keep the process object alive across the PID check and foreground grant.
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            return None;
        }
        PEERS
            .lock()
            .unwrap()
            .insert(plugin.into(), (pid, handle as usize));
        Some(Self(plugin.into(), handle as usize))
    }
}
impl Drop for Peer {
    fn drop(&mut self) {
        let mut peers = PEERS.lock().unwrap();
        if peers.get(&self.0).is_some_and(|p| p.1 == self.1) {
            peers.remove(&self.0);
        }
        unsafe {
            CloseHandle(self.1 as HANDLE);
        }
    }
}

pub(crate) fn front() -> usize {
    unsafe { GetForegroundWindow() as usize }
}
fn thread_pid(hwnd: usize) -> (u32, u32) {
    let mut pid = 0;
    let thread = unsafe { GetWindowThreadProcessId(hwnd as _, &mut pid) };
    (thread, pid)
}
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Previous {
    hwnd: usize,
    thread: u32,
    pid: u32,
    stamp: Stamp,
}
impl Previous {
    pub(crate) fn current() -> Self {
        let stamp = Stamp::now();
        let hwnd = front();
        let (thread, pid) = thread_pid(hwnd);
        Self {
            hwnd,
            thread,
            pid,
            stamp,
        }
    }
    pub(crate) fn from_hwnd(hwnd: usize) -> Self {
        let (thread, pid) = thread_pid(hwnd);
        Self {
            hwnd,
            thread,
            pid,
            stamp: Stamp::now(),
        }
    }
    pub(super) fn from_now(self) -> Self {
        Self {
            stamp: Stamp::now(),
            ..self
        }
    }
    pub(super) fn matches(self, hwnd: usize) -> bool {
        hwnd == self.hwnd
            && (hwnd == 0 || (self.thread != 0 && thread_pid(hwnd) == (self.thread, self.pid)))
    }

    pub(crate) fn still_foreground(self) -> bool {
        self.matches(front())
            && (!observe::installed()
                || observe::all_since(self.stamp, |event| event.hwnd == self.hwnd))
    }

    // A toggle must not take the foreground away from the existing plugin.
    // A contended peer map is a reason to retain the ordinary hook route.
    pub(super) fn check_native_owner(self, plugin: &str) -> Result<(), &'static str> {
        if !self.external() {
            return Err("release_not_external");
        }
        let peers = PEERS.try_lock().map_err(|_| "peers_busy")?;
        if peers.get(plugin).is_some_and(|(pid, _)| *pid == self.pid) {
            return Err("already_owner");
        }
        Ok(())
    }

    pub(super) fn can_relay(self) -> bool {
        observe::observable(self.stamp) && self.still_foreground()
    }

    pub(super) fn external(self) -> bool {
        self.pid != 0 && self.pid != std::process::id()
    }

    pub(super) fn unobserved_host(self) -> bool {
        !observe::installed() && self.pid == std::process::id() && self.matches(front())
    }

    pub(super) fn local_panel_path(self, target: usize, allow_zero: bool) -> bool {
        let current = front();
        self.matches(self.hwnd)
            && (current == self.hwnd
                || (target != 0 && current == target)
                || (allow_zero && current == 0))
    }

    /// An entrance may pass through its tray owner, then the panel. Once the
    /// panel has acquired foreground, leaving it ends this invocation.
    pub(super) fn panel_path(
        self,
        tray_owner: usize,
        panel: usize,
        allow_zero: bool,
    ) -> Result<(), &'static str> {
        if !observe::observable(self.stamp) {
            return Err("observer");
        }
        let mut reached = false;
        let allowed = observe::all_since(self.stamp, |event| {
            if panel != 0 && event.hwnd == panel {
                reached = true;
                true
            } else {
                !reached && (event.hwnd == self.hwnd || event.hwnd == tray_owner)
            }
        });
        let current = front();
        if allowed
            && ((panel != 0 && current == panel)
                || (!reached
                    && (self.matches(current)
                        || (tray_owner != 0 && current == tray_owner)
                        || (allow_zero && current == 0))))
        {
            Ok(())
        } else {
            Err("cancelled")
        }
    }
}

struct LaunchNotice {
    plugin: String,
    execution: String,
}

#[derive(Default)]
struct Stage {
    released: Option<Stamp>,
    expected: Option<(usize, u32)>,
    pregrant_peer: Option<u32>,
    granted: Option<Grant>,
    outcome: Option<&'static str>,
    notice: Option<LaunchNotice>,
    panel_failure: Option<crate::library_ui::PanelFailure>,
    wheel_submitted: bool,
    relay: Option<Arc<Relay>>,
    wheel_verified: bool,
    recheck: Option<TransferRecheck>,
    trace: ForegroundTrace,
}
#[derive(Default)]
struct TransferRecheck {
    sampled_transfer: bool,
    sampled_target: bool,
    settle_until: Option<Instant>,
    // After the wheel retires only its already observed history is valid.
    last_wheel_event: Option<observe::Event>,
}

impl TransferRecheck {
    // At most one short wait (two poll intervals) within the Ready deadline.
    fn settling(&mut self) -> bool {
        let now = Instant::now();
        now < *self
            .settle_until
            .get_or_insert_with(|| now + Duration::from_millis(50))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Contact {
    Initial,
    Surface,
    Released,
    Target,
}
impl Contact {
    /// A foreground transition must belong to the ordered route of this invocation.
    /// The caller rejects the entire history at the first unrelated transition.
    fn accept(
        &mut self,
        is_previous: bool,
        is_surface: bool,
        is_target: bool,
        released: bool,
    ) -> bool {
        if is_target {
            *self = Self::Target;
            true
        } else if *self == Self::Target {
            false
        } else if is_surface && *self != Self::Released {
            *self = Self::Surface;
            true
        } else if is_previous && (released || *self == Self::Initial) {
            if released {
                *self = Self::Released;
            }
            true
        } else {
            false
        }
    }
}

// Only a cold direct invocation needs Esc before its own window takes focus.
// A weak reference cannot prolong the handoff or transfer it to a reused PID.
static COLD_START: Mutex<Weak<Source>> = Mutex::new(Weak::new());

/// Called by the keyboard hook. Never wait for the IPC worker here. The worker
/// observes the cancellation before dispatch, grant and activation confirmation.
pub(super) fn cancel_cold_start(time: u32) -> bool {
    let Some(source) = COLD_START.try_lock().ok().and_then(|s| s.upgrade()) else {
        return false;
    };
    let Ok(mut stage) = source.stage.try_lock() else {
        return false;
    };
    let previous = source.previous;
    if stage.outcome.is_some()
        || stage.granted.is_some_and(|grant| grant.is_err())
        || previous.hwnd == 0
        || !previous.matches(front())
        || !observe::unchanged_at_key(previous.stamp, previous.hwnd, time)
    {
        return false;
    }
    let cancelled = !source.abandoned.swap(true, Ordering::AcqRel);
    if cancelled {
        stage.trace.reason = "cold_start_dismissed";
    }
    cancelled
}

/// One observation for a decision. A zero HWND during a legitimate switch is
/// neither permission to proceed nor evidence that the user left.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Focus {
    Unavailable,
    Cancelled,
    Departed,
    Switching,
    WheelPending,
    SourcePending,
    Source(u64),
    AwaitingEvent,
    Verified,
}

impl Focus {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Unavailable => "observer_unavailable",
            Self::Cancelled => "cancelled",
            Self::Departed => "route_lost",
            Self::Switching => "transient_zero",
            Self::WheelPending => "wheel_pending",
            Self::SourcePending => "source_pending",
            Self::Source(_) => "source",
            Self::AwaitingEvent => "target_pending",
            Self::Verified => "target_verified",
        }
    }
    pub(crate) fn interruption(self) -> Option<&'static str> {
        match self {
            Self::Unavailable => Some("unavailable"),
            Self::Cancelled | Self::Departed => Some("cancelled"),
            _ => None,
        }
    }
}

pub(crate) struct Source {
    entry: &'static str,
    previous: Previous,
    started: Stamp,
    created: std::time::Instant,
    surface: Arc<Origin>,
    enrolled: AtomicBool,
    abandoned: AtomicBool,
    stage: Mutex<Stage>,
    completed: async_channel::Sender<&'static str>,
    pub(crate) completion: async_channel::Receiver<&'static str>,
    changed: async_channel::Sender<()>,
    release_or_finish: async_channel::Receiver<()>,
}
impl Source {
    fn new(
        entry: &'static str,
        previous: Previous,
        started: Stamp,
        surface: Arc<Origin>,
    ) -> Arc<Self> {
        let (completed, completion) = async_channel::bounded(1);
        let (changed, release_or_finish) = async_channel::bounded(1);
        let mut stage = Stage::default();
        if !observe::installed() {
            stage.granted = Some(Err(("unavailable", None)));
        }
        Arc::new(Self {
            entry,
            previous,
            started,
            created: std::time::Instant::now(),
            surface,
            enrolled: false.into(),
            abandoned: false.into(),
            stage: Mutex::new(stage),
            completed,
            completion,
            changed,
            release_or_finish,
        })
    }
    pub(crate) fn panel(previous: Previous, origin: Arc<Origin>) -> Arc<Self> {
        Self::new("panel", previous, Stamp::now(), origin)
    }
    pub(crate) fn confirmation(previous: Previous, hwnd: usize) -> Arc<Self> {
        Self::new(
            "confirmation",
            previous,
            Stamp::now(),
            Origin::from_handle(hwnd),
        )
    }
    pub(crate) fn done(&self) -> bool {
        self.stage.lock().unwrap().outcome.is_some()
    }
    pub(crate) fn observable(&self) -> bool {
        observe::observable(self.started)
    }
    pub(crate) async fn wait_for_release_or_finish(&self) {
        if !self.released() && !self.done() {
            let _ = self.release_or_finish.recv().await;
        }
    }

    /// Called on WM_HOTKEY, a verified preview dispatch or the wheel dispatcher,
    /// never inside the low-level hook.
    pub(crate) fn direct(
        entry: &'static str,
        plugin: &str,
        previous: Previous,
        host_page: bool,
    ) -> Arc<Self> {
        let source = Self::new(entry, previous, previous.stamp, Origin::from_handle(0));
        if host_page {
            return source;
        }
        let peers = PEERS.lock().unwrap();
        let peer = peers
            .get(plugin)
            .filter(|p| unsafe { WaitForSingleObject(p.1 as HANDLE, 0) == WAIT_TIMEOUT });
        if !source.observable() {
            let mut stage = source.stage.lock().unwrap();
            stage.trace.reason = "observer_unavailable";
            stage.granted = Some(Err(("unavailable", None)));
            drop(stage);
            return source;
        }
        if !previous.matches(front())
            || !observe::all_since(previous.stamp, |event| event.hwnd == previous.hwnd)
        {
            source.stage.lock().unwrap().trace.reason = "original_changed";
            source.abandoned.store(true, Ordering::Release);
        } else if let Some(&(pid, _)) = peer {
            // A peer that owns the input window already has the foreground.
            // Defer its decision until we have a verified target HWND.
            let mut stage = source.stage.lock().unwrap();
            stage.pregrant_peer = Some(pid);
            if previous.pid != pid {
                let grant = allow(pid);
                stage.trace.pregrant = if grant.is_ok() { "granted" } else { "denied" };
                stage.trace.pregrant_code = grant.err().and_then(|(_, code)| code);
                stage.granted = Some(grant);
            }
        } else {
            drop(peers);
            source.watch_cold_start();
        }
        source
    }

    fn watch_cold_start(self: &Arc<Self>) {
        // Keep one cancellation owner, as with the desktop interaction lease.
        let mut pending = COLD_START.lock().unwrap();
        if pending
            .upgrade()
            .is_some_and(|s| !s.done() && !s.cancelled())
        {
            let mut stage = self.stage.lock().unwrap();
            stage.trace.reason = "cold_start_busy";
            stage.granted = Some(Err(("unavailable", None)));
        } else {
            *pending = Arc::downgrade(self);
        }
    }

    // The native release may already have moved foreground to this wheel.
    // Replay from the original stamp, accepting only this gesture's published
    // canvas. Do not pregrant a PID before Ready verifies the peer window.
    pub(super) fn native_wheel(previous: Previous, relay: Arc<Relay>) -> Arc<Self> {
        let source = Self::new("wheel", previous, previous.stamp, Origin::from_handle(0));
        let mut s = source.stage.lock().unwrap();
        s.trace.wheel = "reserved";
        s.trace.native_release = if let Some(claim) = relay.native.get() {
            s.trace.release_to_claim_us = Some(claim.elapsed_us);
            s.trace.wheel_no_activate = claim.style;
            s.trace.wheel_input_tick = claim.tick;
            s.trace.wheel_input_link = claim.input_link;
            s.trace.wheel_keyboard = claim.keyboard;
            s.trace.wheel_focus.sampled = claim.sampled;
            s.recheck = Some(TransferRecheck {
                sampled_transfer: claim.sampled,
                ..Default::default()
            });
            if relay.defer_for_selection {
                "matched_deferred"
            } else {
                "matched"
            }
        } else if relay.retired.get().is_some() {
            "stale"
        } else {
            "unmatched"
        };
        crate::performance::foreground_event("native_release", s.trace.native_release);
        crate::performance::foreground_event("wheel_route", "reserved");
        s.relay = Some(relay);
        drop(s);
        source
    }

    pub(super) fn reserve_wheel(&self, relay: Arc<Relay>) {
        let mut s = self.stage.lock().unwrap();
        let result = match s.granted {
            Some(Ok(_)) => "pregranted",
            None if s.pregrant_peer == Some(self.previous.pid) => "already_owner",
            Some(Err(("denied", Some(windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED))))
            | None
                if !self.abandoned.load(Ordering::Acquire) =>
            {
                s.relay = Some(relay);
                "reserved"
            }
            _ => "unavailable",
        };
        s.trace.native_release = "hook";
        s.trace.wheel = result;
        crate::performance::foreground_event("wheel_route", result);
    }

    pub(crate) fn origin_window(&self) -> Previous {
        self.previous
    }

    pub(crate) fn entry(&self) -> &'static str {
        self.entry
    }
    pub(crate) fn surface(&self) -> Weak<Origin> {
        if self.surface.hwnd() == 0 {
            Weak::new()
        } else {
            Arc::downgrade(&self.surface)
        }
    }
    pub(crate) fn trace(&self, update: impl FnOnce(&mut ForegroundTrace)) {
        update(&mut self.stage.lock().unwrap().trace);
    }

    pub(crate) fn enroll(self: &Arc<Self>, plugin: &str, execution: &str) {
        let mut s = self.stage.lock().unwrap();
        s.notice = Some(LaunchNotice {
            plugin: plugin.to_owned(),
            execution: execution.to_owned(),
        });
        let native = s.relay.as_ref().is_some_and(|r| r.native.get().is_some());
        drop(s);
        if native {
            // Native release didn't take the direct pregrant path. Bind an
            // existing peer or retain cold-start Esc before spawning it.
            let pid = PEERS
                .lock()
                .unwrap()
                .get(plugin)
                .filter(|p| unsafe { WaitForSingleObject(p.1 as HANDLE, 0) == WAIT_TIMEOUT })
                .map(|p| p.0);
            if let Some(pid) = pid {
                self.stage.lock().unwrap().pregrant_peer = Some(pid);
            } else {
                self.watch_cold_start();
            }
        }
        self.enrolled.store(true, Ordering::Release);
    }
    pub(crate) fn enrolled(&self) -> bool {
        self.enrolled.load(Ordering::Acquire)
    }
    pub(crate) fn cancel(&self, stage: &'static str) {
        self.abandoned.store(true, Ordering::Release);
        self.finish(stage, "cancelled", None);
    }
    // Direct calls start at the original window. Panels and confirmations
    // may return there only after the Host has released their surface.
    fn focus_path(&self, s: &mut Stage, current: usize) -> (Option<&'static str>, Contact) {
        let wheel = s.relay.as_ref().and_then(|r| r.hwnd.get().copied());
        let surface = wheel.unwrap_or_else(|| self.surface.hwnd());
        // Unlike a panel, an intermediate wheel starts at the actual source.
        let mut contact = if self.surface.hwnd() != 0 {
            Contact::Surface
        } else {
            Contact::Initial
        };
        let mut deviation = "history_unavailable";
        s.trace.history = "none";
        let retained = observe::all_since(self.started, |e| {
            let previous = e.hwnd == self.previous.hwnd;
            let target = s.expected == Some((e.hwnd, e.thread));
            let live_wheel = wheel == Some(e.hwnd);
            let past_wheel = s
                .recheck
                .as_ref()
                .and_then(|r| r.last_wheel_event)
                .is_some_and(|last| last.covers(e));
            let on_surface = e.hwnd == surface || past_wheel;
            s.trace.history = if target {
                s.trace.target_focus.event = true;
                "target"
            } else if live_wheel || past_wheel {
                s.trace.wheel_focus.event = true;
                "wheel"
            } else if previous {
                "source"
            } else if on_surface {
                "surface"
            } else {
                "other"
            };
            let allowed = contact.accept(
                previous,
                on_surface,
                target,
                s.released.is_some_and(|start| e.follows(start)),
            );
            if !allowed {
                deviation = if previous {
                    "history_source"
                } else if on_surface {
                    "history_surface"
                } else if s.expected.is_some_and(|(hwnd, _)| hwnd == e.hwnd) {
                    "history_target_thread"
                } else {
                    "history_other"
                };
            } else if live_wheel && let Some(review) = &mut s.recheck {
                review.last_wheel_event = Some(e);
            }
            allowed
        });
        let observed = contact;
        let same = self.previous.matches(current);
        let target = s.expected.is_some_and(|(hwnd, _)| current == hwnd);
        let on_wheel = wheel == Some(current);
        s.trace.sample = if current == 0 {
            "none"
        } else if target {
            s.trace.target_focus.sampled = true;
            "target"
        } else if on_wheel {
            s.trace.wheel_focus.sampled = true;
            "wheel"
        } else if current == self.previous.hwnd {
            s.trace.source_identity = if same { "matched" } else { "changed" };
            "source"
        } else if current == surface {
            "surface"
        } else {
            "other"
        };
        let current_allowed = self.transient_zero(s, current)
            || contact.accept(
                same,
                surface != 0 && current == surface,
                target,
                s.released.is_some(),
            );
        if !retained {
            return (Some(deviation), observed);
        }
        if current != 0
            && current == self.previous.hwnd
            && !same
            && (!current_allowed || s.recheck.is_some())
        {
            return (Some("current_source_identity"), observed);
        }
        if let Some(review) = &mut s.recheck {
            // WinEvent can precede the actual switch. Never ignore an explicit
            // detour above, or a return after observing a real transfer.
            if same && review.sampled_transfer {
                return (Some("source_returned"), observed);
            }
            if on_wheel && review.sampled_target {
                return (Some("wheel_returned"), observed);
            }
            review.sampled_transfer |= target || on_wheel;
            review.sampled_target |= target;
            if on_wheel && s.wheel_verified && observed == Contact::Target {
                s.trace.divergence = "wheel_after_target";
                return (None, observed);
            }
            if same && matches!(observed, Contact::Surface | Contact::Target) {
                s.trace.divergence = if observed == Contact::Target {
                    "source_after_target"
                } else {
                    "source_after_wheel"
                };
                return (None, observed);
            }
        }
        let loss = (!current_allowed).then_some(if current == 0 {
            "current_none"
        } else if current == self.previous.hwnd {
            "current_source"
        } else if current == surface {
            "current_surface"
        } else {
            "current_other"
        });
        (loss, observed)
    }
    fn lost(&self, s: &mut Stage, current: usize) -> bool {
        if s.relay.as_ref().is_some_and(|r| !r.live()) {
            s.trace.route = "wheel_inactive";
            return true;
        }
        let (loss, _) = self.focus_path(s, current);
        s.trace.route = loss.unwrap_or_default();
        loss.is_some()
    }
    pub(crate) fn focus(&self) -> Focus {
        let mut s = self.stage.lock().unwrap();
        let focus = self.classify(&mut s);
        s.trace.focus = focus.label();
        focus
    }

    fn classify(&self, s: &mut Stage) -> Focus {
        if !self.observable() {
            return Focus::Unavailable;
        }
        if self.abandoned.load(Ordering::Acquire) || s.outcome.is_some() {
            return Focus::Cancelled;
        }
        let before = observe::sequence();
        let current = front();
        let (loss, observed) = self.focus_path(s, current);
        let changed = observe::sequence() != before;
        if changed {
            s.trace.event_race = "during_sample";
        }
        s.trace.route = loss.unwrap_or_default();
        if s.relay.as_ref().is_some_and(|relay| !relay.live()) {
            return Focus::Cancelled;
        }
        if loss.is_some() {
            return Focus::Departed;
        }
        if changed && s.recheck.is_some() {
            // Do not verify or issue a request from two different snapshots.
            return Focus::SourcePending;
        }
        if let Some(relay) = &s.relay {
            if s.expected.is_some() && !s.wheel_verified {
                match relay.result.get().map(|claim| {
                    s.trace.claim = claim.label;
                    s.trace.claim_code = claim.code;
                    claim.requested
                }) {
                    None => return Focus::WheelPending,
                    Some(false) if self.previous.matches(current) => {
                        if relay.hwnd.get().is_some()
                            && s.recheck.as_mut().is_some_and(TransferRecheck::settling)
                        {
                            return Focus::SourcePending;
                        }
                        // Windows refused the intermediate step. Preserve the old
                        // single direct attempt only on the unchanged original path.
                        s.relay.take();
                        s.trace.verify = "original";
                        crate::performance::foreground_event("wheel_verify", "original");
                    }
                    Some(_)
                        if relay.hwnd.get() == Some(&current) && observed == Contact::Surface =>
                    {
                        s.wheel_verified = true;
                        s.trace.verify = "verified";
                        // A denied pregrant predates the Host owning the foreground.
                        // Only a verified transfer permits a fresh grant to the same peer.
                        s.granted = None;
                        crate::performance::foreground_event("wheel_verify", "verified");
                    }
                    Some(_) if observed == Contact::Target => {}
                    Some(_) if current != 0 => return Focus::WheelPending,
                    _ => {}
                }
            }
        }
        if observed == Contact::Target
            && s.wheel_verified
            && s.relay
                .as_ref()
                .is_some_and(|r| r.hwnd.get() == Some(&current))
        {
            return Focus::SourcePending;
        }
        if observed == Contact::Target
            && current == self.previous.hwnd
            && let Some(review) = &mut s.recheck
            && (s.relay.is_some() || review.settling())
        {
            Focus::SourcePending
        } else if self.transient_zero(s, current) {
            Focus::Switching
        } else if s.expected.is_some_and(|(target, _)| target == current) {
            if observed == Contact::Target
                || (self.surface.hwnd() == 0 && self.previous.matches(current))
            {
                Focus::Verified
            } else {
                Focus::AwaitingEvent
            }
        } else {
            Focus::Source(current as u64)
        }
    }
    pub(crate) fn cancelled(&self) -> bool {
        if self.abandoned.load(Ordering::Acquire) {
            return true;
        }
        let mut s = self.stage.lock().unwrap();
        if s.granted.is_some_and(|g| g.is_err()) && !self.observable() {
            return false;
        }
        self.lost(&mut s, front())
    }
    pub(crate) fn pregrant_failure(&self, pid: u32) -> Option<GrantError> {
        let mut s = self.stage.lock().unwrap();
        if s.pregrant_peer.is_some_and(|peer| peer != pid) {
            s.trace.reason = "peer_changed";
            return Some(("unavailable", None));
        }
        s.granted.and_then(Result::err)
    }
    pub(crate) fn released(&self) -> bool {
        self.stage.lock().unwrap().released.is_some()
    }
    pub(crate) fn expected_target(&self) -> bool {
        self.stage
            .lock()
            .unwrap()
            .expected
            .is_some_and(|(hwnd, _)| front() == hwnd)
    }
    fn transient_zero(&self, s: &Stage, current: usize) -> bool {
        current == 0
            && self.previous.hwnd != 0
            && (s.released.is_some() || s.expected.is_some() || s.recheck.is_some())
    }
    pub(crate) fn transitioning(&self) -> bool {
        let mut s = self.stage.lock().unwrap();
        let current = front();
        self.transient_zero(&s, current)
            && !self.abandoned.load(Ordering::Acquire)
            && !self.lost(&mut s, current)
    }
    pub(crate) fn grant(&self, pid: u32, capture: bool) -> Result<(), GrantError> {
        let mut s = self.stage.lock().unwrap();
        if self.abandoned.load(Ordering::Acquire) || s.outcome.is_some() {
            return Err(("cancelled", None));
        }
        if !self.observable() {
            return Err(("unavailable", None));
        }
        if self.lost(&mut s, front()) {
            return Err(("cancelled", None));
        }
        let granted = *s.granted.get_or_insert_with(|| allow(pid));
        if granted? != pid {
            s.trace.reason = "peer_changed";
            return Err(("unavailable", None));
        }
        if capture && self.surface.hwnd() != 0 && s.released.is_none() {
            s.released = Some(Stamp::now());
            drop(s);
            let _ = self.changed.try_send(());
            if self.entry != "confirmation" {
                unsafe {
                    ShowWindowAsync(self.surface.hwnd() as _, SW_HIDE);
                }
            }
        }
        Ok(())
    }
    pub(crate) fn expect(&self, hwnd: u64, normal: bool, until: Instant) -> bool {
        let mut s = self.stage.lock().unwrap();
        let (thread, owner) = thread_pid(hwnd as usize);
        s.trace.phase = "prepared";
        s.expected = Some((hwnd as usize, thread));
        // WinEvent can lead the actual foreground switch even when a wheel
        // action proceeds directly (including an already granted peer).
        let eligible =
            normal && matches!(self.entry, "wheel" | SHELL_SELECTION) && self.previous.pid != owner;
        let already_target = eligible && front() == hwnd as usize;
        if eligible && self.previous.external() {
            let review = s.recheck.get_or_insert_with(TransferRecheck::default);
            review.sampled_target |= already_target;
            review.sampled_transfer |= already_target;
            s.trace.target_focus.sampled |= already_target;
        }
        if !eligible {
            s.recheck = None;
        }
        if let Some(relay) = &s.relay {
            if relay.native.get().is_some() && Instant::now() >= relay.until {
                s.trace.reason = "native_ready_timeout";
                self.abandoned.store(true, Ordering::Release);
            } else if !eligible || already_target {
                s.relay.take();
            } else if relay.live() && std::time::Instant::now() >= relay.until {
                s.relay.take();
                s.trace.claim = "reservation_expired";
                crate::performance::foreground_event("wheel_claim", "reservation_expired");
            } else if !self.observable()
                || self.abandoned.load(Ordering::Acquire)
                || !relay.request(hwnd as usize, until)
            {
                self.abandoned.store(true, Ordering::Release);
                s.trace.claim = "expired";
                if s.trace.reason.is_empty() {
                    s.trace.reason = "relay_not_dispatched";
                }
                crate::performance::foreground_event("wheel_claim", "expired");
            }
        }
        s.recheck.is_some()
    }
    pub(super) fn wheel_submission_cancelled(&self) -> bool {
        let mut s = self.stage.lock().unwrap();
        self.abandoned.load(Ordering::Acquire)
            || s.outcome == Some("cancelled")
            || self.lost(&mut s, front())
    }
    // Launch can drop before the manager replies, even for a rejected submission.
    // Only a submitted action owns an activation notice. Whichever event arrives
    // second takes it under the same lock, including an immediate IPC failure.
    pub(super) fn wheel_submitted(&self) {
        let mut s = self.stage.lock().unwrap();
        s.wheel_submitted = true;
        let Some(status) = s.outcome else {
            return;
        };
        let notice = s.notice.take();
        drop(s);
        Self::report_failure(status, notice);
    }

    pub(crate) fn pending_panel_failure(&self, id: &str) -> bool {
        self.stage
            .lock()
            .unwrap()
            .panel_failure
            .as_ref()
            .is_some_and(|n| n.execution == id)
    }

    pub(crate) fn take_panel_failure(&self) -> Option<crate::library_ui::PanelFailure> {
        self.stage.lock().unwrap().panel_failure.take()
    }

    pub(crate) fn finish(&self, stage: &'static str, status: &'static str, code: Option<u32>) {
        let mut s = self.stage.lock().unwrap();
        if s.outcome.is_some() {
            return;
        }
        s.outcome = Some(status);
        // Snapshot the winning decision before cleanup can retire the wheel
        // or consume the notice. No extra foreground read for diagnostics.
        let diagnostic = (!matches!(status, "activated" | "legacy")).then(|| {
            let mut trace = std::mem::take(&mut s.trace);
            if let Some(relay) = &s.relay {
                if let Some(claim) = relay.result.get() {
                    trace.claim = claim.label;
                    trace.claim_code = claim.code;
                }
                if let Some(&reason) = relay.retired.get() {
                    trace.retired = reason;
                } else if trace.focus == "cancelled" && trace.reason.is_empty() {
                    trace.reason = "wheel_inactive";
                }
            }
            (trace, s.notice.as_ref().map(|n| n.execution.clone()))
        });
        if let Some(relay) = s.relay.take() {
            relay.close();
        }
        let inline = self.entry == "panel" && s.released.is_none() && self.surface.visible();
        let notice = if inline && !matches!(status, "activated" | "cancelled" | "legacy") {
            s.panel_failure = s
                .notice
                .take()
                .map(|n| crate::library_ui::PanelFailure::new(n.plugin, n.execution));
            None
        } else if self.entry == "wheel" && !s.wheel_submitted {
            None
        } else {
            s.notice.take()
        };
        drop(s);
        let _ = self.changed.try_send(());
        let _ = self.completed.try_send(status);
        if let Some((trace, execution)) = diagnostic {
            trace.record(
                self.entry,
                stage,
                status,
                execution.as_deref(),
                code,
                self.created.elapsed(),
            );
        }
        Self::report_failure(status, notice);
    }
    fn report_failure(status: &'static str, notice: Option<LaunchNotice>) {
        if !matches!(status, "activated" | "cancelled" | "legacy")
            && let Some(notice) = notice
        {
            crate::library_ui::report_launch_failure(&notice.plugin, &notice.execution);
        }
    }
}
fn allow(pid: u32) -> Grant {
    unsafe {
        SetLastError(0);
    }
    if unsafe { AllowSetForegroundWindow(pid) } != 0 {
        Ok(pid)
    } else {
        let code = unsafe { GetLastError() };
        Err(("denied", (code != 0).then_some(code)))
    }
}

#[cfg(test)]
mod tests {
    use super::Contact;

    #[test]
    fn returning_to_original_after_detour_invalidates_launch() {
        let mut contact = Contact::Initial;
        assert!(![11, 22, 11, 33].into_iter().all(|window| contact.accept(
            window == 11,
            false,
            window == 33,
            false
        )));
    }

    #[test]
    fn capture_returns_to_source_only_after_its_surface_retires() {
        let mut contact = Contact::Surface;
        assert!(!contact.accept(true, false, false, false));
        assert!(contact.accept(true, false, false, true));
        assert!(!contact.accept(false, true, false, true));
        assert!(contact.accept(false, false, true, true));
        assert!(!contact.accept(true, false, false, true));
    }
}
