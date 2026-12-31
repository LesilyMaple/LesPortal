use super::{
    PanelActivation,
    file_preview::Focus,
    foreground::Previous,
    hotkey,
    selection::{NativeSelection, Stamp, TrayWatch},
};
use crate::library::{
    Command, CommandSender, ContextFields, PanelContext, SelectionPermit, SelectionTrigger,
};
use std::{
    sync::{Arc, Mutex, TryLockError, mpsc},
    time::{Duration, Instant},
};
use windows::Win32::{System::Com::*, UI::Accessibility::*};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER, GetLastError, HANDLE, HWND, MAX_PATH},
    System::Threading::*,
    UI::WindowsAndMessaging::*,
};

pub(crate) mod copy;
pub(super) mod files;
mod items;
#[cfg(test)]
mod tests;
mod text;

// The GPUI settings and the dedicated registered-hotkey thread share this snapshot.
static PANEL_FIELDS: Mutex<ContextFields> = Mutex::new(ContextFields {
    app: false,
    selection: false,
    files: false,
    paste: false,
    handoff: false,
    foreground_target: false,
});

fn panel_fields() -> ContextFields {
    *PANEL_FIELDS.lock().unwrap()
}

pub(super) fn needs_foreground_target() -> bool {
    panel_fields().foreground_target
}

pub(super) fn needs_selection() -> bool {
    panel_fields().needs_selection()
}

pub(super) fn set_panel_fields(fields: ContextFields) {
    *PANEL_FIELDS.lock().unwrap() = fields;
}

#[derive(Clone, Debug, Default)]
pub(crate) struct WindowTargets {
    pub paste: Option<super::paste::Target>,
    pub foreground: Option<super::foreground::ForegroundTarget>,
    pub(super) files: Option<files::Snapshot>,
}

fn pin_shell(target: Option<hotkey::Target>) -> Option<Focus> {
    let target = target.filter(|t| t.captured.elapsed() < CAPTURE_BUDGET)?;
    Focus::pin(target.window, target.pid)
}

impl WindowTargets {
    pub(crate) fn panel_files(&self) -> &[String] {
        self.files.as_ref().map_or(&[], |files| files.paths())
    }

    pub(crate) fn copied_files(&self) -> bool {
        self.files.as_ref().is_some_and(files::Snapshot::copied)
    }

    pub(crate) fn clear_files(&mut self) {
        self.files = None;
    }

    pub(crate) fn selected_files(&self, source: &super::foreground::Source) -> Vec<String> {
        self.files
            .as_ref()
            .and_then(|files| files.verify(source))
            .unwrap_or_default()
    }
}

// Each trigger supplies the same capability request and its own pinned
// origin. A file grant never counts as permission to read selected text.
pub(super) struct SelectionPlan {
    text: bool,
    files: bool,
    shell: Option<Focus>,
    source: Option<Source>,
}

impl SelectionPlan {
    pub(super) fn focused(
        fields: ContextFields,
        stamp: Option<Stamp>,
        shell: Option<Focus>,
    ) -> Self {
        Self {
            text: fields.selection,
            files: fields.files,
            shell,
            source: stamp.map(Source::Focused),
        }
    }

    pub(super) fn requested(&self) -> bool {
        self.text || self.files || self.shell.is_some()
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct TargetContext {
    pub windows: WindowTargets,
    pub application: Option<String>,
    pub selected_text: Option<String>,
    pub unavailable: Option<String>,
}
impl From<TargetContext> for PanelContext {
    fn from(c: TargetContext) -> Self {
        Self {
            palette_text: None,
            windows: c.windows,
            app: c.application,
            selection: c.selected_text,
            unavailable: c.unavailable,
        }
    }
}
pub(super) const CAPTURE_BUDGET: Duration = Duration::from_millis(250);
const TRAY_OPEN_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) struct PanelRequest {
    previous: Previous,
    activation: Option<PanelActivation>,
    fields: ContextFields,
    target: Option<hotkey::Target>,
    open_menu_by: Option<Instant>,
    application: Option<String>,
    tray_selection: Option<TraySource>,
    shell: Option<Focus>,
    windows: WindowTargets,
}

impl PanelRequest {
    pub(crate) fn activation(&self) -> PanelActivation {
        self.activation
            .clone()
            .expect("only armed panel requests are dispatched")
    }

    pub(super) fn previous(&self) -> Previous {
        self.previous
    }

    pub(super) fn arm(&mut self, activation: PanelActivation) {
        self.activation = Some(activation);
    }

    pub(super) fn open_tray(&self, hwnd: usize) {
        if let Some(foreground) = &self.windows.foreground {
            foreground.open_tray(hwnd);
        }
    }

    pub(super) fn pinned(
        target: Option<hotkey::Target>,
        foreground: Option<super::foreground::ForegroundTarget>,
    ) -> Self {
        Self {
            previous: Previous::current(),
            activation: None,
            windows: WindowTargets {
                paste: None,
                foreground,
                files: None,
            },
            fields: panel_fields(),
            target,
            open_menu_by: None,
            application: None,
            // Pin before queuing the request. Even without a path consumer the
            // panel can show the names supplied by a verified Shell view.
            shell: pin_shell(target),
            tray_selection: None,
        }
    }

    pub(super) fn tray() -> Self {
        let open_menu_by = Instant::now() + TRAY_OPEN_TIMEOUT;
        let previous = Previous::current();
        let fields = panel_fields();
        let foreground = fields
            .foreground_target
            .then(super::foreground::ForegroundTarget::capture);
        let target = hotkey::Target::foreground();
        let tray_selection = target
            .filter(|_| fields.selection)
            .and_then(|t| TraySource::pin(t.stamp?, t.captured, open_menu_by));
        let application = if fields.app {
            target.and_then(|t| process_name(t.pid))
        } else {
            None
        };
        Self {
            previous,
            activation: None,
            windows: WindowTargets {
                foreground,
                files: None,
                paste: target
                    .filter(|_| fields.paste)
                    .and_then(|t| super::paste::Target::pin(t.window, t.pid)),
            },
            fields,
            target,
            open_menu_by: Some(open_menu_by),
            application,
            shell: pin_shell(target),
            tray_selection,
        }
    }

    pub(super) fn menu_opened(mut self) -> Option<Self> {
        if Instant::now() >= self.open_menu_by? {
            return None;
        }
        // Only pre-menu waiting expires. A live menu owns the source until the
        // user chooses an item, dismisses it or the window closes.
        self.tray_selection = self
            .tray_selection
            .filter(|source| source.opened.try_send(()).is_ok());
        Some(self)
    }

    pub(crate) async fn resolve(self, commands: CommandSender) -> Option<TargetContext> {
        let current = panel_fields();
        let fields = ContextFields {
            handoff: false,
            foreground_target: self.fields.foreground_target && current.foreground_target,
            app: self.fields.app && current.app,
            selection: self.fields.selection && current.selection,
            files: self.fields.files && current.files,
            paste: self.fields.paste && current.paste,
        };
        let (tx, rx) = async_channel::bounded(1);
        let activation = self.activation();
        if self.shell.is_some_and(|focus| {
            !activation.previous().matches(focus.root) || activation.check(0).is_err()
        }) {
            return None;
        }
        let authority = SelectionAuthority::new(commands, SelectionTrigger::Panel);
        if self.open_menu_by.is_some() {
            let snapshot = TargetContext {
                windows: WindowTargets {
                    paste: self.windows.paste.filter(|_| fields.paste),
                    foreground: self.windows.foreground.filter(|_| fields.foreground_target),
                    ..Default::default()
                },
                application: self.application.filter(|_| fields.app),
                ..Default::default()
            };
            let plan = SelectionPlan {
                text: fields.selection,
                files: fields.files,
                shell: self.shell,
                source: self.tray_selection.map(Source::Tray),
            };
            TargetContext::read_pinned(snapshot, plan, Instant::now(), authority, move |result| {
                let _ = tx.try_send(result);
            });
        } else {
            TargetContext::from_trigger(
                fields,
                self.target,
                self.shell,
                authority,
                move |mut result| {
                    result.windows.foreground =
                        self.windows.foreground.filter(|_| fields.foreground_target);
                    let _ = tx.try_send(result);
                },
            );
        }
        let result = rx.recv().await.ok()?;
        (activation.is_latest()
            && result
                .windows
                .files
                .as_ref()
                .is_none_or(|f| activation.previous().matches(f.root())))
        .then_some(result)
    }
}

impl TargetContext {
    pub(crate) fn capture() -> Self {
        Self::capture_fields(panel_fields())
    }
    pub(super) fn at_trigger(
        fields: ContextFields,
        target: Option<hotkey::Target>,
        authorize: SelectionAuthority,
        done: impl FnOnce(Self) + Send + 'static,
    ) {
        let shell = if fields.files {
            pin_shell(target)
        } else {
            None
        };
        Self::from_trigger(fields, target, shell, authorize, done);
    }

    fn from_trigger(
        fields: ContextFields,
        target: Option<hotkey::Target>,
        shell: Option<Focus>,
        authorize: SelectionAuthority,
        done: impl FnOnce(Self) + Send + 'static,
    ) {
        let mut snapshot = Self {
            windows: WindowTargets {
                paste: target
                    .filter(|t| fields.paste && t.captured.elapsed() < CAPTURE_BUDGET)
                    .and_then(|t| super::paste::Target::pin(t.window, t.pid)),
                foreground: None,
                files: None,
            },
            ..Default::default()
        };
        if !fields.app && !fields.needs_selection() && shell.is_none() {
            done(snapshot);
            return;
        }
        let Some(target) = target.filter(|t| {
            let mut pid = 0;
            t.captured.elapsed() < CAPTURE_BUDGET
                && unsafe { GetWindowThreadProcessId(t.window as HWND, &mut pid) } != 0
                && pid == t.pid
        }) else {
            snapshot.unavailable = Some(lesportal_ui::zh!("context.changedBefore").into());
            done(snapshot);
            return;
        };
        if fields.app {
            snapshot.application = process_name(target.pid);
        }
        let plan = SelectionPlan::focused(fields, target.stamp, shell);
        Self::read_pinned(snapshot, plan, target.captured, authorize, done);
    }

    pub(super) fn read_pinned(
        snapshot: Self,
        plan: SelectionPlan,
        started: Instant,
        authorize: SelectionAuthority,
        done: impl FnOnce(Self) + Send + 'static,
    ) {
        if !plan.requested() {
            done(snapshot);
            return;
        }
        let job = CaptureWork {
            plan,
            authorize,
            snapshot,
            started,
            done: Box::new(done),
        };
        static CAPTURES: Worker<CaptureWork> = Worker::new("lesportal-context", 2, capture_jobs);
        if let Err((job, reason)) = CAPTURES.enqueue(job) {
            (job.done)(job.snapshot.with_read_result(Err(reason.into())));
        }
    }

    fn capture_fields(fields: ContextFields) -> Self {
        let (mut snapshot, selection) = Self::foreground(fields);
        // This entry is used by a button in the Host, which already has focus.
        if selection.is_some() {
            snapshot.unavailable = Some(lesportal_ui::zh!("context.useGlobal").into());
        }
        snapshot
    }
    fn foreground(fields: ContextFields) -> (Self, Option<(usize, u32)>) {
        let mut snapshot = Self::default();
        if !fields.app && !fields.selection {
            return (snapshot, None);
        }
        let hwnd = unsafe { GetForegroundWindow() };
        let mut pid = 0;
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
        if hwnd.is_null() || pid == 0 || pid == std::process::id() {
            snapshot.unavailable = Some(lesportal_ui::zh!("context.noTarget").into());
            return (snapshot, None);
        }
        if fields.app {
            snapshot.application = process_name(pid);
        }
        (snapshot, fields.selection.then_some((hwnd as usize, pid)))
    }
}
struct CaptureWork {
    plan: SelectionPlan,
    authorize: SelectionAuthority,
    snapshot: TargetContext,
    started: Instant,
    done: Box<dyn FnOnce(TargetContext) + Send>,
}
impl TargetContext {
    fn with_read_result(mut self, text: ReadResult) -> Self {
        match text {
            Ok(s) => self.selected_text = s,
            Err(reason) => self.unavailable = Some(reason),
        }
        self
    }
}

#[derive(Clone)]
pub(super) struct SelectionAuthority {
    copied: Arc<std::sync::atomic::AtomicBool>,
    commands: CommandSender,
    trigger: SelectionTrigger,
}

impl SelectionAuthority {
    pub(super) fn new(commands: CommandSender, trigger: SelectionTrigger) -> Self {
        Self {
            commands,
            trigger,
            copied: Default::default(),
        }
    }

    fn permit(self, deadline: Instant) -> Result<Option<SelectionPermit>, String> {
        if Instant::now() >= deadline {
            return Err(lesportal_ui::zh!("context.timedOut").into());
        }
        let (reply, response) = mpsc::sync_channel(1);
        let sent = Instant::now();
        self.commands
            .send(Command::SelectionNeeded {
                trigger: self.trigger,
                reply,
            })
            .map_err(|_| lesportal_ui::zh!("context.serviceFailed"))?;
        response
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .inspect(|_| crate::performance::Stage::SelectionPermit.record(sent))
            .map_err(|error| match error {
                mpsc::RecvTimeoutError::Timeout => {
                    crate::performance::Stage::SelectionTimeout.record(sent);
                    lesportal_ui::zh!("context.timedOut")
                }
                mpsc::RecvTimeoutError::Disconnected => lesportal_ui::zh!("context.serviceFailed"),
            })?
    }
}
type ReadResult = Result<Option<String>, String>;

enum Source {
    Focused(Stamp),
    Tray(TraySource),
}
pub(super) fn process_name(pid: u32) -> Option<String> {
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let name = process_name_from_handle(handle);
    unsafe {
        CloseHandle(handle);
    }
    name
}

pub(super) fn process_name_from_handle(handle: HANDLE) -> Option<String> {
    let query = |buf: &mut [u16]| {
        let mut len = buf.len() as u32;
        if unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) } == 0 {
            Err(unsafe { GetLastError() })
        } else {
            Ok(len as usize)
        }
    };
    let mut short = [0; MAX_PATH as usize];
    let mut long;
    let path = match query(&mut short) {
        Ok(len) => &short[..len],
        Err(ERROR_INSUFFICIENT_BUFFER) => {
            long = vec![0; 32768];
            let len = query(&mut long).ok()?;
            &long[..len]
        }
        Err(_) => return None,
    };
    let path = String::from_utf16_lossy(path);
    std::path::Path::new(&path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
}

/// Keep a single bounded worker per service. If a receiver has gone away, the next
/// request creates a replacement. A busy input hook never waits for the queue lock.
struct Worker<T> {
    sender: Mutex<Option<mpsc::SyncSender<T>>>,
    name: &'static str,
    capacity: usize,
    run: fn(mpsc::Receiver<T>),
}

impl<T: Send + 'static> Worker<T> {
    const fn new(name: &'static str, capacity: usize, run: fn(mpsc::Receiver<T>)) -> Self {
        Self {
            sender: Mutex::new(None),
            name,
            capacity,
            run,
        }
    }

    fn enqueue(&self, mut job: T) -> Result<(), (T, &'static str)> {
        let mut sender = match self.sender.try_lock() {
            Ok(sender) => sender,
            Err(TryLockError::WouldBlock) => return Err((job, lesportal_ui::zh!("context.busy"))),
            Err(TryLockError::Poisoned(error)) => error.into_inner(),
        };
        if let Some(worker) = sender.as_ref() {
            match worker.try_send(job) {
                Ok(()) => return Ok(()),
                Err(mpsc::TrySendError::Full(job)) => {
                    return Err((job, lesportal_ui::zh!("context.busy")));
                }
                Err(mpsc::TrySendError::Disconnected(returned)) => job = returned,
            }
        }
        sender.take();
        let (tx, rx) = mpsc::sync_channel(self.capacity);
        let run = self.run;
        if std::thread::Builder::new()
            .name(self.name.into())
            .spawn(move || run(rx))
            .is_err()
        {
            return Err((job, lesportal_ui::zh!("context.serviceFailed")));
        }
        match tx.try_send(job) {
            Ok(()) => {
                *sender = Some(tx);
                Ok(())
            }
            Err(mpsc::TrySendError::Full(job)) => Err((job, lesportal_ui::zh!("context.busy"))),
            Err(mpsc::TrySendError::Disconnected(job)) => {
                Err((job, lesportal_ui::zh!("context.serviceFailed")))
            }
        }
    }
}

fn capture_jobs(jobs: mpsc::Receiver<CaptureWork>) {
    for job in jobs {
        let deadline = job.started + CAPTURE_BUDGET;
        let mut snapshot = job.snapshot;
        let plan = job.plan;
        let stamp = match &plan.source {
            Some(Source::Focused(stamp)) => Some(*stamp),
            _ => None,
        };
        // All providers share one deadline. A verified file set wins. Merely
        // recognizing a Shell host or a list does not suppress a text selection.
        if plan.files || plan.shell.is_some() {
            snapshot.windows.files = files::capture(
                plan.shell,
                stamp.filter(|_| plan.files),
                deadline,
                job.authorize.clone(),
            );
        }
        if snapshot.windows.files.is_none() && plan.text {
            let text = match &plan.source {
                _ if Instant::now() >= deadline => Err(lesportal_ui::zh!("context.expired").into()),
                Some(Source::Focused(s)) if !s.current() => {
                    Err(lesportal_ui::zh!("context.selectionUnverified").into())
                }
                Some(source) => selected_text(source, deadline, job.authorize),
                None => Err(lesportal_ui::zh!("context.selectionUnverified").into()),
            };
            snapshot = snapshot.with_read_result(text);
        }
        (job.done)(snapshot);
    }
}

struct Request {
    deadline: Instant,
    authorize: SelectionAuthority,
    reply: mpsc::SyncSender<ReadResult>,
}

fn selected_text(source: &Source, deadline: Instant, authorize: SelectionAuthority) -> ReadResult {
    static WORK: Worker<(Stamp, Request)> = Worker::new("lesportal-selection", 1, selection_jobs);
    let (tx, rx) = mpsc::sync_channel(1);
    let request = Request {
        deadline,
        authorize,
        reply: tx,
    };
    match source {
        Source::Focused(stamp) => WORK
            .enqueue((*stamp, request))
            .map_err(|(_, reason)| reason)?,
        Source::Tray(source) => source
            .read
            .try_send(request)
            .map_err(|_| lesportal_ui::zh!("context.useGlobal"))?,
    }
    rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|err| match err {
            mpsc::RecvTimeoutError::Timeout => lesportal_ui::zh!("context.timedOut"),
            mpsc::RecvTimeoutError::Disconnected => lesportal_ui::zh!("context.serviceFailed"),
        })?
}

// Keep UIA objects in their original MTA. Opening the menu captures only the
// element and range. Dropping the sender on dismissal immediately releases them.
struct TraySource {
    opened: mpsc::SyncSender<()>,
    read: mpsc::SyncSender<Request>,
}

struct TrayPin {
    opened: mpsc::Receiver<()>,
    open_menu_by: Instant,
    watch: Arc<TrayWatch>,
    deadline: Instant,
    read: mpsc::Receiver<Request>,
}

impl TraySource {
    fn pin(stamp: Stamp, started: Instant, open_menu_by: Instant) -> Option<Self> {
        static PINS: Worker<TrayPin> = Worker::new("lesportal-tray-selection", 1, tray_jobs);
        let (opened, opening) = mpsc::sync_channel(1);
        let (read, requests) = mpsc::sync_channel(1);
        PINS.enqueue(TrayPin {
            opened: opening,
            open_menu_by,
            watch: TrayWatch::start(stamp),
            deadline: started + CAPTURE_BUDGET,
            read: requests,
        })
        .ok()?;
        Some(Self { opened, read })
    }
}

/// Keep UI Automation on its own MTA. Shell views are opened on the other
/// apartment and only a boolean about the focused role crosses this boundary.
pub(super) struct ExplorerFocus(Worker<(u32, Instant, mpsc::SyncSender<Option<bool>>)>);

impl ExplorerFocus {
    pub(super) fn new() -> Self {
        Self(Worker::new("preview-focus", 1, |requests| {
            let mut session = None;
            for (pid, deadline, reply) in requests {
                let result = SelectionApi::get(&mut session, deadline)
                    .and_then(|read| read.explorer_item(pid));
                if result.is_err() {
                    session = None;
                }
                let _ = reply.try_send(result.ok());
            }
        }))
    }

    pub(super) fn on_item(&self, pid: u32) -> Result<(), &'static str> {
        let (tx, rx) = mpsc::sync_channel(1);
        let timeout = Duration::from_millis(260);
        self.0
            .enqueue((pid, Instant::now() + timeout, tx))
            .map_err(|_| "preview_focus_busy")?;
        match rx.recv_timeout(timeout) {
            Ok(Some(true)) => Ok(()),
            Ok(Some(false)) => Err("preview_not_list"),
            _ => Err("preview_focus_unavailable"),
        }
    }
}

struct Mta;
impl Drop for Mta {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

struct SelectionApi {
    api: IUIAutomation2,
    // Release the interface before uninitializing its apartment.
    _mta: Mta,
}

impl SelectionApi {
    fn open() -> Result<Self, String> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(|_| lesportal_ui::zh!("context.unavailable"))?;
        let mta = Mta;
        let api: IUIAutomation2 =
            unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) }
                .map_err(|_| lesportal_ui::zh!("context.unavailable"))?;
        Ok(Self { api, _mta: mta })
    }

    fn get(slot: &mut Option<Self>, deadline: Instant) -> Result<SelectionRead<'_>, String> {
        if Instant::now() >= deadline {
            return Err(lesportal_ui::zh!("context.expired").into());
        }
        let session = match slot {
            Some(session) => session,
            slot @ None => slot.insert(Self::open()?),
        };
        Ok(SelectionRead {
            api: &session.api,
            deadline,
        })
    }
}

fn selection_jobs(requests: mpsc::Receiver<(Stamp, Request)>) {
    let mut session = None;
    for (stamp, request) in requests {
        let result = (|| {
            let Some(permit) = request.authorize.clone().permit(request.deadline)? else {
                return Ok(None);
            };
            let reader = SelectionApi::get(&mut session, request.deadline)?;
            reader.focused_text(stamp, permit, &request.authorize)
        })();
        let _ = request.reply.try_send(result);
    }
}

fn tray_jobs(requests: mpsc::Receiver<TrayPin>) {
    let mut session = None;
    for pin in requests {
        // A native edit supplies bounded, stable offsets at mouse-down. Use
        // those even if the menu took focus before the UIA worker was scheduled.
        let anchor = match pin.watch.native_range() {
            NativeSelection::Protected => Err(lesportal_ui::zh!("context.protected").into()),
            NativeSelection::Range(_) => Ok(None),
            NativeSelection::Unavailable => {
                SelectionApi::get(&mut session, pin.deadline).and_then(|reader| {
                    let mut anchor = reader.anchor(pin.watch.stamp, false)?;
                    // Retain independent endpoints even if a provider reuses its
                    // selection object for the next GetSelection call.
                    anchor.range = reader
                        .call(lesportal_ui::zh!("context.rangeFailed"), || unsafe {
                            anchor.range.Clone()
                        })?;
                    Ok(Some(anchor))
                })
            }
        };
        if pin
            .opened
            .recv_timeout(pin.open_menu_by.saturating_duration_since(Instant::now()))
            .is_err()
        {
            continue;
        }
        let Ok(request) = pin.read.recv() else {
            continue;
        };
        let result = (|| {
            let Some(permit) = request.authorize.permit(request.deadline)? else {
                return Ok(None);
            };
            let reader = SelectionApi::get(&mut session, request.deadline)?;
            let anchor = match anchor? {
                Some(anchor) => anchor,
                None => reader.native_anchor(&pin.watch)?,
            };
            reader.text(&anchor, || pin.watch.current(), false, permit)
        })()
        .map_err(|reason| format!("{reason}。{}", lesportal_ui::zh!("context.useGlobal")));
        let _ = request.reply.try_send(result);
    }
}

struct Anchor {
    stamp: Stamp,
    element: IUIAutomationElement,
    hit: Option<IUIAutomationElement>,
    // A link or text node can have focus while its document owns the range.
    document: Option<IUIAutomationElement>,
    pattern: IUIAutomationTextPattern,
    range: IUIAutomationTextRange,
}

struct SelectionRead<'a> {
    api: &'a IUIAutomation2,
    deadline: Instant,
}

impl SelectionRead<'_> {
    fn explorer_item(&self, pid: u32) -> Result<bool, String> {
        // A label inside an Explorer item can receive accessibility focus.
        // Do not walk up from an editor, a combo box or any unknown control.
        let role = |e: &IUIAutomationElement| unsafe {
            if self.call("preview_focus", || e.CurrentProcessId())? as u32 != pid {
                return Ok(None);
            }
            self.call("preview_focus", || e.CurrentControlType())
                .map(Some)
        };
        let focused = self.call("preview_focus", || unsafe { self.api.GetFocusedElement() })?;
        let mut kind = role(&focused)?;
        if kind == Some(UIA_TextControlTypeId) || kind == Some(UIA_ImageControlTypeId) {
            let walker = self.call("preview_focus", || unsafe { self.api.ControlViewWalker() })?;
            let parent = self.call("preview_focus", || unsafe {
                walker.GetParentElement(&focused)
            })?;
            kind = role(&parent)?;
            return Ok(
                kind == Some(UIA_ListItemControlTypeId) || kind == Some(UIA_DataItemControlTypeId)
            );
        }
        Ok(kind.is_some_and(|role| {
            [
                UIA_ListItemControlTypeId,
                UIA_ListControlTypeId,
                UIA_DataItemControlTypeId,
                UIA_DataGridControlTypeId,
            ]
            .contains(&role)
        }))
    }

    fn call<T>(
        &self,
        failure: &'static str,
        action: impl FnOnce() -> windows::core::Result<T>,
    ) -> Result<T, String> {
        self.with_timeout(|| action().map_err(|_| failure.into()))
    }

    fn with_timeout<T>(&self, action: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let remaining = self
            .deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .min(150) as u32;
        if remaining == 0 {
            return Err(lesportal_ui::zh!("context.timedOut").into());
        }
        unsafe {
            self.api
                .SetConnectionTimeout(remaining)
                .and_then(|_| self.api.SetTransactionTimeout(remaining))
        }
        .map_err(|_| lesportal_ui::zh!("context.unavailable"))?;
        if Instant::now() >= self.deadline {
            return Err(lesportal_ui::zh!("context.timedOut").into());
        }
        let result = action();
        if Instant::now() >= self.deadline {
            return Err(lesportal_ui::zh!("context.timedOut").into());
        }
        result
    }

    fn check_element(&self, element: &IUIAutomationElement, stamp: Stamp) -> Result<(), String> {
        if self.call(lesportal_ui::zh!("context.leftApp"), || unsafe {
            element.CurrentProcessId()
        })? != stamp.pid as i32
        {
            return Err(lesportal_ui::zh!("context.leftApp").into());
        }
        if self
            .call(lesportal_ui::zh!("context.protected"), || unsafe {
                element.CurrentIsPassword()
            })?
            .as_bool()
        {
            return Err(lesportal_ui::zh!("context.protected").into());
        }
        Ok(())
    }
}

// Timeout configuration and provider metadata calls may stall. Recheck native
// protection, source identity and consent at the point where GetText is entered.
fn read_body<T>(
    stamp: Stamp,
    current: impl FnOnce() -> bool,
    permitted: impl FnOnce() -> bool,
    deadline: Instant,
    read: impl FnOnce() -> windows::core::Result<T>,
) -> Result<Option<T>, String> {
    if !current() {
        return Err(lesportal_ui::zh!("context.changedDuring").into());
    }
    stamp.ensure_readable()?;
    if Instant::now() >= deadline {
        return Err(lesportal_ui::zh!("context.timedOut").into());
    }
    if !permitted() {
        return Ok(None);
    }
    read()
        .map(Some)
        .map_err(|_| lesportal_ui::zh!("context.readFailed").into())
}
