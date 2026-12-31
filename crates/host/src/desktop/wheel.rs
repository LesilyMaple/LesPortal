mod bridge;
mod diagnostics;
pub(super) mod elevated;
pub(super) mod geometry;
mod input;
mod overlay;
mod performance;
mod renderer;
mod replay;
mod shell;
pub(super) mod target;
mod timing;

use super::{TargetContext, WheelFailure, WheelNotice, blacklist, context, selection::Stamp};
use crate::{
    catalog::wheel::{WheelBinding, WheelLayout, WheelSlot},
    library::{
        Command, CommandSender, ContextFields, LibraryState, PanelReceipt, SelectionTrigger,
        WheelCommand, WheelTrigger,
    },
    wheel_icons::{self, NativeIcon},
};
use geometry::{CancelInput, CancelKey, Geometry, Phase, Point, Release, after, scroll_source};
use lesportal_ui::{Appearance, zh};
use renderer::{Reply, Request};
use shell::ShellCheck;
use shell::{ShellMonitor, ShellState};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::PathBuf,
    ptr::{null, null_mut},
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    System::{
        LibraryLoader::GetModuleHandleW, SystemInformation::GetTickCount,
        Threading::GetCurrentThreadId,
    },
    UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const OPEN: u32 = WM_APP + 71;
const HIDE: u32 = WM_APP + 72;
const PREWARM: u32 = WM_APP + 77;
pub(super) const RETIRE: u32 = WM_APP + 78;
const BLACKLIST_CHANGED: u32 = WM_APP + 79;
const HELPER_CONFIG: u32 = WM_APP + 80;
const HELPER_EVENT: u32 = WM_APP + 81;

// A brief visit to a blocked foreground must invalidate work already queued
// on the input, paint, replay and submission threads, even after switching back.
static BLOCKED_GENERATION: AtomicUsize = AtomicUsize::new(0);

struct Inputs {
    layout: Arc<WheelLayout>,
    enabled: bool,
    elevated: bool,
    skip_injected: bool,
    threshold: Option<u16>,
    selection_sources: Arc<BTreeSet<String>>,
    needs_foreground_target: bool,
    sources: Arc<BTreeMap<String, Arc<Source>>>,
    colors: overlay::Colors,
    appearance: Appearance,
}
type Latest = Arc<Mutex<Option<Arc<Inputs>>>>;
type Notices = async_channel::Sender<WheelNotice>;

pub(super) struct Driver {
    latest: Latest,
    thread_id: u32,
    stopping: Arc<AtomicBool>,
    hooks_closed: mpsc::Receiver<()>,
}
impl Driver {
    pub fn start(
        tray_owner: usize,
        commands: CommandSender,
        notices: Notices,
        platform_dir: PathBuf,
    ) -> Result<Self, String> {
        let latest = Latest::default();
        let (ready, rx) = mpsc::sync_channel(1);
        let input = latest.clone();
        let stopping = Arc::new(AtomicBool::new(false));
        let stop_worker = stopping.clone();
        let (closed, hooks_closed) = mpsc::channel();
        std::thread::Builder::new()
            .name("lesportal-wheel".into())
            .spawn(move || {
                if let Err(e) = run(
                    tray_owner,
                    input,
                    commands,
                    notices,
                    platform_dir,
                    &ready,
                    stop_worker,
                    closed,
                ) {
                    let _ = ready.try_send(Err(e));
                }
            })
            .map_err(|e| e.to_string())?;
        let thread_id = rx.recv().map_err(|e| e.to_string())??;
        Ok(Self {
            latest,
            thread_id,
            stopping,
            hooks_closed,
        })
    }
    pub(super) fn needs_selection(&self) -> bool {
        self.latest.lock().is_ok_and(|latest| {
            latest
                .as_ref()
                .is_some_and(|inputs| inputs.enabled && !inputs.selection_sources.is_empty())
        })
    }

    pub(super) fn blacklist_changed(&self, entered: bool) {
        if entered {
            BLOCKED_GENERATION.fetch_add(1, Ordering::Release);
            // Retire queued native pairs without dropping UP for an admitted DOWN.
            replay::note_input_activity();
        }
        unsafe { PostThreadMessageW(self.thread_id, BLACKLIST_CHANGED, 0, 0) };
    }

    pub fn update(
        &self,
        state: &LibraryState,
        catalog_changed: bool,
        theme: &gpui_kit::component::Theme,
    ) {
        // Slot bindings change with the catalog, not with each mouse press.
        let previous = self.latest.lock().ok().and_then(|latest| latest.clone());
        let (sources, selection_sources) = previous
            .as_ref()
            .filter(|old| Arc::ptr_eq(&old.layout, &state.wheel) && !catalog_changed)
            .map(|old| (old.sources.clone(), old.selection_sources.clone()))
            .unwrap_or_else(|| {
                let mut slots = BTreeMap::new();
                let mut selection_sources = BTreeSet::new();
                let mut icons = BTreeMap::new();
                for (source, bindings) in &state.wheel.slots {
                    let mut source_slots = BTreeMap::new();
                    for &index in bindings.keys() {
                        let Some(saved) = state.wheel.effective_slot(source, index) else {
                            continue;
                        };
                        let slot = Slot::new(state, saved, &mut icons);
                        if slot.fields.needs_selection() {
                            selection_sources.insert(source.clone());
                        }
                        source_slots.insert(index, Arc::new(slot));
                    }
                    slots.insert(source.clone(), source_slots);
                }
                // Resolve inheritance at publication time. A gesture and its cached
                // image always use the same immutable set of effective slots.
                let mut sources = BTreeMap::new();
                slots.entry(String::new()).or_default();
                for name in slots.keys() {
                    if !name.is_empty() && state.wheel.slots[name].is_empty() {
                        continue;
                    }
                    let old = previous.as_ref().and_then(|p| p.sources.get(name));
                    let source = Source::new(&state.wheel, &slots, name, old);
                    sources.insert(name.clone(), Arc::new(source));
                }
                (Arc::new(sources), Arc::new(selection_sources))
            });
        let inputs = Arc::new(Inputs {
            needs_foreground_target: sources.values().any(|source| {
                source
                    .slots
                    .iter()
                    .flatten()
                    .any(|s| s.fields.foreground_target)
            }),
            sources,
            layout: state.wheel.clone(),
            enabled: state.writable && !state.activity.closing,
            elevated: state.activity.desktop.elevated_wheel,
            skip_injected: state.activity.desktop.wheel_skip_injected,
            threshold: state.activity.desktop.wheel_threshold,
            selection_sources,
            colors: overlay::Colors::from_theme(theme),
            appearance: Appearance::current(),
        });
        if let Ok(mut latest) = self.latest.lock() {
            let changed = latest.as_ref().is_some_and(|i| i.enabled && i.elevated)
                != (inputs.enabled && inputs.elevated);
            let prepare = inputs.enabled
                && latest.as_ref().is_none_or(|old| {
                    !old.enabled
                        || old.appearance != inputs.appearance
                        || old.colors != inputs.colors
                        || !Arc::ptr_eq(&old.sources, &inputs.sources)
                });
            let previous = latest.replace(inputs);
            drop(latest);
            drop(previous);
            if changed {
                unsafe { PostThreadMessageW(self.thread_id, HELPER_CONFIG, 0, 0) };
            }
            if prepare {
                unsafe { PostThreadMessageW(self.thread_id, PREWARM, 0, 0) };
            }
        }
    }
}
impl Drop for Driver {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        unsafe {
            PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0);
        }
        pump_sent_until(|| !matches!(self.hooks_closed.try_recv(), Err(mpsc::TryRecvError::Empty)));
    }
}

// Both the hook and an original target window can receive synchronous calls
// during shutdown. Service sent messages without dispatching new UI commands.
fn pump_sent_until(finished: impl Fn() -> bool) {
    while !finished() {
        unsafe {
            MsgWaitForMultipleObjectsEx(0, null(), 8, QS_SENDMESSAGE, MWMO_INPUTAVAILABLE);
            PeekMessageW(
                &mut MSG::default(),
                null_mut(),
                0,
                0,
                PM_NOREMOVE | PM_QS_SENDMESSAGE,
            );
        }
    }
}

// Bound the native message match independently of plugin startup.
const RELEASE_TIMEOUT: Duration = Duration::from_millis(100);

pub(super) struct NativeClaim {
    pub(super) elapsed_us: u64,
    pub(super) style: &'static str,
    pub(super) tick: &'static str,
    pub(super) input_link: &'static str,
    pub(super) sampled: bool,
    pub(super) keyboard: &'static str,
}

/// A reservation belongs to one visible gesture, never to the reusable HWND.
/// The hook only posts requests. Activation runs on the owning renderer thread.
pub(super) struct Relay {
    id: usize,
    pub(super) defer_for_selection: bool,
    translation: bool,
    pointer: Arc<renderer::Pointer>,
    render: Weak<bridge::Sender<Request>>,
    previous: super::foreground::Previous,
    pub(super) until: Instant,
    closed: AtomicBool,
    target: OnceLock<usize>,
    pub(super) hwnd: OnceLock<usize>,
    pub(super) result: OnceLock<Claim>,
    pub(super) native: OnceLock<NativeClaim>,
    pub(super) retired: OnceLock<&'static str>,
}

pub(super) struct Claim {
    pub(super) requested: bool,
    pub(super) label: &'static str,
    pub(super) code: Option<u32>,
}

impl Relay {
    fn claimed(&self, requested: bool, label: &'static str, code: Option<u32>) {
        let _ = self.result.set(Claim {
            requested,
            label,
            code,
        });
        crate::performance::foreground_event("wheel_claim", label);
    }

    fn reserve(
        driver: &mut DriverState,
        g: &Gesture,
        previous: super::foreground::Previous,
        pick: &Slot,
    ) -> Arc<Self> {
        let relay = Arc::new(Self {
            id: g.id,
            defer_for_selection: pick.fields.needs_selection(),
            translation: pick.native_release
                && pick.fields.selection
                && pick.binding.target.plugin == lesportal_protocol::TRANSLATION_PLUGIN
                && pick.binding.target.action == "translation.open",
            pointer: g.pointer.clone(),
            render: Arc::downgrade(&driver.render),
            previous,
            until: Instant::now() + Duration::from_millis(750),
            closed: false.into(),
            target: OnceLock::new(),
            hwnd: OnceLock::new(),
            result: OnceLock::new(),
            native: OnceLock::new(),
            retired: OnceLock::new(),
        });
        driver.relay = Arc::downgrade(&relay);
        relay
    }

    pub(super) fn live(&self) -> bool {
        self.pointer.current()
    }

    fn claim_after_selection(self: &Arc<Self>) -> bool {
        let (done, receipt) = mpsc::sync_channel(1);
        self.live()
            && Instant::now() < self.until
            && self.render.upgrade().is_some_and(|render| {
                render.send(Request::AfterSelection(Arc::downgrade(self), done))
            })
            && receipt
                .recv_timeout(self.until.saturating_duration_since(Instant::now()))
                .is_ok()
            && self.native.get().is_some()
            && self.live()
    }

    pub(super) fn request(self: &Arc<Self>, target: usize, until: Instant) -> bool {
        self.live()
            && self.target.set(target).is_ok()
            && self
                .render
                .upgrade()
                .is_some_and(|render| render.send(Request::Claim(Arc::downgrade(self), until)))
    }

    pub(super) fn close(&self) {
        self.retire("wheel_released");
    }

    fn retire(&self, reason: &'static str) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        let _ = self.retired.set(reason);
        self.pointer.cancel();
        if let Some(render) = self.render.upgrade() {
            render.send(Request::Hide(self.id));
        }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.close();
    }
}

struct Dispatch {
    native: Option<mpsc::Receiver<()>>,
    wheel_input: crate::platform_log::WheelInput,
    relay: Option<Arc<Relay>>,
    target: Arc<target::Target>,
    foreground: Option<super::foreground::Previous>,
    trigger: WheelTrigger,
    shell_check: ShellCheck,
    context: TargetContext,
    selection: context::SelectionPlan,
    selected_at: Instant,
}

impl Dispatch {
    fn resolve(
        self,
        commands: &CommandSender,
    ) -> Result<(WheelTrigger, TargetContext), (WheelFailure, &'static str)> {
        if !self.shell_check.allowed() || self.target.blacklisted_during(self.relay.as_deref()) {
            return Err((
                WheelFailure::TargetBlocked,
                zh!("wheel.runtime.targetBlocked"),
            ));
        }
        if !self.selection.requested() {
            return Ok((self.trigger, self.context));
        }
        let (ready, response) = mpsc::sync_channel(1);
        TargetContext::read_pinned(
            self.context,
            self.selection,
            self.selected_at,
            context::SelectionAuthority::new(
                commands.clone(),
                SelectionTrigger::Wheel(self.trigger.clone()),
            ),
            move |result| {
                let _ = ready.try_send(result);
            },
        );
        let context =
            response
                .recv_timeout(Duration::from_secs(1))
                .map_err(|error| match error {
                    mpsc::RecvTimeoutError::Timeout => (
                        WheelFailure::ContextPending,
                        zh!("wheel.runtime.contextPending"),
                    ),
                    mpsc::RecvTimeoutError::Disconnected => (
                        WheelFailure::ContextInterrupted,
                        zh!("wheel.runtime.contextInterrupted"),
                    ),
                })?;
        Ok((self.trigger, context))
    }
}

fn dispatch_worker(
    commands: CommandSender,
    notices: Notices,
) -> Result<mpsc::Sender<Dispatch>, String> {
    let (send, requests) = mpsc::channel::<Dispatch>();
    std::thread::Builder::new()
        .name("lesportal-wheel-submit".into())
        .spawn(move || {
            for mut request in requests {
                let relay = request.relay.clone();
                crate::performance::Stage::WheelDispatch.record(request.selected_at);
                let previous = request.foreground;
                let wheel_input = request.wheel_input;
                let target = request.target.clone();
                let action = request.trigger.binding.target.clone();
                if request.native.is_none() && relay.as_ref().is_some_and(|r| !r.live()) {
                    continue;
                }
                let mut deferred = None;
                let mut native_source = if let Some(receipt) = request.native.take() {
                    let (Some(ticket), Some(origin)) = (relay.as_ref(), previous) else {
                        continue;
                    };
                    let remaining = RELEASE_TIMEOUT.saturating_sub(request.selected_at.elapsed());
                    let delivered = receipt.recv_timeout(remaining).is_ok();
                    if ticket.defer_for_selection && delivered && ticket.live() {
                        deferred = Some((ticket, origin));
                        None
                    } else {
                        let source =
                            super::foreground::Source::native_wheel(origin, ticket.clone());
                        source.trace(|t| t.wheel_input = Some(wheel_input));
                        if !delivered || ticket.native.get().is_none() || !ticket.live() {
                            source.cancel("native_release");
                            continue;
                        }
                        if !source.observable() || source.cancelled() {
                            source.cancel("source_focus");
                            continue;
                        }
                        Some(source)
                    }
                } else {
                    None
                };
                let resolved = request.resolve(&commands);
                if relay.as_ref().is_some_and(|r| {
                    r.defer_for_selection && (!r.live() || !r.previous.still_foreground())
                }) {
                    continue;
                }
                if target.blacklisted_during(relay.as_deref()) {
                    if let Some(s) = &native_source {
                        s.cancel("wheel_blacklisted");
                    }
                    continue;
                }
                let (trigger, context) = match resolved {
                    Ok(resolved) => resolved,
                    Err((kind, reason)) => {
                        if let Some(s) = &native_source {
                            s.cancel("wheel_context");
                        }
                        if previous.is_none_or(|p| p.still_foreground()) {
                            let _ =
                                notices.try_send(WheelNotice::plugin(action, kind, reason.into()));
                        }
                        continue;
                    }
                };
                if let Some((ticket, origin)) = deferred {
                    // Resume the matched gesture immediately after reading,
                    // before IPC or cold start can delay the foreground request.
                    let claimed = ticket.claim_after_selection();
                    let source = super::foreground::Source::native_wheel(origin, ticket.clone());
                    source.trace(|t| t.wheel_input = Some(wheel_input));
                    if !claimed || !source.observable() || source.cancelled() {
                        source.cancel("selection_claim");
                        continue;
                    }
                    native_source = Some(source);
                }
                let (reply, response) = async_channel::bounded(1);
                let source = native_source.or_else(|| {
                    previous.map(|p| {
                        let target = &trigger.binding.target;
                        let host_page = crate::catalog::TargetId::is_script_settings(
                            &target.plugin,
                            &target.action,
                            target.config.is_some(),
                        );
                        let source = super::foreground::Source::direct(
                            "wheel",
                            &target.plugin,
                            p,
                            host_page,
                        );
                        source.trace(|t| t.wheel_input = Some(wheel_input));
                        if let Some(relay) = relay.filter(|_| !host_page) {
                            source.reserve_wheel(relay);
                        }
                        source
                    })
                });
                let cmd = Command::Wheel(WheelCommand::Submit {
                    trigger,
                    context: context.into(),
                    reply,
                });
                let result = commands.send(Command::from_desktop(source.clone(), cmd));
                if result.is_err() {
                    break;
                }
                match response.recv_blocking() {
                    Ok(Err(reason)) => {
                        if source
                            .as_ref()
                            .is_some_and(|s| s.wheel_submission_cancelled())
                        {
                            continue;
                        }
                        let kind = WheelFailure::Submit(
                            crate::library::SubmissionFailure::from_receipt(&reason),
                        );
                        let reason = format!(zh!("wheel.runtime.failed"), reason);
                        let _ = notices.try_send(WheelNotice::plugin(action, kind, reason));
                    }
                    Ok(Ok(PanelReceipt::Submitted(_))) => {
                        if let Some(source) = source {
                            source.wheel_submitted();
                        }
                    }
                    Ok(Ok(PanelReceipt::Confirmation(_) | PanelReceipt::ScriptSettings)) => {}
                    Err(_) => break,
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(send)
}

struct DriverState {
    helper: Option<elevated::Host>,
    render: Arc<bridge::Sender<Request>>,
    relay: Weak<Relay>,
    shell: ShellMonitor,
    stopping: Arc<AtomicBool>,
    replay: mpsc::Sender<replay::Click>,
    probe: HWND,
    latest: Latest,
    notices: Notices,
    dispatch: mpsc::Sender<Dispatch>,
    serial: usize,
    session: Option<Gesture>,
    // A cancelled gesture still owns its UP under the original input policy.
    drain_right: Option<Arc<Inputs>>,
    blocked: Option<Blocked>,
    cancel: CancelInput,
    // Released gestures get their feedback frames in input order and can never submit.
    early: VecDeque<Gesture>,
    integrity: u32,
}
thread_local! {static DRIVER:RefCell<Option<DriverState>>=const{RefCell::new(None)};}

// Each PMv2 message loop owns its probe. Prepainting and press-time geometry
// use the same physical monitor and GetDpiForWindow conversion.
fn dpi_probe() -> HWND {
    unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            windows_sys::w!("STATIC"),
            null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        )
    }
}

fn run(
    tray_owner: usize,
    latest: Latest,
    commands: CommandSender,
    notices: Notices,
    platform_dir: PathBuf,
    ready: &mpsc::SyncSender<Result<u32, String>>,
    stopping: Arc<AtomicBool>,
    closed: mpsc::Sender<()>,
) -> Result<(), String> {
    let dispatch = dispatch_worker(commands, notices.clone())?;
    let (replay_reporter, log_worker) =
        diagnostics::Reporter::start(platform_dir, notices.clone()).map_err(|e| e.to_string())?;
    let reporter = replay_reporter.clone();
    let (replay, workers) = replay::start(move |issue| reporter.report(issue), stopping.clone())?;
    let integrity = target::host_integrity().ok_or(zh!("wheel.runtime.integrity"))?;
    let shell = ShellMonitor::start(tray_owner)?;
    unsafe {
        if SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_null() {
            return Err(zh!("wheel.runtime.awareness").into());
        }
        let _timing = timing::start();
        let (replies, inbox) = bridge::channel()?;
        let (render, render_thread) = renderer::start(replies, shell.clone(), stopping.clone())?;
        let module = GetModuleHandleW(null());
        let probe = dpi_probe();
        if probe.is_null() {
            return Err(zh!("wheel.runtime.probe").into());
        }
        let keyboard = SetWindowsHookExW(WH_KEYBOARD_LL, Some(input::key_hook), module, 0);
        let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(input::mouse_hook), module, 0);
        if mouse.is_null() || keyboard.is_null() {
            let e = std::io::Error::last_os_error();
            if !mouse.is_null() {
                UnhookWindowsHookEx(mouse);
            }
            if !keyboard.is_null() {
                UnhookWindowsHookEx(keyboard);
            }
            DestroyWindow(probe);
            return Err(format!(zh!("wheel.runtime.hook"), e));
        }
        diagnostics::HOOK_REPORTER.set(Some(replay_reporter));
        DRIVER.set(Some(DriverState {
            helper: None,
            render: Arc::new(render),
            relay: Weak::new(),
            shell,
            stopping: stopping.clone(),
            replay,
            probe,
            latest: latest.clone(),
            notices,
            dispatch,
            serial: 0,
            session: None,
            drain_right: None,
            blocked: None,
            cancel: CancelInput::default(),
            early: VecDeque::new(),
            integrity,
        }));
        let capture_observer = super::shortcut_capture::KeyboardObserver::installed();
        super::selection::hooks_running(true);
        super::interaction::set_wheel(GetCurrentThreadId());
        let _ = ready.send(Ok(GetCurrentThreadId()));
        let mut msg = MSG::default();
        while !stopping.load(Ordering::Acquire) {
            match inbox.next(&mut msg, u32::MAX) {
                Ok(bridge::Next::Item(reply)) => handle_reply(reply),
                Ok(bridge::Next::Message) if msg.hwnd.is_null() => match msg.message {
                    WM_HOTKEY | WM_TIMER => {
                        super::file_preview::native_message(
                            msg.hwnd,
                            msg.message,
                            msg.wParam,
                            msg.lParam,
                            msg.time,
                        );
                    }
                    OPEN => open(msg.wParam),
                    HELPER_CONFIG => {
                        state(DriverState::configure_helper);
                    }
                    HELPER_EVENT => {
                        state(DriverState::helper_event);
                    }
                    BLACKLIST_CHANGED => {
                        state(DriverState::cancel_blacklisted);
                    }
                    HIDE => {
                        state(|d| d.render.send(Request::Hide(msg.wParam)));
                    }
                    RETIRE if super::interaction::owns(msg.wParam) => {
                        state(|driver| {
                            driver.discard_early();
                            if let Some(gesture) = driver.session.as_mut() {
                                gesture.cancel("retired");
                                driver.render.send(Request::Hide(gesture.id));
                            }
                            driver.render.send(Request::Retire(msg.wParam));
                        });
                    }
                    PREWARM => prewarm(&latest),
                    _ => {}
                },
                Ok(bridge::Next::Message) => {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                Ok(bridge::Next::Idle) => {}
                Ok(bridge::Next::Quit) | Err(_) => break,
            }
        }
        if !stopping.load(Ordering::Acquire) {
            let _ = state(|d| {
                d.notices
                    .try_send(WheelNotice::platform(zh!("wheel.runtime.stopped")))
            });
            crate::platform_log::record("wheel_loop_stopped", None, None);
        }
        stopping.store(true, Ordering::Release);
        DRIVER.take(); // Disconnect the replay queue; hooks still route in-flight releases.
        pump_sent_until(|| workers.iter().all(|worker| worker.is_finished()));
        for worker in workers {
            let _ = worker.join();
        }
        drop(capture_observer);
        super::selection::hooks_running(false);
        UnhookWindowsHookEx(mouse);
        UnhookWindowsHookEx(keyboard);
        diagnostics::HOOK_REPORTER.take();
        let _ = log_worker.join();
        DestroyWindow(probe);
        // The main thread only waits for hook teardown. Dispatcher shutdown
        // may itself depend on the main window continuing to pump messages.
        drop(closed);
        let _ = render_thread.join();
        super::interaction::set_wheel(0);
    }
    Ok(())
}

fn post(msg: u32, id: usize) {
    unsafe {
        PostThreadMessageW(GetCurrentThreadId(), msg, id, 0);
    }
}

fn prewarm(latest: &Latest) {
    // UAC can switch desktops and invalidate material targets during startup.
    // Defer only speculative work. An ordinary gesture can still open the wheel.
    if let Some(inputs) = latest.lock().ok().and_then(|snapshot| snapshot.clone())
        && inputs.enabled
    {
        state(|d| {
            if !d.helper.as_ref().is_some_and(|h| h.starting) {
                d.render.send(Request::Warm(inputs));
            }
        });
    }
}

fn state<T>(f: impl FnOnce(&mut DriverState) -> T) -> Option<T> {
    DRIVER.with(|cell| {
        let mut slot = cell.try_borrow_mut().ok()?;
        let driver = slot.as_mut()?;
        (!driver.stopping.load(Ordering::Acquire)).then(|| f(driver))
    })
}
struct Blocked {
    start: Point,
    threshold: Point,
    reason: Option<target::TargetError>,
}
struct Gesture {
    observation: performance::Observation,
    foreground: Option<super::foreground::ForegroundTarget>,
    id: usize,
    phase: Phase,
    press: replay::Endpoint,
    threshold: Point,
    geometry: Geometry,
    target: Arc<target::Target>,
    pointer: Arc<renderer::Pointer>,
    press_was_foreground: bool,
    press_injected: bool,
    native_start: Option<super::foreground::Previous>,
    tray_point: Option<Point>,
    app: String,
    local: bool,
    stamp: Option<Stamp>,
    inputs: Arc<Inputs>,
    requested: bool,
    wheel_delta: i32,
}
#[derive(Clone)]
struct Slot {
    face: overlay::SlotFace,
    binding: WheelBinding,
    contract: Result<String, String>,
    fields: ContextFields,
    normal_window: bool,
    native_release: bool,
}
impl Slot {
    fn new(
        state: &LibraryState,
        saved: WheelSlot,
        icons: &mut BTreeMap<lesportal_ui::IconChoice, Option<Arc<NativeIcon>>>,
    ) -> Self {
        let entry = state.wheel_entry(&saved.binding);
        let appearance = wheel_icons::resolved(
            state,
            &saved.appearance,
            &saved.binding.target,
            entry.is_err(),
        );
        // Decode the uncoloured artwork just once even when multiple slots
        // override its palette. The slot face owns the resolved style.
        let icon = appearance.and_then(|appearance| {
            let image = icons
                .entry(appearance.choice.clone())
                .or_insert_with_key(|key| NativeIcon::prepare(key).map(Arc::new))
                .clone()?;
            Some(overlay::SlotIcon { image, appearance })
        });
        let title = saved.appearance.title.unwrap_or_else(|| {
            entry
                .as_ref()
                .map(|e| e.title.clone())
                .unwrap_or_else(|_| state.unavailable_target_title(&saved.binding.target))
        });
        Self {
            face: overlay::SlotFace { title, icon },
            binding: saved.binding,
            fields: entry
                .as_ref()
                .map(|e| e.context_fields())
                .unwrap_or_default(),
            normal_window: entry.as_ref().is_ok_and(|e| e.normal_window),
            native_release: entry.as_ref().is_ok_and(|e| e.native_release),
            contract: entry.map(|e| e.contract),
        }
    }
}

struct Source {
    name: String,
    generation: u64,
    slots: [Option<Arc<Slot>>; 24],
    faces: Arc<[Option<overlay::SlotFace>; 24]>,
}

impl Source {
    fn new(
        layout: &WheelLayout,
        sparse: &BTreeMap<String, BTreeMap<u8, Arc<Slot>>>,
        name: &str,
        old: Option<&Arc<Source>>,
    ) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let slots: [Option<Arc<Slot>>; 24] = std::array::from_fn(|i| {
            let index = i as u8;
            let (binding, local) = layout.effective(name, index);
            binding?;
            sparse
                .get(if local { name } else { "" })?
                .get(&index)
                .cloned()
        });
        let faces = Arc::new(std::array::from_fn(|i| {
            slots[i].as_ref().map(|s| s.face.clone())
        }));
        // A catalog change can replace artwork or availability without a layout revision.
        let generation = old
            .filter(|o| o.faces == faces)
            .map_or_else(|| NEXT.fetch_add(1, Ordering::Relaxed), |o| o.generation);
        Self {
            name: name.into(),
            generation,
            slots,
            faces,
        }
    }

    fn frame(&self, inputs: &Inputs, geometry: Geometry) -> overlay::Frame {
        overlay::Frame {
            sample: None,
            gesture_id: 0,
            generation: self.generation,
            source_id: self.name.clone(),
            geometry,
            faces: self.faces.clone(),
            hover: Default::default(),
            colors: inputs.colors,
            appearance: inputs.appearance,
        }
    }

    fn occupied(&self) -> bool {
        self.slots.iter().any(Option::is_some)
    }
}

impl Gesture {
    fn active(&self) -> Option<&Source> {
        self.inputs
            .sources
            .get(if self.local { self.app.as_str() } else { "" })
            .map(AsRef::as_ref)
    }
    fn cancel(&mut self, outcome: &'static str) {
        self.phase = Phase::Cancelled;
        self.pointer.cancel();
        self.observation.finish(outcome);
    }

    fn prepare(&mut self) -> overlay::Frame {
        self.observation.measure(|s| &s.queue);
        self.local = !self.app.is_empty() && self.inputs.sources.contains_key(&self.app);
        self.requested = true;
        self.frame()
    }
    fn frame(&self) -> overlay::Frame {
        let active = self.active().unwrap();
        let mut mask = 0u16;
        if self.native_start.is_some() {
            for (i, slot) in active.slots[..16].iter().enumerate() {
                if slot.as_ref().is_some_and(|s| s.native_release) {
                    mask |= 1 << i;
                }
            }
        }
        self.pointer.set_native_slots(mask);
        let mut frame = active.frame(&self.inputs, self.geometry);
        frame.gesture_id = self.id;
        frame.sample = self.observation.render_sample();
        frame
    }
    fn switch(&mut self, delta: i32, at: Point, render: &bridge::Sender<Request>) {
        let available = [
            self.inputs.sources[""].occupied(),
            !self.app.is_empty()
                && self
                    .inputs
                    .sources
                    .get(&self.app)
                    .is_some_and(|s| s.occupied()),
        ];
        let next = scroll_source(
            &mut self.wheel_delta,
            delta,
            self.geometry.hit(at).is_none(),
            self.local,
            available,
        );
        if next != self.local {
            self.local = next;
            self.phase = Phase::Switching;
            self.pointer.set(Default::default());
            // Keep the source change ahead of subsequent selection notifications.
            render.send(Request::Switch(Box::new(self.frame())));
        }
    }
}

impl DriverState {
    fn cancel_blacklisted(&mut self) {
        // Only the matching UP belongs to us. Esc, left clicks and scrolling
        // must reach the new foreground immediately.
        if let Some(mut g) = self.session.take_if(|g| g.target.blacklisted()) {
            self.drain_right = (!g.target.assisted).then(|| g.inputs.clone());
            g.cancel("blacklisted");
            self.render.send(Request::Hide(g.id));
        }
        if self.early.is_empty() {
            return;
        }
        let first = self.early.front().map(|g| g.id);
        self.early.retain(|g| {
            if !g.target.blacklisted() {
                return true;
            }
            g.pointer.cancel();
            self.render.send(Request::Hide(g.id));
            false
        });
        if first != self.early.front().map(|g| g.id)
            && let Some(g) = self.next_opening()
        {
            post(OPEN, g.id);
        }
    }

    fn next_opening(&mut self) -> Option<&mut Gesture> {
        self.early
            .front_mut()
            .or(self.session.as_mut())
            .filter(|g| g.phase == Phase::Opening)
    }

    fn opening(&mut self, id: usize) -> Option<&mut Gesture> {
        self.next_opening().filter(|g| g.id == id)
    }

    fn finish_early(&mut self, id: usize) -> bool {
        if self.early.front().is_none_or(|g| g.id != id) {
            return false;
        }
        if let Some(mut feedback) = self.early.pop_front() {
            feedback.observation.finish("early_release");
        }
        if let Some(g) = self.next_opening() {
            post(OPEN, g.id);
        }
        true
    }

    fn discard_early(&mut self) {
        if let Some(g) = self.early.front() {
            post(HIDE, g.id);
            for pending in self.early.drain(..) {
                pending.pointer.cancel();
            }
        }
    }
}

fn open(id: usize) {
    state(|d| {
        d.cancel_blacklisted();
        let Some(g) = d.opening(id).filter(|g| !g.requested) else {
            return;
        };
        let request = renderer::Opening {
            frame: g.prepare(),
            target: g.target.clone(),
            tray_point: g.tray_point,
            pointer: g.pointer.clone(),
        };
        d.render.send(Request::Open(Box::new(request)));
    });
}

fn handle_reply(reply: Reply) {
    state(DriverState::cancel_blacklisted);
    let (id, switching) = match reply {
        Reply::Shown(id, switching) => (id, switching),
        Reply::Rejected(id) => return cancel_paint(id, None),
        Reply::Failed(id, reason) => return cancel_paint(id, Some(reason)),
    };
    let expected = if switching {
        Phase::Switching
    } else {
        Phase::Opening
    };
    if super::interaction::busy() {
        return cancel_paint(id, None);
    }
    let geometry = state(|d| {
        let Some(g) = d
            .session
            .as_ref()
            .filter(|g| g.id == id && g.phase == expected)
        else {
            if d.finish_early(id) {
                d.render.send(Request::Hide(id));
            }
            return None;
        };
        Some(g.geometry)
    })
    .flatten();
    let Some(geometry) = geometry else {
        return;
    };
    let relocated = !switching && geometry.relocated;
    if relocated {
        let p = geometry.center;
        let mut actual = POINT::default();
        unsafe {
            if SetPhysicalCursorPos(p.0, p.1) == 0
                || GetPhysicalCursorPos(&mut actual) == 0
                || (actual.x, actual.y) != (p.0, p.1)
            {
                diagnostics::skipped(target::TargetError::failure("wheel_relocate_failed"));
                cancel_paint(id, Some(zh!("wheel.runtime.warp").into()));
                return;
            }
        }
    }
    // Cursor repositioning can synchronously re-enter a hook.
    state(|d| {
        if let Some(g) = d
            .session
            .as_mut()
            .filter(|g| g.id == id && g.phase == expected)
        {
            g.phase.shown(unsafe { GetTickCount() }, relocated);
            g.observation.finish("visible");
        } else if d.finish_early(id) {
            d.render.send(Request::Hide(id));
        }
    });
}

fn cancel_paint(id: usize, reason: Option<String>) {
    state(|d| {
        let outcome = if reason.is_some() {
            "failed"
        } else {
            "target_changed"
        };
        if let Some(g) = d.early.front_mut().filter(|g| g.id == id) {
            g.cancel(outcome);
            d.finish_early(id);
        } else if let Some(g) = d.session.as_mut().filter(|g| {
            g.id == id
                && matches!(
                    g.phase,
                    Phase::Opening | Phase::Visible { .. } | Phase::Switching
                )
        }) {
            g.cancel(outcome);
        } else {
            return;
        }
        if let Some(reason) = reason {
            let _ = d.notices.try_send(WheelNotice::platform(reason));
        } else {
            diagnostics::skipped(target::TargetError::failure(
                "wheel_open_target_unavailable",
            ));
        }
        d.render.send(Request::Hide(id));
    });
}
