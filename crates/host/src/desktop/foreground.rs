//! A user gesture permits at most one plugin window to request the foreground.
//! Clipboard destinations have their own independent window identity.
mod chord;
mod hint;
mod observe;
pub(crate) use chord::ChordOrigin;
pub(crate) use hint::{HintCommand, cancel_hint, connect_hint, install_hint, retire_hint};
pub(crate) use observe::sync_chord_history;

use super::interaction::Origin;
use observe::Stamp;
use std::{
    collections::BTreeMap,
    sync::{
        Arc, LazyLock, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, GetLastError, HANDLE, SetLastError, WAIT_TIMEOUT},
    System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    UI::WindowsAndMessaging::*,
};

type GrantError = (&'static str, Option<u32>);
type Grant = Result<u32, GrantError>;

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
    fn matches(self, hwnd: usize) -> bool {
        hwnd == self.hwnd
            && (hwnd == 0 || (self.thread != 0 && thread_pid(hwnd) == (self.thread, self.pid)))
    }

    pub(crate) fn still_foreground(self) -> bool {
        self.matches(front())
            && (!observe::installed()
                || observe::all_since(self.stamp, |event| event.hwnd == self.hwnd))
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

pub(crate) struct LaunchNotice {
    pub plugin: String,
    pub action_title: String,
    pub execution: String,
}

#[derive(Default)]
struct Stage {
    released: Option<Stamp>,
    expected: Option<(usize, u32)>,
    granted: Option<Grant>,
    outcome: Option<&'static str>,
    notice: Option<LaunchNotice>,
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
pub(crate) struct Source {
    entry: &'static str,
    previous: Previous,
    started: Stamp,
    surface: Arc<Origin>,
    hint_id: Option<usize>,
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
        hint_id: Option<usize>,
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
            surface,
            hint_id,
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
        Self::new("panel", previous, Stamp::now(), origin, None)
    }
    pub(crate) fn confirmation(previous: Previous, hwnd: usize) -> Arc<Self> {
        Self::new(
            "confirmation",
            previous,
            Stamp::now(),
            Origin::from_handle(hwnd),
            None,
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

    /// Called on WM_HOTKEY itself or on the wheel dispatcher, never inside the low-level hook.
    pub(crate) fn direct(
        entry: &'static str,
        plugin: &str,
        previous: Previous,
        host_page: bool,
    ) -> Arc<Self> {
        if host_page {
            // Host navigation needs only the originating foreground identity; no plugin launch hint or grant.
            return Self::new(
                entry,
                previous,
                previous.stamp,
                Origin::from_handle(0),
                None,
            );
        }
        let peers = PEERS.lock().unwrap();
        let peer = peers
            .get(plugin)
            .filter(|p| unsafe { WaitForSingleObject(p.1 as HANDLE, 0) == WAIT_TIMEOUT });
        let (hwnd, token) = if peer.is_none() {
            hint::candidate()
        } else {
            (0, None)
        };
        let source = Self::new(
            entry,
            previous,
            previous.stamp,
            Origin::from_handle(hwnd),
            token,
        );
        if !source.observable() {
            source.stage.lock().unwrap().granted = Some(Err(("unavailable", None)));
            return source;
        }
        if !previous.matches(front())
            || !observe::all_since(previous.stamp, |event| event.hwnd == previous.hwnd)
        {
            source.abandoned.store(true, Ordering::Release);
        } else if let Some(&(pid, _)) = peer {
            source.stage.lock().unwrap().granted = Some(allow(pid));
        } else {
            drop(peers);
            if let Err(e) = hint::show(&source) {
                source.stage.lock().unwrap().granted = Some(Err(e));
                source.hide_hint();
            }
        }
        source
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
    pub(crate) fn enroll(&self, plugin: &str, action_title: &str, execution: &str) {
        self.stage.lock().unwrap().notice = Some(LaunchNotice {
            plugin: plugin.to_owned(),
            action_title: action_title.to_owned(),
            execution: execution.to_owned(),
        });
        self.enrolled.store(true, Ordering::Release);
    }
    pub(crate) fn enrolled(&self) -> bool {
        self.enrolled.load(Ordering::Acquire)
    }
    pub(crate) fn cancel(&self) {
        self.abandoned.store(true, Ordering::Release);
        self.finish("cancelled", None);
    }
    // Until the first hint activation a direct source can still be on the original window.
    // After a sanctioned capture dismissal only that original window may regain foreground.
    fn focus_path(&self, s: &Stage, current: usize) -> (bool, bool) {
        let surface = self.surface.hwnd();
        let mut contact = if self.hint_id.is_none() && surface != 0 {
            Contact::Surface
        } else {
            Contact::Initial
        };
        let retained = observe::all_since(self.started, |e| {
            contact.accept(
                e.hwnd == self.previous.hwnd,
                e.hwnd == surface,
                s.expected == Some((e.hwnd, e.thread)),
                s.released.is_some_and(|start| e.follows(start)),
            )
        });
        let saw_target = contact == Contact::Target;
        let current_allowed = self.transient_zero(s, current)
            || contact.accept(
                self.previous.matches(current),
                surface != 0 && current == surface,
                s.expected.is_some_and(|(hwnd, _)| current == hwnd),
                s.released.is_some(),
            );
        (retained && current_allowed, saw_target)
    }
    fn lost(&self, s: &Stage, current: usize) -> bool {
        !self.focus_path(s, current).0
    }
    pub(crate) fn verified_target(&self, hwnd: u64) -> bool {
        let s = self.stage.lock().unwrap();
        let current = front();
        if self.abandoned.load(Ordering::Acquire)
            || !s
                .expected
                .is_some_and(|(target, _)| target == current && target == hwnd as usize)
        {
            return false;
        }
        let (retained, target_event) = self.focus_path(&s, current);
        retained && (target_event || (self.surface.hwnd() == 0 && self.previous.matches(current)))
    }
    pub(crate) fn cancelled(&self) -> bool {
        if self.abandoned.load(Ordering::Acquire) {
            return true;
        }
        let s = self.stage.lock().unwrap();
        if s.granted.is_some_and(|g| g.is_err()) {
            return false;
        }
        self.lost(&s, front())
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
            && (s.released.is_some() || s.expected.is_some() || self.hint_id.is_some())
    }
    pub(crate) fn transitioning(&self) -> bool {
        let s = self.stage.lock().unwrap();
        let current = front();
        self.transient_zero(&s, current)
            && !self.abandoned.load(Ordering::Acquire)
            && !self.lost(&s, current)
    }
    pub(crate) fn grant(&self, pid: u32, capture: bool) -> Result<(), GrantError> {
        let mut s = self.stage.lock().unwrap();
        if self.abandoned.load(Ordering::Acquire) || s.outcome.is_some() {
            return Err(("cancelled", None));
        }
        if !self.observable() {
            return Err(("unavailable", None));
        }
        if let Some(Err(error)) = s.granted {
            return Err(error);
        }
        if self.lost(&s, front()) {
            return Err(("cancelled", None));
        }
        let granted = *s.granted.get_or_insert_with(|| allow(pid));
        if granted? != pid {
            return Err(("unavailable", None));
        }
        if capture && self.surface.hwnd() != 0 && s.released.is_none() {
            s.released = Some(Stamp::now());
            drop(s);
            let _ = self.changed.try_send(());
            if let Some(id) = self.hint_id {
                hint::hide(id, false);
            } else if self.entry != "confirmation" {
                unsafe {
                    ShowWindowAsync(self.surface.hwnd() as _, SW_HIDE);
                }
            }
        }
        Ok(())
    }
    pub(crate) fn expected_foreground(&self) -> Option<u64> {
        let s = self.stage.lock().unwrap();
        let current = front();
        (!self.abandoned.load(Ordering::Acquire)
            && s.outcome.is_none()
            && !self.lost(&s, current)
            && !self.transient_zero(&s, current))
        .then_some(current as u64)
    }
    pub(crate) fn expect(&self, hwnd: u64) {
        self.stage.lock().unwrap().expected = Some((hwnd as usize, thread_pid(hwnd as usize).0));
    }
    pub(crate) fn finish(&self, status: &'static str, _code: Option<u32>) {
        let mut s = self.stage.lock().unwrap();
        if s.outcome.is_some() {
            return;
        }
        s.outcome = Some(status);
        let notify = !matches!(status, "activated" | "cancelled" | "legacy")
            && (self.entry != "panel" || s.released.is_some() || !self.surface.visible());
        let notice = s.notice.take();
        drop(s);
        self.hide_hint();
        let _ = self.changed.try_send(());
        if notify && let Some(notice) = notice {
            hint::notice(notice);
        }
        let _ = self.completed.try_send(status);
    }
    fn hide_hint(&self) {
        if let Some(id) = self.hint_id {
            hint::hide(id, true);
        }
    }
}
impl Drop for Source {
    fn drop(&mut self) {
        self.hide_hint();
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
