mod child;
mod clipboard;
mod dispatch;
mod force_stop;
mod foreground;
mod receipts;
mod script_editor;
mod script_icons;
#[cfg(test)]
mod tests;
use child::Child;
pub(crate) use clipboard::ClipboardReply;
pub(crate) use dispatch::PublicCall;
use force_stop::ForceProcess;
pub(crate) use force_stop::ForceStopState;

use std::{
    collections::{BTreeMap, VecDeque},
    ffi::OsStr,
    io::{self, Write},
    os::windows::io::AsHandle,
    process::{self, ExitStatus},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use lesportal_protocol::{
    ActionDefinition, FEATURES, Frame, HOST_API, Manifest, Message,
    pipe::{PIPE_PREFIX, Server},
    read_frame, write_frame,
};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    catalog::{ProcessIdentity, RuntimePackage},
    performance::{CallTiming, Stage},
    plugin_process::host_log,
};

const POLL: Duration = Duration::from_millis(25);
const HANDSHAKE: Duration = Duration::from_secs(10);
const ACK: Duration = Duration::from_secs(3);
const RESULT: Duration = Duration::from_secs(120);
pub(crate) const EXIT_GRACE: Duration = Duration::from_secs(2);
const HISTORY_LIMIT: usize = 100;
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SessionPhase {
    Starting,
    Handshaking { pid: u32 },
    Ready { pid: u32 },
    Failed(String),
    Exited { pid: u32, status: String },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ExecutionState {
    Queued,
    Pending,
    Running,
    CancelRequested,
    Cancelled,
    InteractionDismissed,
    Succeeded(Arc<Value>),
    Failed {
        namespace: String,
        code: String,
        message: String,
        acknowledged: bool,
    },
    Interrupted,
    ForceStopped,
    OutcomeUnknown,
}

impl ExecutionState {
    pub(crate) fn active(&self) -> bool {
        matches!(
            self,
            Self::Queued | Self::Pending | Self::Running | Self::CancelRequested
        )
    }
    pub(crate) fn affected_by_force(&self) -> bool {
        self.active() || matches!(self, Self::OutcomeUnknown)
    }

    pub(crate) fn label(&self) -> String {
        match self {
            Self::Queued => "排队中".into(),
            Self::Pending => "等待接受".into(),
            Self::Running => "执行中".into(),
            Self::CancelRequested => "取消请求已发出，等待安全检查点".into(),
            Self::Cancelled | Self::InteractionDismissed => "已取消".into(),
            Self::Succeeded(_) => "已完成".into(),
            Self::Failed { code, message, .. } => format!("失败 · {code} · {message}"),
            Self::Interrupted => "运行环境已中断".into(),
            Self::ForceStopped => "已强制中断".into(),
            Self::OutcomeUnknown => "结果待核实".into(),
        }
    }

    fn platform_error(code: &str, message: impl Into<String>) -> Self {
        Self::Failed {
            namespace: "platform".into(),
            code: code.into(),
            message: message.into(),
            acknowledged: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Execution {
    pub id: String,
    pub action_id: String,
    pub result: Option<crate::catalog::activity::SessionResult>,
    pub state: ExecutionState,
}

impl Execution {
    fn request_cancellation(&mut self, stopping: &StopSignal) {
        if self.state == ExecutionState::Queued {
            self.state = ExecutionState::Cancelled;
        } else {
            stopping
                .pending_cancellations
                .lock()
                .unwrap()
                .insert(self.id.clone());
            self.state = ExecutionState::CancelRequested;
        }
    }

    pub(crate) fn result_current(&self) -> bool {
        self.result.as_ref().is_some_and(|result| result.current())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SessionSnapshot {
    pub revision: u64,
    pub runtime_id: String,
    pub generation: u64,
    pub phase: SessionPhase,
    pub process: Option<ProcessIdentity>,
    pub force_stop: Option<ForceStopState>,
    pub unresolved_process_alive: bool,
    pub background: bool,
    pub background_settings_request: Option<String>,
    pub paste_notices: VecDeque<(String, &'static str)>,
    pub health: Option<String>,
    pub(crate) entrypoint_rejected: bool,
    write_closed: bool,
    upgrade_force: bool,
    task_force: bool,
    // Bind a verified process exit to the executions listed in this confirmation.
    force_executions: Vec<String>,
    pub executions: Vec<Execution>,
}

impl SessionSnapshot {
    fn starting(instance: &Instance) -> Self {
        Self {
            revision: 1,
            runtime_id: instance.runtime_id.clone(),
            generation: instance.generation,
            phase: SessionPhase::Starting,
            process: None,
            force_stop: None,
            unresolved_process_alive: false,
            upgrade_force: false,
            task_force: false,
            force_executions: Vec::new(),
            background: false,
            background_settings_request: None,
            paste_notices: VecDeque::new(),
            health: None,
            entrypoint_rejected: false,
            write_closed: false,
            executions: Vec::new(),
        }
    }

    pub(crate) fn ready_for_calls(&self) -> bool {
        matches!(self.phase, SessionPhase::Ready { .. }) && !self.write_closed
    }

    pub(crate) fn ready_for_runtime(&self, runtime: &str) -> bool {
        self.runtime_id == runtime && self.ready_for_calls()
    }

    pub(crate) fn running_action(&self, execution: &str) -> Option<&str> {
        self.executions
            .iter()
            .find(|e| e.id == execution && e.state == ExecutionState::Running)
            .map(|e| e.action_id.as_str())
    }

    pub(crate) fn confirmed_force_for(&self, id: &str) -> bool {
        self.force_stop == Some(ForceStopState::Stopped)
            && self
                .force_executions
                .iter()
                .any(|execution| execution == id)
    }

    pub(crate) fn task_force_result(&self) -> Option<&ForceStopState> {
        self.task_force
            .then_some(self.force_stop.as_ref())
            .flatten()
    }
    fn add_execution(
        &mut self,
        execution: Execution,
        awaiting_feedback: &std::collections::BTreeSet<String>,
    ) {
        // New entries are admitted only when the previous call is terminal.
        if self.executions.len() >= HISTORY_LIMIT
            && let Some(index) = self
                .executions
                .iter()
                .position(|e| !e.state.active() && !awaiting_feedback.contains(&e.id))
        {
            self.executions.remove(index);
        }
        self.executions.push(execution);
        self.revision += 1;
    }

    fn set_phase(&mut self, phase: SessionPhase) {
        self.phase = phase;
        self.revision += 1;
    }

    fn set_force_stop(&mut self, next: ForceStopState) {
        if self.force_stop.as_ref() != Some(&next) {
            host_log(format_args!(
                "event={} runtime_id={} result={next:?}",
                if self.task_force {
                    "task_force_stop"
                } else if self.upgrade_force {
                    "upgrade_force_stop"
                } else {
                    "uninstall_force_stop"
                },
                self.runtime_id
            ));
            self.force_stop = Some(next);
            self.revision += 1;
        }
    }
}

type Shared = Arc<Mutex<SessionSnapshot>>;

pub(crate) struct ProcessExitDiagnostic {
    pub category: String,
    pub level: &'static str,
}

#[derive(Default)]
struct ExitContext {
    stop_requested: bool,
    cleanup_terminated: bool,
}

impl ExitContext {
    fn diagnostic(
        &self,
        status: ExitStatus,
        explicitly_stopped: bool,
    ) -> Option<ProcessExitDiagnostic> {
        // Windows supplies a DWORD, including exception codes with the high bit set.
        let code = status.code()? as u32;
        let (category, level) = if explicitly_stopped {
            ("PLUGIN_FORCE_STOPPED", "warn")
        } else if self.cleanup_terminated && code == child::CLEANUP_EXIT_CODE {
            ("PLUGIN_HOST_TERMINATED", "warn")
        } else if self.stop_requested && code == 0 {
            ("PLUGIN_STOPPED", "info")
        } else if self.stop_requested {
            ("PLUGIN_STOP_ERROR", "error")
        } else if code == 0 {
            ("PLUGIN_EXITED", "info")
        } else {
            ("PLUGIN_EXIT_ERROR", "error")
        };
        Some(ProcessExitDiagnostic {
            category: format!("{category}_0x{code:08X}"),
            level,
        })
    }
}

// These queues are always taken in full. Each cross-thread enqueue contributes
// one timestamp, even when the same batch also contains worker-local replies.
struct TransferQueue<T> {
    items: VecDeque<T>,
    queued_at: Vec<Instant>,
}

impl<T> Default for TransferQueue<T> {
    fn default() -> Self {
        Self {
            items: VecDeque::new(),
            queued_at: Vec::new(),
        }
    }
}

impl<T> std::ops::Deref for TransferQueue<T> {
    type Target = VecDeque<T>;

    fn deref(&self) -> &Self::Target {
        &self.items
    }
}

impl<T> TransferQueue<T> {
    fn enqueue(&mut self, message: T) {
        self.queued_at.push(Instant::now());
        self.items.push_back(message);
    }

    fn take(queue: &Mutex<Self>, stage: Stage) -> Vec<T> {
        let (batch, taken) = {
            let mut queue = queue.lock().unwrap();
            if queue.is_empty() {
                return Vec::new();
            }
            (std::mem::take(&mut *queue), Instant::now())
        };
        // All items left the queue together. Neither the metrics lock nor any
        // later processing or IPC work contributes to their wait.
        stage.record_batch(&batch.queued_at, taken);
        batch.items.into()
    }
}

pub(crate) type ManagerWake = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct StopSignal {
    manager_wake: Option<ManagerWake>,
    // Keep a disconnected process available for review only while a user cancellation
    // still lacks a terminal receipt. Each execution releases its own hold.
    pending_cancellations: Mutex<std::collections::BTreeSet<String>>,
    risk: Mutex<DispatchRisk>,
    desired_background: AtomicBool,
    clipboard: Mutex<Option<clipboard::Pending>>,
    public_calls: Mutex<TransferQueue<PublicCall>>,
    ai_requests: Mutex<TransferQueue<Message>>,
    script_requests: Mutex<TransferQueue<Message>>,
    script_icons: Mutex<script_icons::Transfer>,
    editor_ready: AtomicBool,
    editor: Mutex<Option<script_editor::EditorStream>>,
    capability_queries: Mutex<TransferQueue<(String, String)>>,
    diagnostics: Mutex<VecDeque<(String, String, Option<String>)>>,
    process_exit: Mutex<Option<ProcessExitDiagnostic>>,
    public_replies: Mutex<TransferQueue<Message>>,
    probe_succeeded: AtomicBool,
    published: AtomicBool,
    requested: AtomicBool,
    wait_for_exit: AtomicBool,
    app_draining: AtomicBool,
    unreaped: Mutex<Option<(Child, ExitContext)>>,
    force_process: Mutex<Option<ForceProcess>>,
}

impl StopSignal {
    fn enqueue_for_manager<T>(
        &self,
        mut queue: std::sync::MutexGuard<'_, TransferQueue<T>>,
        message: T,
    ) {
        queue.enqueue(message);
        drop(queue);
        if let Some(wake) = &self.manager_wake {
            wake();
        }
    }

    fn reply_local(&self, message: Message) {
        self.public_replies.lock().unwrap().items.push_back(message);
    }
}

#[derive(Clone)]
pub(crate) struct ScriptChordGrant {
    pub chord: lesportal_protocol::AppChord,
    pub revision: u64,
    pub current: Arc<Mutex<bool>>,
}

#[derive(Default)]
pub(crate) struct InvocationOrigin {
    // A read-only inspector can carry a policy snapshot for later user
    // decisions. This never grants privileged Host capabilities.
    pub policy_bound: bool,
    pub foreground_target: Option<crate::desktop::foreground::ForegroundTarget>,
    pub script_chord: Option<ScriptChordGrant>,
    pub surface: std::sync::Weak<crate::desktop::interaction::Origin>,
    pub paste: Option<crate::desktop::paste::Target>,
    pub foreground: Option<Arc<crate::desktop::foreground::Source>>,
}

// Chunks from separate requests can interleave on one pipe. A control message
// is a fence: never move text before an authorization, cancellation or result.
fn merge_ai_delta(queue: &mut VecDeque<Message>, request_id: &str, text: &str) -> bool {
    for queued in queue.iter_mut().rev() {
        let Message::AiChatDelta {
            request_id: previous,
            text: buffer,
        } = queued
        else {
            break;
        };
        if previous.as_str() != request_id {
            continue;
        }
        if buffer.len() + text.len() > 128 * 1024 {
            break;
        }
        buffer.push_str(text);
        return true;
    }
    false
}

struct Invocation {
    timing: CallTiming,
    origin: InvocationOrigin,
    foreground: Option<foreground::Launch>,
    id: String,
    action_id: String,
    input: Value,
    limit: usize,
    risk: Option<RiskReceipt>,
}

#[derive(Default)]
struct DispatchRisk {
    denied: u64,
    confirmation_required: u64,
}

#[derive(Clone, Copy)]
struct RiskReceipt {
    denied: u64,
    automatic: Option<u64>,
}

impl DispatchRisk {
    fn receipt(&self, individually_confirmed: bool) -> RiskReceipt {
        RiskReceipt {
            denied: self.denied,
            automatic: (!individually_confirmed).then_some(self.confirmation_required),
        }
    }

    fn valid(&self, receipt: RiskReceipt) -> bool {
        receipt.denied == self.denied
            && receipt
                .automatic
                .is_none_or(|generation| generation == self.confirmation_required)
    }

    fn update(&mut self, policy: &str) {
        match policy {
            "deny" => self.denied += 1,
            "confirm" => self.confirmation_required += 1,
            _ => {}
        }
    }
}

pub(crate) struct Session {
    state: Shared,
    actions: Vec<ActionDefinition>,
    modern: bool,
    requests: SyncSender<Invocation>,
    stopping: Arc<StopSignal>,
    worker: Option<JoinHandle<io::Result<()>>>,
}

impl Session {
    pub(crate) fn enable(
        package: RuntimePackage,
        manager_wake: Option<ManagerWake>,
    ) -> io::Result<Self> {
        Self::start(package, None, false, manager_wake)
    }

    pub(crate) fn standby(
        package: RuntimePackage,
        manager_wake: Option<ManagerWake>,
    ) -> io::Result<Self> {
        Self::start(package, None, true, manager_wake)
    }

    pub(crate) fn publish(&self) {
        self.stopping.published.store(true, Ordering::Release);
    }

    pub(crate) fn probe(package: RuntimePackage, from_schema: u32) -> io::Result<Self> {
        Self::start(package, Some(from_schema), false, None)
    }

    pub(crate) fn probe_succeeded(&self) -> bool {
        self.stopping.probe_succeeded.load(Ordering::Acquire)
    }

    fn start(
        mut package: RuntimePackage,
        probe_from: Option<u32>,
        standby: bool,
        manager_wake: Option<ManagerWake>,
    ) -> io::Result<Self> {
        let instance = Instance {
            probe_from,
            standby,
            plugin_id: package.manifest.plugin_id.clone(),
            runtime_id: Uuid::new_v4().to_string(),
            generation: NEXT_GENERATION.fetch_add(1, Ordering::Relaxed),
        };
        let state = Arc::new(Mutex::new(SessionSnapshot::starting(&instance)));
        let (requests, receiver) = mpsc::sync_channel(64);
        let stop = Arc::new(StopSignal {
            manager_wake,
            ..Default::default()
        });
        let actions = package.manifest.actions.clone();
        let modern = package.manifest.runtime.is_some();
        let worker_state = Arc::clone(&state);
        let worker_stop = Arc::clone(&stop);
        let worker = thread::Builder::new()
            .name("plugin-session".into())
            .spawn(move || {
                // The guarded entrypoint stays pinned through process exit. Hash it on this
                // session's thread before any process can start or receive an invocation.
                let checking = Instant::now();
                if let Err(error) = package.verify_entrypoint() {
                    let mut snapshot = worker_state.lock().unwrap();
                    snapshot.entrypoint_rejected = true;
                    snapshot.set_phase(SessionPhase::Failed(error.to_string()));
                    end_active(&mut snapshot, ExecutionState::Interrupted);
                    return Ok(());
                }
                if instance.probe_from.is_none() && !instance.standby {
                    Stage::EntrypointCheck.record(checking);
                }
                let result =
                    run_worker(&package, &instance, &receiver, &worker_state, &worker_stop);
                if let Err(error) = &result {
                    host_log(format_args!(
                        "event=session_failed runtime_id={} error={error}",
                        instance.runtime_id
                    ));
                    let mut snapshot = worker_state.lock().unwrap();
                    snapshot.set_phase(SessionPhase::Failed(error.to_string()));
                    end_active(&mut snapshot, ExecutionState::OutcomeUnknown);
                }
                end_active(
                    &mut worker_state.lock().unwrap(),
                    ExecutionState::Interrupted,
                );
                result
            })?;
        Ok(Self {
            state,
            actions,
            modern,
            requests,
            stopping: stop,
            worker: Some(worker),
        })
    }

    pub(crate) fn snapshot(&self) -> SessionSnapshot {
        self.state.lock().unwrap().clone()
    }

    // Only project data from this revision. No I/O, other locks, callbacks
    // into the session or process polling while its state lock is held.
    pub(crate) fn inspect<T>(&self, read: impl FnOnce(&SessionSnapshot) -> T) -> T {
        read(&self.state.lock().unwrap())
    }

    pub(crate) fn runtime_id(&self) -> String {
        self.inspect(|s| s.runtime_id.clone())
    }

    pub(crate) fn has_active_execution(&self) -> bool {
        self.state
            .lock()
            .unwrap()
            .executions
            .iter()
            .any(|entry| entry.state.active())
            || self.stopping.clipboard.lock().unwrap().is_some()
    }
    pub(crate) fn queued_count(&self) -> usize {
        self.state
            .lock()
            .unwrap()
            .executions
            .iter()
            .filter(|e| e.state == ExecutionState::Queued)
            .count()
    }
    pub(crate) fn has_execution(&self, id: &str) -> bool {
        self.state
            .lock()
            .unwrap()
            .executions
            .iter()
            .any(|e| e.id == id && e.state.active())
    }
    pub(crate) fn execution_state(&self, id: &str) -> Option<ExecutionState> {
        self.state
            .lock()
            .unwrap()
            .executions
            .iter()
            .find(|e| e.id == id)
            .map(|e| e.state.clone())
    }

    pub(crate) fn drain_for_app_exit(&self) {
        self.stopping.app_draining.store(true, Ordering::Release);
    }

    pub(crate) fn require_graceful_exit(&self) {
        self.stopping.wait_for_exit.store(true, Ordering::Release);
        self.stopping
            .desired_background
            .store(false, Ordering::Release);
    }

    pub(crate) fn allow_new_executions(&self) -> bool {
        if self.stopping.requested.load(Ordering::Acquire)
            || self.state.lock().unwrap().write_closed
        {
            return false;
        }
        self.stopping.wait_for_exit.store(false, Ordering::Release);
        true
    }

    pub(crate) fn request_system_stop(&self) {
        self.stopping.app_draining.store(false, Ordering::Release);
        self.stopping.wait_for_exit.store(false, Ordering::Release);
        self.stopping.pending_cancellations.lock().unwrap().clear();
        self.request_stop();
    }

    pub(crate) fn exited_for_shutdown(&self) -> bool {
        self.is_finished() && matches!(self.observe_unreaped_exit(), Ok(None))
    }

    pub(crate) fn inspect_exit<T>(&self, read: impl FnOnce(&SessionSnapshot) -> T) -> T {
        let mut snapshot = self.state.lock().unwrap();
        self.poll_force_stop(&mut snapshot);
        read(&snapshot)
    }

    // The queue and shared state are authoritative. Wakeups can coalesce.
    fn wake_worker(&self) {
        if let Some(worker) = &self.worker {
            worker.thread().unpark();
        }
    }

    pub(crate) fn request_stop(&self) {
        self.stopping.requested.store(true, Ordering::Release);
        self.wake_worker();
    }

    pub(crate) fn request_force_stop(
        &mut self,
        expected_revision: u64,
        affected: Vec<String>,
        on_confirmed: impl FnOnce(),
    ) -> Result<(), String> {
        self.force_stop(expected_revision, affected, false, false, on_confirmed)
    }

    pub(crate) fn request_upgrade_force_stop(
        &mut self,
        expected_revision: u64,
        affected: Vec<String>,
        on_confirmed: impl FnOnce(),
    ) -> Result<(), String> {
        self.force_stop(expected_revision, affected, true, false, on_confirmed)
    }

    pub(crate) fn request_task_force_stop(
        &mut self,
        revision: u64,
        affected: Vec<String>,
        confirmed: impl FnOnce(),
    ) -> Result<(), String> {
        self.force_stop(revision, affected, false, true, confirmed)
    }

    fn force_stop(
        &mut self,
        expected_revision: u64,
        affected: Vec<String>,
        upgrading: bool,
        task: bool,
        on_confirmed: impl FnOnce(),
    ) -> Result<(), String> {
        let mut snapshot = self.state.lock().unwrap();
        if snapshot.revision != expected_revision
            || snapshot.process.is_none()
            || matches!(
                snapshot.force_stop,
                Some(ForceStopState::Requested | ForceStopState::Stopped | ForceStopState::Exited)
            )
        {
            return Err("插件运行状态已变化，请重新核对强停影响。".into());
        }
        on_confirmed();
        snapshot.upgrade_force = upgrading;
        snapshot.task_force = task;
        let mut target = self.stopping.force_process.lock().unwrap();
        let result = target
            .as_mut()
            .ok_or_else(|| io::Error::other("缺少原插件的进程句柄"))
            .and_then(ForceProcess::request);
        let outcome = result
            .unwrap_or_else(|error| ForceStopState::Failed(format!("FORCE_STOP_FAILED · {error}")));
        if outcome == ForceStopState::Requested {
            self.require_graceful_exit();
            snapshot.force_executions = affected;
        }
        // A second OS denial can have identical text. Consume this confirmation
        // even then, so a queued copy cannot authorize another termination.
        if snapshot.force_stop.as_ref() == Some(&outcome) {
            snapshot.revision += 1;
        }
        snapshot.set_force_stop(outcome);
        Ok(())
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.worker
            .as_ref()
            .is_none_or(|worker| worker.is_finished())
    }

    fn poll_force_stop(&self, snapshot: &mut SessionSnapshot) {
        if matches!(
            snapshot.force_stop,
            Some(ForceStopState::Requested | ForceStopState::Failed(_))
        ) && let Some(target) = self.stopping.force_process.lock().unwrap().as_ref()
        {
            match target.poll() {
                Ok(Some(state)) => snapshot.set_force_stop(state),
                Ok(None) => {}
                Err(e) => snapshot
                    .set_force_stop(ForceStopState::Failed(format!("FORCE_STOP_FAILED · {e}"))),
            }
        }
    }

    pub(crate) fn original_process_alive(&self) -> bool {
        self.stopping
            .force_process
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|process| matches!(process.observed_exit(), Ok(None)))
    }

    pub(crate) fn snapshot_if_changed(&self, seen_revision: &mut u64) -> Option<SessionSnapshot> {
        // A failed worker can leave its original child handle for later observation.
        // Its final state must also reach ordinary task history before another restart.
        let observation_error = self
            .is_finished()
            .then(|| self.observe_unreaped_exit().err())
            .flatten();
        let mut snapshot = self.state.lock().unwrap();
        if let Some(error) = observation_error {
            let detail = format!("PROCESS_STATUS_UNAVAILABLE · {error}");
            if snapshot.health.as_ref() != Some(&detail) {
                host_log(format_args!(
                    "event=child_status_unavailable runtime_id={} error={error}",
                    snapshot.runtime_id
                ));
                snapshot.health = Some(detail);
                snapshot.revision += 1;
            }
        } else if snapshot
            .health
            .as_deref()
            .is_some_and(|s| s.starts_with("PROCESS_STATUS_UNAVAILABLE ·"))
        {
            snapshot.health = None;
            snapshot.revision += 1;
        }
        self.poll_force_stop(&mut snapshot);
        // A healthy, unchanged session need not scan its display history on every poll.
        if snapshot.revision != *seen_revision
            || snapshot.unresolved_process_alive
            || matches!(snapshot.phase, SessionPhase::Failed(_))
        {
            let unresolved_alive = !matches!(snapshot.phase, SessionPhase::Exited { .. })
                && snapshot
                    .executions
                    .iter()
                    .any(|e| e.state == ExecutionState::OutcomeUnknown)
                && self.original_process_alive();
            if unresolved_alive != snapshot.unresolved_process_alive {
                snapshot.unresolved_process_alive = unresolved_alive;
                snapshot.revision += 1;
            }
        }
        if snapshot.revision == *seen_revision {
            return None;
        }
        *seen_revision = snapshot.revision;
        Some(snapshot.clone())
    }

    pub(crate) fn commit_risk_change<T, E>(
        &self,
        policy: &str,
        commit: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        let mut risk = self.stopping.risk.lock().unwrap();
        let value = commit()?;
        risk.update(policy);
        Ok(value)
    }

    pub(crate) fn submit(
        &mut self,
        id: &str,
        action_id: &str,
        input: Value,
        policy: &str,
        individually_confirmed: bool,
        mut origin: InvocationOrigin,
        global_queued: usize,
        awaiting_feedback: &std::collections::BTreeSet<String>,
        persist: impl FnOnce(
            &ActionDefinition,
            &Value,
        ) -> Result<(i64, crate::catalog::activity::SessionResult), String>,
    ) -> Result<i64, String> {
        let foreground = origin
            .foreground
            .take()
            .map(|source| foreground::Launch::new(source, id));
        let action =
            find_action(&self.actions, action_id).ok_or("ACTION_UNAVAILABLE · 未注册的动作")?;
        action
            .input
            .validate(&input)
            .map_err(|e| format!("INPUT_INVALID · {e}"))?;
        if !action.permits_concurrency(policy) {
            return Err("CONCURRENCY_REJECTED · 此动作未授权该策略".into());
        }
        let accepting = |snapshot: &SessionSnapshot| {
            !(snapshot.write_closed
                || self.stopping.app_draining.load(Ordering::Acquire)
                || self.stopping.wait_for_exit.load(Ordering::Acquire)
                || self.stopping.requested.load(Ordering::Acquire)
                || matches!(
                    snapshot.phase,
                    SessionPhase::Failed(_) | SessionPhase::Exited { .. }
                ))
        };
        let snapshot = self.state.lock().unwrap();
        if !accepting(&snapshot) {
            return Err("ACTION_UNAVAILABLE · 插件正在停止或已经退出".into());
        }
        let conflict =
            |e: &Execution| e.state.active() && (!self.modern || e.action_id == action_id);
        let count = snapshot.executions.iter().filter(|e| conflict(e)).count();
        let limit = if policy == "parallel" {
            action.max_parallel.unwrap_or(1) as usize
        } else {
            1
        };
        if count >= limit && matches!(policy, "rejectDuplicate" | "parallel") {
            return Err("CONCURRENCY_REJECTED · 此动作已有冲突的在途调用".into());
        }
        if snapshot.executions.len() >= HISTORY_LIMIT
            && !snapshot
                .executions
                .iter()
                .any(|e| !e.state.active() && !awaiting_feedback.contains(&e.id))
        {
            return Err("QUEUE_FULL · 正在交接前一批任务结果，请稍后重试。".into());
        }
        if global_queued >= 256
            || snapshot
                .executions
                .iter()
                .filter(|e| e.state == ExecutionState::Queued)
                .count()
                >= 32
            || snapshot
                .executions
                .iter()
                .filter(|e| e.state.active())
                .count()
                >= 64
        {
            return Err("QUEUE_FULL · 等待队列已满".into());
        }
        // All submissions use the manager's exclusive Session reference. Only the
        // IPC worker can advance existing executions while the database is busy.
        drop(snapshot);
        let saving = Instant::now();
        let (receipt, result) = persist(action, &input)?;
        Stage::TaskPersist.record(saving);
        let risk = matches!(action.risk.as_str(), "privileged" | "destructive").then(|| {
            self.stopping
                .risk
                .lock()
                .unwrap()
                .receipt(individually_confirmed)
        });
        let mut snapshot = self.state.lock().unwrap();
        if !accepting(&snapshot) {
            return Err("ACTION_UNAVAILABLE · 插件已停止接单".into());
        }
        self.requests
            .try_send(Invocation {
                timing: CallTiming::queued(snapshot.ready_for_calls()),
                origin,
                foreground,
                id: id.into(),
                action_id: action_id.into(),
                input,
                limit,
                risk,
            })
            .map_err(|error| {
                let (mpsc::TrySendError::Full(request) | mpsc::TrySendError::Disconnected(request)) = error;
                request.timing.retract();
                "ACTION_UNAVAILABLE · 运行环境无法接受请求".to_owned()
            })?;
        if policy == "safeReplace" {
            for e in snapshot
                .executions
                .iter_mut()
                .filter(|e| e.action_id == action_id && e.state.active())
            {
                e.request_cancellation(&self.stopping);
            }
        }
        snapshot.add_execution(
            Execution {
                id: id.into(),
                action_id: action_id.into(),
                result: Some(result),
                state: ExecutionState::Queued,
            },
            awaiting_feedback,
        );
        drop(snapshot);
        self.wake_worker();
        Ok(receipt)
    }

    pub(crate) fn record_dispatch_failure(
        &self,
        id: &str,
        action: &str,
        awaiting_feedback: &std::collections::BTreeSet<String>,
    ) {
        self.state.lock().unwrap().add_execution(
            Execution {
                id: id.into(),
                action_id: action.into(),
                result: None,
                state: ExecutionState::platform_error("DISPATCH_FAILED", "运行实例未接收此调用"),
            },
            awaiting_feedback,
        );
    }

    /// Called under the dispatch policy lock, after a successful commit.
    /// Mark every affected call in one snapshot, including Pending calls
    /// that have left the queue but have not yet written an invocation.
    pub(crate) fn revoke_action(&self, action: &str) {
        if !find_action(&self.actions, action).is_some_and(|a| a.cancellation == "cooperative") {
            return;
        }
        let mut snapshot = self.state.lock().unwrap();
        let mut changed = false;
        for entry in &mut snapshot.executions {
            if entry.action_id == action
                && matches!(
                    entry.state,
                    ExecutionState::Queued | ExecutionState::Pending | ExecutionState::Running
                )
            {
                entry.request_cancellation(&self.stopping);
                changed = true;
            }
        }
        if changed {
            snapshot.revision += 1;
            drop(snapshot);
            self.wake_worker();
        }
    }

    pub(crate) fn cancel(&self, id: &str) -> Result<(), String> {
        let mut snapshot = self.state.lock().unwrap();
        let write_closed = snapshot.write_closed;
        let can_send =
            snapshot.ready_for_calls() && !self.stopping.requested.load(Ordering::Acquire);
        let e = snapshot
            .executions
            .iter_mut()
            .find(|e| e.id == id)
            .ok_or("执行不存在")?;
        if !e.state.active() {
            return Err("此执行已结束，请查看最终结果。".into());
        }
        if e.state != ExecutionState::Queued {
            if write_closed {
                return Err("IPC_WRITE_CLOSED · 无法发送取消请求，仍在等待原任务回执。".into());
            }
            if !can_send {
                return Err("ACTION_UNAVAILABLE · 会话已停止派发，无法发送取消请求。".into());
            }
            if !find_action(&self.actions, &e.action_id)
                .is_some_and(|a| a.cancellation == "cooperative")
            {
                return Err(
                    "CANCEL_UNSUPPORTED · 插件未声明协作取消，可查看强停本运行实例的影响。".into(),
                );
            }
        }
        e.request_cancellation(&self.stopping);
        snapshot.revision += 1;
        drop(snapshot);
        self.wake_worker();
        Ok(())
    }

    pub(crate) fn set_background(&self, enabled: bool) {
        self.stopping.desired_background.store(
            enabled && !self.stopping.wait_for_exit.load(Ordering::Acquire),
            Ordering::Release,
        );
    }
    pub(crate) fn take_public_calls(&self) -> Vec<PublicCall> {
        TransferQueue::take(&self.stopping.public_calls, Stage::SessionToManager)
    }
    pub(crate) fn take_script_requests(&self) -> Vec<Message> {
        TransferQueue::take(&self.stopping.script_requests, Stage::SessionToManager)
    }

    pub(crate) fn take_ai_requests(&self) -> Vec<Message> {
        TransferQueue::take(&self.stopping.ai_requests, Stage::SessionToManager)
    }
    pub(crate) fn take_queries(&self) -> Vec<(String, String)> {
        TransferQueue::take(&self.stopping.capability_queries, Stage::SessionToManager)
    }
    pub(crate) fn take_diagnostics(&self, limit: usize) -> Vec<(String, String, Option<String>)> {
        let mut queue = self.stopping.diagnostics.lock().unwrap();
        let count = queue.len().min(limit);
        queue.drain(..count).collect()
    }
    pub(crate) fn take_process_exit(&self) -> Option<ProcessExitDiagnostic> {
        self.stopping.process_exit.lock().unwrap().take()
    }
    pub(crate) fn reply_public(&self, reply: Message) {
        self.stopping.public_replies.lock().unwrap().enqueue(reply);
        self.wake_worker();
    }
    pub(crate) fn send_ai_delta(&self, request_id: &str, text: String) -> bool {
        let mut replies = self.stopping.public_replies.lock().unwrap();
        // A merged delta retains the first chunk's place and enqueue time.
        if merge_ai_delta(&mut replies.items, request_id, &text) {
            return true;
        }
        if replies.len() >= 32 {
            return false;
        }
        replies.enqueue(Message::AiChatDelta {
            request_id: request_id.into(),
            text,
        });
        drop(replies);
        self.wake_worker();
        true
    }

    pub(crate) fn shutdown(&mut self) -> io::Result<()> {
        self.finish()
    }

    pub(crate) fn shutdown_with_snapshot(&mut self) -> io::Result<SessionSnapshot> {
        self.finish()?;
        Ok(self.snapshot())
    }

    fn finish(&mut self) -> io::Result<()> {
        // A normal shutdown keeps the user's graceful-stop decision through the join.
        self.request_stop();
        if let Some(worker) = self.worker.take() {
            let result = worker
                .join()
                .map_err(|_| io::Error::other("插件会话线程异常退出"))?;
            if self.stopping.unreaped.lock().unwrap().is_none() {
                // A later observation can already have reaped the child that caused
                // the worker error. Return its verified final snapshot to storage.
                if result.is_err()
                    && matches!(
                        self.state.lock().unwrap().phase,
                        SessionPhase::Exited { .. }
                    )
                {
                    return Ok(());
                }
                return result;
            }
        }
        if let Some(pid) = self.observe_unreaped_exit()? {
            return Err(io::Error::other(format!(
                "插件 PID {pid} 仍在运行，退出后可重试。"
            )));
        }
        Ok(())
    }

    fn observe_unreaped_exit(&self) -> io::Result<Option<u32>> {
        let mut unreaped = self.stopping.unreaped.lock().unwrap();
        if let Some((child, context)) = unreaped.as_mut() {
            let Some(status) = child.try_wait()? else {
                return Ok(Some(child.id()));
            };
            let pid = child.id();
            let mut snapshot = self.state.lock().unwrap();
            self.poll_force_stop(&mut snapshot);
            let explicitly_stopped = snapshot.force_stop == Some(ForceStopState::Stopped);
            if explicitly_stopped {
                end_active(&mut snapshot, ExecutionState::ForceStopped);
            }
            *self.stopping.process_exit.lock().unwrap() =
                context.diagnostic(status, explicitly_stopped);
            host_log(format_args!(
                "event=session_exited runtime_id={} plugin_pid={pid} status={status}",
                snapshot.runtime_id
            ));
            snapshot.set_phase(SessionPhase::Exited {
                pid,
                status: status.to_string(),
            });
            *unreaped = None;
        }
        Ok(None)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Err(error) = self.finish() {
            host_log(format_args!("event=session_shutdown_error error={error}"));
        }
    }
}

fn find_action<'a>(actions: &'a [ActionDefinition], id: &str) -> Option<&'a ActionDefinition> {
    actions.iter().find(|action| action.action_id == id)
}

struct Instance {
    probe_from: Option<u32>,
    standby: bool,
    plugin_id: String,
    runtime_id: String,
    generation: u64,
}

impl Instance {
    fn frame(&self, message: Message) -> Frame {
        Frame::new(&self.plugin_id, &self.runtime_id, self.generation, message)
    }

    fn receive(&self, pipe: &Server, deadline: Instant, stop: &AtomicBool) -> io::Result<Message> {
        let frame = read_frame(&mut pipe.until(deadline, stop)).map_err(|error| {
            if error.kind() == io::ErrorKind::InvalidData {
                invalid("IPC 帧的长度、JSON 或消息结构无效")
            } else {
                error
            }
        })?;
        frame.validate_session(&self.plugin_id, &self.runtime_id, self.generation)?;
        Ok(frame.message)
    }
}

fn run_worker(
    package: &RuntimePackage,
    identity: &Instance,
    requests: &Receiver<Invocation>,
    state: &Shared,
    stopping: &StopSignal,
) -> io::Result<()> {
    let stop = &stopping.requested;
    let pipe_name = format!("{PIPE_PREFIX}{}", identity.runtime_id);
    if stop.load(Ordering::Acquire) {
        return Ok(());
    }
    let started = Instant::now();
    let prepared = Server::create(&pipe_name)
        .and_then(|pipe| spawn_plugin(package, identity, &pipe_name).map(|child| (pipe, child)));
    let (pipe, mut child) = match prepared {
        Ok(pair) => pair,
        Err(error) => {
            host_log(format_args!(
                "event=session_start_failed runtime_id={} error={error}",
                identity.runtime_id
            ));
            state
                .lock()
                .unwrap()
                .set_phase(SessionPhase::Failed(error.to_string()));
            return Ok(());
        }
    };
    let pid = child.id();
    let identity_handle = ProcessIdentity::from_handle(pid, child.as_handle())
        .and_then(|id| ForceProcess::from_child(&child).map(|target| (id, target)));
    let mut snapshot = state.lock().unwrap();
    match identity_handle {
        Ok((id, target)) => {
            *stopping.force_process.lock().unwrap() = Some(target);
            snapshot.process = Some(id);
        }
        Err(error) => host_log(format_args!(
            "event=force_stop_unavailable plugin_pid={pid} error={error}"
        )),
    }
    snapshot.set_phase(SessionPhase::Handshaking { pid });
    drop(snapshot);
    host_log(format_args!(
        "event=session_spawned plugin_id={} runtime_id={} generation={} plugin_pid={pid}",
        identity.plugin_id, identity.runtime_id, identity.generation
    ));

    // All paths after spawn converge here. The validated RuntimePackage and the
    // Child handle remain owned until the process has actually stopped.
    let outcome = serve(
        package, identity, &pipe, &mut child, requests, state, stopping, started,
    );
    let closing = stop.load(Ordering::Acquire);
    let (phase_at_disconnect, can_send_stop) = {
        let snapshot = state.lock().unwrap();
        (snapshot.phase.clone(), snapshot.ready_for_calls())
    };
    let registered = matches!(phase_at_disconnect, SessionPhase::Ready { .. });
    if let Err(error) = &outcome
        && !closing
    {
        // Revoke the complete snapshot before waiting for child cleanup.
        let mut snapshot = state.lock().unwrap();
        if !matches!(
            snapshot.force_stop,
            Some(ForceStopState::Requested | ForceStopState::Stopped)
        ) {
            snapshot.set_phase(SessionPhase::Failed(error.to_string()));
        }
    }
    let stop_written = if closing && can_send_stop {
        let grace = AtomicBool::new(false);
        let sent = write_frame(
            &mut pipe.until(Instant::now() + Duration::from_millis(250), &grace),
            &identity.frame(Message::Stop),
        )
        .is_ok();
        host_log(format_args!(
            "event=session_stop_requested runtime_id={} plugin_pid={pid} sent={sent}",
            identity.runtime_id
        ));
        sent
    } else {
        false
    };
    let observed_exit = child.try_wait().ok().flatten();
    if let Some(status) = observed_exit
        && registered
    {
        state.lock().unwrap().set_phase(SessionPhase::Exited {
            pid,
            status: status.to_string(),
        });
    }
    // A successfully written Stop may still be queued. Keep its server alive
    // through the graceful wait so the client can read the complete frame.
    let mut connection = Some(pipe);
    if !stop_written {
        drop(connection.take());
    }
    let mut exit_context = ExitContext {
        stop_requested: stop_written || (closing && observed_exit.is_none()),
        cleanup_terminated: false,
    };
    let status = match reap_child(&mut child, stopping, state, &mut exit_context) {
        Ok(exit) => exit,
        Err(error) => {
            // 保留真实句柄。即使回收失败，重试卸载也须取得同一进程的退出证据。
            *stopping.unreaped.lock().unwrap() = Some((child, exit_context));
            return Err(error);
        }
    };
    let forced = exit_context.cleanup_terminated;
    drop(connection);
    if identity.probe_from.is_some() && registered && stop_written && status.success() && !forced {
        stopping.probe_succeeded.store(true, Ordering::Release);
    }
    host_log(format_args!(
        "event=session_exited runtime_id={} plugin_pid={pid} status={status}",
        identity.runtime_id
    ));

    let mut snapshot = state.lock().unwrap();
    let disconnected = outcome.as_ref().is_err_and(|error| {
        matches!(
            error.kind(),
            io::ErrorKind::BrokenPipe
                | io::ErrorKind::UnexpectedEof
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::NotConnected
        )
    });
    let crashed = observed_exit.is_some() || (disconnected && !forced && !status.success());
    let explicitly_stopped = if snapshot.force_stop.is_some()
        && let Some(target) = stopping.force_process.lock().unwrap().as_ref()
        && let Some(code) = status.code()
    {
        let result = target.exit_state(code as u32);
        let was_stopped = result == ForceStopState::Stopped;
        snapshot.set_force_stop(result);
        was_stopped
    } else {
        false
    };
    *stopping.process_exit.lock().unwrap() = exit_context.diagnostic(status, explicitly_stopped);
    let unfinished = if explicitly_stopped {
        ExecutionState::ForceStopped
    } else if crashed {
        ExecutionState::Interrupted
    } else {
        ExecutionState::OutcomeUnknown
    };
    end_active(&mut snapshot, unfinished);
    let phase = if closing || explicitly_stopped {
        SessionPhase::Exited {
            pid,
            status: status.to_string(),
        }
    } else {
        unexpected_exit_phase(&phase_at_disconnect, outcome, pid, status, crashed)
    };
    if let SessionPhase::Failed(reason) = &phase {
        let event = if registered {
            "session_failed"
        } else {
            "session_rejected"
        };
        host_log(format_args!(
            "event={event} runtime_id={} error={reason}",
            identity.runtime_id
        ));
    }
    snapshot.set_phase(phase);
    Ok(())
}

fn unexpected_exit_phase(
    phase_at_disconnect: &SessionPhase,
    outcome: io::Result<()>,
    pid: u32,
    status: ExitStatus,
    crashed: bool,
) -> SessionPhase {
    if !matches!(phase_at_disconnect, SessionPhase::Ready { .. }) {
        let reason = outcome
            .err()
            .map(|e| e.to_string())
            .unwrap_or_else(|| "进程提前退出".into());
        return SessionPhase::Failed(format!("握手或注册失败 · {reason} · PID {pid} · {status}"));
    }
    if let Err(error) = outcome
        && !crashed
    {
        return SessionPhase::Failed(error.to_string());
    }
    SessionPhase::Exited {
        pid,
        status: status.to_string(),
    }
}

fn spawn_plugin(
    package: &RuntimePackage,
    identity: &Instance,
    pipe_name: &str,
) -> io::Result<Child> {
    let exe = &package.executable;
    if !exe.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "包入口不是绝对路径",
        ));
    }
    let appearance = crate::installation::appearance_file()?;
    let host_pid = process::id().to_string();
    let generation = identity.generation.to_string();
    let mut env = vec![
        ("LESPORTAL_APPEARANCE_FILE", appearance.as_os_str()),
        ("LESPORTAL_PIPE_NAME", OsStr::new(pipe_name)),
        ("LESPORTAL_HOST_PID", OsStr::new(&host_pid)),
        ("LESPORTAL_RUNTIME_ID", OsStr::new(&identity.runtime_id)),
        ("LESPORTAL_GENERATION", OsStr::new(&generation)),
        (
            "LESPORTAL_PLUGIN_DATA_DIR",
            package.standard_data.as_os_str(),
        ),
        ("LESPORTAL_PLUGIN_CACHE_DIR", package.cache.as_os_str()),
        ("LESPORTAL_PLUGIN_TEMP_DIR", package.temporary.as_os_str()),
        (
            "LESPORTAL_PLUGIN_SETTINGS_JSON",
            OsStr::new(&package.settings_json),
        ),
        (
            "LESPORTAL_START_MODE",
            OsStr::new(if identity.probe_from.is_some() {
                "upgrade-check"
            } else if identity.standby {
                "upgrade-standby"
            } else {
                "normal"
            }),
        ),
    ];
    if identity.probe_from.is_none()
        && let Some(history) = &package.history
    {
        env.push(("LESPORTAL_PLUGIN_HISTORY_DIR", history.as_os_str()));
    }
    let spawning = Instant::now();
    let child = Child::spawn(exe, &env)?;
    if identity.probe_from.is_none() && !identity.standby {
        Stage::SessionSpawn.record(spawning);
    }
    Ok(child)
}

fn end_active(snapshot: &mut SessionSnapshot, terminal: ExecutionState) {
    for execution in &mut snapshot.executions {
        let forced = terminal == ExecutionState::ForceStopped;
        let confirmed = forced && snapshot.force_executions.contains(&execution.id);
        if execution.state.active()
            || (confirmed && execution.state == ExecutionState::OutcomeUnknown)
        {
            execution.state = if execution.state == ExecutionState::Queued {
                ExecutionState::platform_error(
                    "ACTION_UNAVAILABLE",
                    "运行环境已结束，该排队任务未派发",
                )
            } else if forced && !confirmed {
                ExecutionState::OutcomeUnknown
            } else {
                terminal.clone()
            };
            host_log(format_args!(
                "event=execution_ended runtime_id={} execution_id={} state={:?}",
                snapshot.runtime_id, execution.id, execution.state
            ));
            snapshot.revision += 1;
        }
    }
}

fn wait_for_exit(child: &mut Child) -> io::Result<Option<ExitStatus>> {
    let deadline = Instant::now() + EXIT_GRACE;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        thread::sleep(POLL);
    }
}

fn reap_child(
    child: &mut Child,
    stopping: &StopSignal,
    state: &Shared,
    context: &mut ExitContext,
) -> io::Result<ExitStatus> {
    let graceful_only = || {
        stopping.app_draining.load(Ordering::Acquire)
            || stopping.wait_for_exit.load(Ordering::Acquire)
            || !stopping.pending_cancellations.lock().unwrap().is_empty()
    };
    loop {
        match wait_for_exit(child) {
            Ok(Some(status)) => return Ok(status),
            Err(error) if graceful_only() => return Err(error),
            _ => {}
        }
        if !graceful_only() {
            break;
        }
        // IPC 已结束。进程仍未退出时，缺少终态的调用只能标为结果待确认。
        // 继续持有进程句柄，停用和卸载都要等到实际退出。
        end_active(&mut state.lock().unwrap(), ExecutionState::OutcomeUnknown);
        thread::sleep(POLL);
    }
    host_log(format_args!(
        "event=session_force_stop_requested plugin_pid={}",
        child.id()
    ));
    if let Err(error) = child.kill() {
        return child.try_wait()?.ok_or(error);
    }
    context.cleanup_terminated = true;
    wait_for_exit(child)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::TimedOut,
            format!("FORCE_STOP_FAILED · 无法确认插件 PID {} 已退出", child.id()),
        )
    })
}

fn invalid(detail: &'static str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("PROTOCOL_INVALID · {detail}"),
    )
}

fn serve(
    package: &RuntimePackage,
    identity: &Instance,
    pipe: &Server,
    child: &mut Child,
    requests: &Receiver<Invocation>,
    state: &Shared,
    stopping: &StopSignal,
    started: Instant,
) -> io::Result<()> {
    let manifest = &package.manifest;
    let stop = &stopping.requested;
    let connecting = Instant::now();
    let deadline = connecting + HANDSHAKE;
    while !pipe.connected_to(child.id())? {
        if stop.load(Ordering::Acquire) || child.try_wait()?.is_some() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "REQUEST_TIMEOUT · 插件未连接",
            ));
        }
        thread::sleep(POLL);
    }
    let normal = identity.probe_from.is_none() && !identity.standby;
    if normal {
        Stage::PipeConnect.record(connecting);
    }
    let registering = Instant::now();
    let hello = Message::Hello {
        host_api: HOST_API.into(),
        features: FEATURES.iter().map(|s| (*s).into()).collect(),
    };
    write_frame(&mut pipe.until(deadline, stop), &identity.frame(hello))?;
    let Message::Register {
        version,
        actions,
        features,
    } = identity.receive(pipe, deadline, stop)?
    else {
        return Err(invalid("握手阶段未收到完整注册"));
    };
    if version != manifest.version
        || actions != manifest.actions
        || !manifest
            .required_features
            .iter()
            .all(|f| features.contains(f))
        || !features.iter().all(|f| FEATURES.contains(&f.as_str()))
    {
        return Err(invalid("包版本、动作快照或能力协商与已授权清单不符"));
    }
    if let Some(from_schema) = identity.probe_from {
        let to_schema = manifest.data_schema_version();
        if !manifest.can_upgrade_data_from(from_schema) {
            return Err(invalid("候选包没有声明本次标准数据迁移"));
        }
        if features.iter().any(|f| f == "upgrade.prepare") {
            let deadline = Instant::now() + RESULT;
            write_frame(
                &mut pipe.until(deadline, stop),
                &identity.frame(Message::PrepareUpgrade {
                    from_schema,
                    to_schema,
                }),
            )?;
            match identity.receive(pipe, deadline, stop)? {
                Message::UpgradePrepared {
                    data_schema_version,
                } if data_schema_version == to_schema => {}
                Message::UpgradeRejected { code }
                    if (1..=64).contains(&code.len())
                        && code
                            .bytes()
                            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_') =>
                {
                    return Err(io::Error::other(format!("候选数据迁移失败 · {code}")));
                }
                _ => return Err(invalid("候选包未确认目标数据版本")),
            }
        } else if from_schema != to_schema {
            return Err(invalid("候选进程未协商数据迁移能力"));
        }
    }
    let pid = child.id();
    stopping.editor_ready.store(
        features
            .iter()
            .any(|f| f == lesportal_protocol::script_editor::FEATURE),
        Ordering::Release,
    );
    state.lock().unwrap().set_phase(SessionPhase::Ready { pid });
    if normal {
        Stage::SessionStart.record(started);
        Stage::SessionRegister.record(registering);
    }
    host_log(format_args!(
        "event={} runtime_id={} plugin_pid={pid} actions={}",
        if identity.probe_from.is_some() || identity.standby {
            "candidate_registered"
        } else {
            "registry_committed"
        },
        identity.runtime_id,
        actions.len()
    ));
    if identity.standby {
        while !stopping.published.load(Ordering::Acquire) {
            if stop.load(Ordering::Acquire) || child.try_wait()?.is_some() {
                return Ok(());
            }
            thread::sleep(POLL);
        }
        if features.iter().any(|f| f == "upgrade.prepare") {
            write_frame(
                &mut pipe.until(Instant::now() + ACK, stop),
                &identity.frame(Message::ActivateUpgrade),
            )?;
        }
        host_log(format_args!(
            "event=registry_committed runtime_id={} plugin_pid={pid} actions={}",
            identity.runtime_id,
            actions.len()
        ));
    }
    dispatch::drive(
        package,
        identity,
        pipe,
        || Ok(child.try_wait()?.is_some()),
        requests,
        state,
        stopping,
        &features,
    )
}

fn record_state(
    state: &Shared,
    stopping: &StopSignal,
    id: &str,
    next: ExecutionState,
) -> io::Result<()> {
    let mut snapshot = state.lock().unwrap();
    let record = snapshot
        .executions
        .iter_mut()
        .rev()
        .find(|entry| entry.id == id)
        .ok_or_else(|| invalid("缺少执行记录"))?;
    if !record.state.active()
        || (record.state == ExecutionState::CancelRequested && next == ExecutionState::Running)
    {
        return Ok(());
    }
    if !next.active() {
        stopping.pending_cancellations.lock().unwrap().remove(id);
    }
    record.state = next;
    snapshot.revision += 1;
    Ok(())
}
