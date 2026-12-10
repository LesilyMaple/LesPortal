mod diagnostics;
pub(super) mod geometry;
mod input;
mod overlay;
mod replay;
mod shell;
mod target;
mod timing;

use super::{TargetContext, WheelNotice, context, selection::Stamp};
use crate::{
    catalog::wheel::{WheelBinding, WheelLayout, app_key},
    library::{
        Command, ContextFields, LibraryState, PanelReceipt, SelectionTrigger, WheelCommand,
        WheelTrigger,
    },
};
use geometry::{CancelInput, CancelKey, Geometry, Phase, Point, Release, after, scroll_source};
use lesportal_ui::{Appearance, zh};
use shell::ShellCheck;
use shell::{ShellMonitor, ShellState};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::PathBuf,
    ptr::{null, null_mut},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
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
const REFRESH: u32 = WM_APP + 73;
const REPAINT_SELECTION: u32 = WM_APP + 74;
const PREWARM: u32 = WM_APP + 77;
pub(super) const RETIRE: u32 = WM_APP + 78;

struct Inputs {
    layout: Arc<WheelLayout>,
    enabled: bool,
    threshold: Option<u16>,
    selection_sources: Arc<BTreeSet<String>>,
    has_chords: bool,
    slots: Arc<BTreeMap<WheelBinding, Slot>>,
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
        commands: mpsc::Sender<Command>,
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

    pub fn update(
        &self,
        state: &LibraryState,
        catalog_changed: bool,
        theme: &gpui_kit::component::Theme,
    ) {
        // Slot bindings change with the catalog, not with each mouse press.
        let previous = self.latest.lock().ok().and_then(|latest| latest.clone());
        let (slots, selection_sources) = previous
            .as_ref()
            .filter(|old| Arc::ptr_eq(&old.layout, &state.wheel) && !catalog_changed)
            .map(|old| (old.slots.clone(), old.selection_sources.clone()))
            .unwrap_or_else(|| {
                let mut slots = BTreeMap::new();
                let mut selection_sources = BTreeSet::new();
                for (source, bindings) in &state.wheel.slots {
                    for binding in bindings.values().flatten() {
                        let slot = slots
                            .entry(binding.clone())
                            .or_insert_with(|| Slot::new(state, binding));
                        if slot.fields.selection {
                            selection_sources.insert(source.clone());
                        }
                    }
                }
                (Arc::new(slots), Arc::new(selection_sources))
            });
        let inputs = Arc::new(Inputs {
            has_chords: slots.values().any(|s| s.fields.chord),
            slots,
            layout: state.wheel.clone(),
            enabled: state.writable && !state.activity.closing,
            threshold: state.activity.desktop.wheel_threshold,
            selection_sources,
            colors: overlay::Colors::from_theme(theme),
            appearance: Appearance::current(),
        });
        if let Ok(mut latest) = self.latest.lock() {
            let appearance_changed = latest.as_ref().is_none_or(|old| {
                old.appearance != inputs.appearance || old.colors != inputs.colors
            });
            let previous = latest.replace(inputs);
            drop(latest);
            drop(previous);
            if appearance_changed {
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

struct Dispatch {
    foreground: Option<super::foreground::Previous>,
    trigger: WheelTrigger,
    shell_check: ShellCheck,
    context: TargetContext,
    stamp: Option<Stamp>,
    selected_at: Instant,
}

impl Dispatch {
    fn resolve(
        self,
        commands: &mpsc::Sender<Command>,
    ) -> Result<(WheelTrigger, TargetContext), String> {
        if !self.shell_check.allowed() {
            return Err(zh!("wheel.runtime.targetBlocked").into());
        }
        let Some(stamp) = self.stamp else {
            return Ok((self.trigger, self.context));
        };
        let (ready, response) = mpsc::sync_channel(1);
        TargetContext::read_pinned(
            self.context,
            stamp,
            self.selected_at,
            context::SelectionAuthority::new(
                commands.clone(),
                SelectionTrigger::Wheel(self.trigger.clone()),
            ),
            move |result| {
                let _ = ready.try_send(result);
            },
        );
        let context = response
            .recv_timeout(Duration::from_secs(1))
            .map_err(|_| zh!("wheel.runtime.contextPending"))?;
        Ok((self.trigger, context))
    }
}

fn dispatch_worker(
    commands: mpsc::Sender<Command>,
    notices: Notices,
) -> Result<mpsc::Sender<Dispatch>, String> {
    let (send, requests) = mpsc::channel::<Dispatch>();
    std::thread::Builder::new()
        .name("lesportal-wheel-submit".into())
        .spawn(move || {
            for request in requests {
                let previous = request.foreground;
                let plugin = request.trigger.binding.target.plugin.clone();
                let (trigger, context) = match request.resolve(&commands) {
                    Ok(resolved) => resolved,
                    Err(reason) => {
                        let _ = notices.try_send(WheelNotice::plugin(plugin, reason));
                        continue;
                    }
                };
                let (reply, response) = async_channel::bounded(1);
                let source = previous.map(|p| {
                    let target = &trigger.binding.target;
                    let host_page = crate::catalog::TargetId::is_script_settings(
                        &target.plugin,
                        &target.action,
                        target.config.is_some(),
                    );
                    super::foreground::Source::direct("wheel", &target.plugin, p, host_page)
                });
                let cmd = Command::Wheel(WheelCommand::Submit {
                    trigger,
                    context: context.into(),
                    reply,
                });
                let result = commands.send(match source {
                    Some(s) => Command::FromForeground(s, Box::new(cmd)),
                    None => cmd,
                });
                if result.is_err() {
                    break;
                }
                match response.recv_blocking() {
                    Ok(Err(reason)) => {
                        let reason = format!(zh!("wheel.runtime.failed"), reason);
                        let _ = notices.try_send(WheelNotice::plugin(plugin, reason));
                    }
                    Ok(Ok(
                        PanelReceipt::Confirmation(_)
                        | PanelReceipt::Submitted(_)
                        | PanelReceipt::ScriptSettings,
                    )) => {}
                    Err(_) => break,
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(send)
}

struct DriverState {
    shell: ShellMonitor,
    stopping: Arc<AtomicBool>,
    replay: mpsc::Sender<replay::Click>,
    probe: HWND,
    latest: Latest,
    notices: Notices,
    dispatch: mpsc::Sender<Dispatch>,
    serial: usize,
    session: Option<Gesture>,
    blocked: Option<Blocked>,
    cancel: CancelInput,
    // Released gestures get their feedback frames in input order and can never submit.
    early: VecDeque<Gesture>,
    integrity: u32,
}
thread_local! {static DRIVER:RefCell<Option<DriverState>>=const{RefCell::new(None)};}

fn run(
    tray_owner: usize,
    latest: Latest,
    commands: mpsc::Sender<Command>,
    notices: Notices,
    platform_dir: PathBuf,
    ready: &mpsc::SyncSender<Result<u32, String>>,
    stopping: Arc<AtomicBool>,
    closed: mpsc::Sender<()>,
) -> Result<(), String> {
    let dispatch = dispatch_worker(commands, notices.clone())?;
    let (replay_reporter, log_worker) =
        diagnostics::Reporter::start(platform_dir, notices.clone()).map_err(|e| e.to_string())?;
    let (replay, workers) = replay::start(replay_reporter.clone(), stopping.clone())?;
    let integrity = target::host_integrity().ok_or(zh!("wheel.runtime.integrity"))?;
    let shell = ShellMonitor::start(tray_owner)?;
    unsafe {
        if SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_null() {
            return Err(zh!("wheel.runtime.awareness").into());
        }
        let _timing = timing::start();
        let hwnd = overlay::create()?;
        let module = GetModuleHandleW(null());
        let probe = CreateWindowExW(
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
            module,
            null(),
        );
        if probe.is_null() {
            DestroyWindow(hwnd);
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
            DestroyWindow(hwnd);
            return Err(format!(zh!("wheel.runtime.hook"), e));
        }
        diagnostics::HOOK_REPORTER.set(Some(replay_reporter));
        DRIVER.set(Some(DriverState {
            shell,
            stopping: stopping.clone(),
            replay,
            probe,
            latest: latest.clone(),
            notices,
            dispatch,
            serial: 0,
            session: None,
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
        while !stopping.load(Ordering::Acquire) && GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.hwnd.is_null() {
                match msg.message {
                    OPEN => open(msg.wParam, hwnd),
                    HIDE => overlay::hide_gesture(hwnd, msg.wParam),
                    RETIRE if super::interaction::owns(msg.wParam) => {
                        state(|driver| {
                            driver.early.clear();
                            if let Some(gesture) = driver.session.as_mut() {
                                gesture.phase = Phase::Cancelled;
                            }
                        });
                        overlay::hide_current(hwnd);
                        super::interaction::wheel_retired(msg.wParam);
                    }
                    REFRESH => refresh(msg.wParam, hwnd),
                    REPAINT_SELECTION => repaint_selection(msg.wParam, hwnd),
                    PREWARM => prewarm(hwnd, probe, &latest),
                    _ => {}
                }
            } else {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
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
        drop(closed);
        DestroyWindow(probe);
        DestroyWindow(hwnd);
        lesportal_ui::WheelBackdrop::shutdown_thread();
        super::interaction::set_wheel(0);
    }
    Ok(())
}

fn post(msg: u32, id: usize) {
    unsafe {
        PostThreadMessageW(GetCurrentThreadId(), msg, id, 0);
    }
}

fn prewarm(hwnd: HWND, probe: HWND, latest: &Latest) {
    let Some(inputs) = latest.lock().ok().and_then(|snapshot| snapshot.clone()) else {
        return;
    };
    let mut pointer = POINT::default();
    if unsafe { GetPhysicalCursorPos(&mut pointer) } != 0
        && let Some((geometry, _)) = target::screen(Point(pointer.x, pointer.y), None, probe)
    {
        overlay::prewarm(hwnd, geometry, inputs.appearance, inputs.colors);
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
    reason: Option<String>,
}
struct Gesture {
    chord: Option<super::foreground::ChordOrigin>,
    id: usize,
    phase: Phase,
    press: replay::Endpoint,
    threshold: Point,
    geometry: Geometry,
    target: target::Target,
    press_was_foreground: bool,
    tray_point: Option<Point>,
    app: String,
    local: bool,
    stamp: Option<Stamp>,
    inputs: Arc<Inputs>,
    sources: Option<[Source; 2]>,
    wheel_delta: i32,
}
#[derive(Clone)]
struct Slot {
    label: String,
    binding: WheelBinding,
    contract: Result<String, String>,
    fields: ContextFields,
}
impl Slot {
    fn new(state: &LibraryState, binding: &WheelBinding) -> Self {
        let entry = state.wheel_entry(binding);
        Self {
            label: entry
                .as_ref()
                .map(|e| e.title.clone())
                .unwrap_or_else(|_| zh!("wheel.runtime.invalid").into()),
            binding: binding.clone(),
            fields: entry
                .as_ref()
                .map(|e| e.context_fields())
                .unwrap_or_default(),
            contract: entry.map(|e| e.contract),
        }
    }
}

struct Source {
    name: String,
    slots: [Option<Slot>; 24],
}
impl Source {
    fn new(inputs: &Inputs, name: &str) -> Self {
        let slots = std::array::from_fn(|i| {
            let (binding, _) = inputs.layout.effective(name, i as u8);
            inputs.slots.get(binding?).cloned()
        });
        Self {
            name: name.into(),
            slots,
        }
    }
    fn labels(&self) -> [String; 24] {
        std::array::from_fn(|i| {
            self.slots[i]
                .as_ref()
                .map(|s| s.label.clone())
                .unwrap_or_default()
        })
    }
    fn label(&self) -> String {
        if self.name.is_empty() {
            zh!("wheel.scopeGlobal").into()
        } else {
            self.name.clone()
        }
    }
    fn occupied(&self) -> bool {
        self.slots.iter().any(Option::is_some)
    }
}

impl Gesture {
    fn active(&self) -> Option<&Source> {
        Some(&self.sources.as_ref()?[usize::from(self.local)])
    }
    fn prepare(&mut self) -> overlay::Frame {
        let global = Source::new(&self.inputs, "");
        let app = Source::new(&self.inputs, &self.app);
        self.local = self.has_overrides();
        self.sources = Some([global, app]);
        let source = self.active().unwrap();
        overlay::Frame {
            gesture_id: self.id,
            geometry: self.geometry,
            labels: source.labels(),
            source: source.label(),
            selected: None,
            colors: self.inputs.colors,
            appearance: self.inputs.appearance,
        }
    }
    fn has_overrides(&self) -> bool {
        !self.app.is_empty()
            && self
                .inputs
                .layout
                .slots
                .get(&self.app)
                .is_some_and(|s| !s.is_empty())
    }
    fn switch(&mut self, delta: i32, at: Point) {
        let Some(sources) = &self.sources else { return };
        let available = [
            sources[0].occupied(),
            self.has_overrides() && sources[1].occupied(),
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
            post(REFRESH, self.id);
        }
    }
}

impl DriverState {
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
        self.early.pop_front();
        if let Some(g) = self.next_opening() {
            post(OPEN, g.id);
        }
        true
    }

    fn discard_early(&mut self) {
        if let Some(g) = self.early.front() {
            post(HIDE, g.id);
            self.early.clear();
        }
    }
}

fn opening_current(id: usize) -> bool {
    state(|d| d.opening(id).is_some()) == Some(true)
}

// A cold compositor can finish well after the trigger. Check the pinned target
// and the shell policy at the moment we are actually about to reveal the frame.
fn can_present(id: usize) -> Result<bool, String> {
    let check = state(|d| {
        let tray_point = d.opening(id)?.tray_point;
        Some(d.shell.request(tray_point))
    })
    .flatten();
    let Some(check) = check else { return Ok(false) };
    let allowed = check.allowed();
    state(|d| {
        let g = d.opening(id)?;
        Some(if allowed && g.target.valid() {
            Ok(true)
        } else {
            Err(zh!("wheel.runtime.targetBlocked").into())
        })
    })
    .flatten()
    .unwrap_or(Ok(false))
}

fn open(id: usize, hwnd: HWND) {
    let frame = state(|d| {
        d.opening(id)
            .filter(|g| g.sources.is_none())
            .map(Gesture::prepare)
    })
    .flatten();
    let Some(frame) = frame else { return };
    let geometry = frame.geometry;
    match overlay::show(hwnd, frame) {
        Ok(false) => {} // Still preparing or superseded by another gesture.
        result => finish_open(id, hwnd, geometry, result.map(|_| ())),
    }
}

fn finish_open(id: usize, hwnd: HWND, geometry: Geometry, result: Result<(), String>) {
    if let Err(reason) = result {
        cancel_paint(id, hwnd, reason);
        return;
    }
    let held = state(|d| {
        d.session
            .as_ref()
            .is_some_and(|g| g.id == id && g.phase == Phase::Opening)
    }) == Some(true);
    if held && geometry.relocated {
        let p = geometry.center;
        let mut actual = POINT::default();
        unsafe {
            if SetPhysicalCursorPos(p.0, p.1) == 0
                || GetPhysicalCursorPos(&mut actual) == 0
                || (actual.x, actual.y) != (p.0, p.1)
            {
                cancel_paint(id, hwnd, zh!("wheel.runtime.warp").into());
                return;
            }
        }
    }
    visible(id, hwnd, Ok(()), geometry.relocated);
}

fn refresh(id: usize, hwnd: HWND) {
    let data = state(|d| {
        let g = d
            .session
            .as_ref()
            .filter(|g| g.id == id && g.phase == Phase::Switching)?;
        let source = g.active()?;
        Some((source.label(), source.labels()))
    })
    .flatten();
    if let Some((source, labels)) = data {
        visible(id, hwnd, overlay::set_source(hwnd, source, labels), false);
    }
}
fn repaint_selection(id: usize, hwnd: HWND) {
    let is_visible = |g: &Gesture| g.id == id && matches!(g.phase, Phase::Visible { .. });
    if state(|d| d.session.as_ref().is_some_and(is_visible)) != Some(true) {
        return;
    }
    if let Err(reason) = overlay::repaint_selection(hwnd) {
        cancel_paint(id, hwnd, reason);
    }
}

fn cancel_paint(id: usize, hwnd: HWND, reason: String) {
    state(|d| {
        if !d.finish_early(id) {
            let Some(g) = d.session.as_mut().filter(|g| {
                g.id == id
                    && matches!(
                        g.phase,
                        Phase::Opening | Phase::Visible { .. } | Phase::Switching
                    )
            }) else {
                return;
            };
            g.phase = Phase::Cancelled;
        }
        let _ = d.notices.try_send(WheelNotice::platform(reason));
    });
    overlay::hide_gesture(hwnd, id);
}
fn visible(id: usize, hwnd: HWND, result: Result<(), String>, relocated: bool) {
    if let Err(reason) = result {
        cancel_paint(id, hwnd, reason);
        return;
    }
    let shown = state(|d| {
        let Some(g) = d
            .session
            .as_mut()
            .filter(|g| g.id == id && matches!(g.phase, Phase::Opening | Phase::Switching))
        else {
            d.finish_early(id);
            return false;
        };
        g.phase.shown(unsafe { GetTickCount() }, relocated);
        true
    });
    if shown != Some(true) {
        overlay::hide_gesture(hwnd, id);
    }
}
