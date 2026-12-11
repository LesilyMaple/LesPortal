mod ai_settings;
mod entrypoints;
mod panel;
pub(crate) use ai_settings::{AiSettingsCommand, ai_error_hint};
mod selection;
pub(crate) use selection::SelectionPermit;
mod wheel;
#[cfg(test)]
mod wheel_tests;
pub(crate) use wheel::{WheelCommand, WheelTrigger};
#[cfg(test)]
mod panel_tests;
pub(crate) use crate::catalog::TargetId;
pub(crate) use panel::{ContextFields, PanelCommand, PanelContext, PanelEntry, PanelReceipt};
mod governance;
mod upgrade;
pub(crate) use governance::GovernanceCommand;
mod activity;
mod debug_updates;
mod diagnostics;
mod exit;
pub(crate) use activity::{ActivityCommand, SelectionTrigger};
pub(crate) use exit::{ExitHistoryErrors, ExitTarget};
mod runtime;
pub(crate) use runtime::{RuntimeCommand, RuntimeState, TaskForceTarget};
use upgrade::UpgradeFlow;
pub(crate) use upgrade::{UpgradeForceTarget, UpgradePhase, UpgradeView};

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::catalog::{Catalog, InstalledPackage};
use crate::plugin_process::host_log;
use crate::session::{
    Execution, ExecutionState, ForceStopState, Session, SessionPhase, SessionSnapshot,
};

pub(crate) enum Command {
    PanelActivationFailed(crate::platform_log::PanelFailure),
    FromForeground(Arc<crate::desktop::foreground::Source>, Box<Command>),
    FromSurface(
        std::sync::Weak<crate::desktop::interaction::Origin>,
        Box<Command>,
    ),
    SystemEnding,
    FeedbackPresented(u64),
    ExitFeedbackDrained(u64),
    FeedbackOutcome {
        execution: String,
        channel: crate::catalog::activity::FeedbackChannel,
        status: crate::catalog::activity::FeedbackStatus,
    },
    Panel(PanelCommand),
    Wheel(WheelCommand),
    SelectionNeeded {
        trigger: SelectionTrigger,
        reply: mpsc::SyncSender<Result<Option<SelectionPermit>, String>>,
    },
    Governance(GovernanceCommand),
    AiSettings(AiSettingsCommand),
    Activity(ActivityCommand),
    Runtime(RuntimeCommand),
    Import(PathBuf),
    PrepareUpgrade {
        plugin: String,
        source: PathBuf,
    },
    ApproveUpgrade {
        plugin: String,
        token: String,
    },
    CancelUpgrade {
        plugin: String,
        token: String,
    },
    RetryUpgrade {
        plugin: String,
        token: String,
    },
    ForceUpgrade(UpgradeForceTarget),
    Enable(String),
    Disable(String),
    Uninstall {
        plugin: String,
        delete_data: bool,
    },
    ForceUninstall(ForceUninstallTarget),
    Save {
        plugin: String,
        action: String,
        contract: String,
        input: Value,
    },
    Invoke {
        plugin: String,
        action: String,
        contract: String,
        input: Value,
    },
    Close,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ForceUninstallTarget {
    pub plugin: String,
    pub runtime_id: String,
    pub generation: u64,
    pub pid: u32,
    pub delete_data: bool,
    pub active_executions: Vec<(String, String)>,
    operation: u64,
    revision: u64,
    previous_attempt: Option<u64>,
}

#[derive(Clone)]
pub(crate) enum ForceCleanup {
    Waiting,
    Completed,
    Failed(String),
}

#[derive(Clone)]
pub(crate) struct ForceUninstallRecord {
    pub target: ForceUninstallTarget,
    pub stop: ForceStopState,
    pub cleanup: ForceCleanup,
    pub execution_states: BTreeMap<String, String>,
    attempt: u64,
}

impl ForceUninstallRecord {
    fn observe(&mut self, snapshot: &SessionSnapshot) {
        if self.target.runtime_id != snapshot.runtime_id {
            return;
        }
        if let Some(stop) = &snapshot.force_stop {
            self.stop = stop.clone();
        }
        for (id, _) in &self.target.active_executions {
            if let Some(entry) = snapshot.executions.iter().find(|entry| &entry.id == id) {
                let status = match &entry.state {
                    ExecutionState::Pending => "等待插件接受".into(),
                    ExecutionState::Queued
                    | ExecutionState::CancelRequested
                    | ExecutionState::Cancelled
                    | ExecutionState::InteractionDismissed => entry.state.label(),
                    ExecutionState::Running => "执行中".into(),
                    ExecutionState::Succeeded(_) => "已完成".into(),
                    ExecutionState::Failed { code, .. } => format!("失败 · {code}"),
                    ExecutionState::Interrupted => "已中断".into(),
                    ExecutionState::ForceStopped => "强制中断 · 进程已确认被强制停止".into(),
                    ExecutionState::OutcomeUnknown => "结果待确认".into(),
                };
                self.execution_states.insert(id.clone(), status);
            }
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct LibraryState {
    pub revision: u64,
    pub ai: crate::catalog::ai::AiSettings,
    pub ai_probe: BTreeMap<String, (String, bool, Option<Result<Vec<String>, String>>)>,
    pub install_review: Option<governance::InstallReview>,
    pub activity: activity::ActivityState,
    pub wheel: Arc<crate::catalog::wheel::WheelLayout>,
    pub runtime: RuntimeState,
    pub favorites: Arc<BTreeSet<TargetId>>,
    entrypoint_preferences: Arc<crate::catalog::EntrypointPreferences>,
    usage: Arc<sum_tree::TreeMap<TargetId, (u64, i64)>>,
    dependencies: governance::DependencyCache,
    pub packages: Vec<InstalledPackage>,
    pub retained: Vec<InstalledPackage>,
    pub upgrades: BTreeMap<String, UpgradeView>,
    pub pending_disables: BTreeSet<String>,
    pub pending_uninstalls: BTreeMap<String, bool>,
    uninstall_operations: BTreeMap<String, u64>,
    pub force_uninstalls: BTreeMap<String, ForceUninstallRecord>,
    pub sessions: BTreeMap<String, SessionSnapshot>,
    pub previous: BTreeMap<String, Vec<Execution>>,
    pub issues: BTreeMap<String, String>,
    pub completed: u64,
    pub imported: Option<(u64, String)>,
    pub notice: Option<Result<String, String>>,
    pub writable: bool,
}

impl LibraryState {
    pub(crate) fn force_uninstall_target(&self, plugin: &str) -> Option<ForceUninstallTarget> {
        self.force_target_for_snapshot(plugin, self.sessions.get(plugin)?)
    }

    fn force_target_for_snapshot(
        &self,
        plugin: &str,
        snapshot: &SessionSnapshot,
    ) -> Option<ForceUninstallTarget> {
        let delete_data = *self.pending_uninstalls.get(plugin)?;
        let operation = *self.uninstall_operations.get(plugin)?;
        let process = snapshot.process?;
        if matches!(snapshot.phase, SessionPhase::Exited { .. })
            || matches!(
                snapshot.force_stop,
                Some(ForceStopState::Requested | ForceStopState::Stopped | ForceStopState::Exited)
            )
        {
            return None;
        }
        let active_executions = snapshot
            .executions
            .iter()
            .filter(|e| e.state.affected_by_force())
            .map(|e| (e.id.clone(), e.action_id.clone()))
            .collect();
        Some(ForceUninstallTarget {
            plugin: plugin.to_owned(),
            runtime_id: snapshot.runtime_id.clone(),
            generation: snapshot.generation,
            pid: process.pid,
            delete_data,
            active_executions,
            operation,
            revision: snapshot.revision,
            previous_attempt: self
                .force_uninstalls
                .get(plugin)
                .filter(|record| record.target.operation == operation)
                .map(|record| record.attempt),
        })
    }
}

pub(crate) struct Connection {
    pub commands: Sender<Command>,
    pub updates: async_channel::Receiver<Arc<LibraryState>>,
    pub platform_dir: PathBuf,
}

pub(crate) struct LibraryService {
    commands: Sender<Command>,
    worker: JoinHandle<io::Result<()>>,
}

impl LibraryService {
    pub fn open(root: PathBuf) -> io::Result<(Self, Connection)> {
        Self::open_platform(root, None)
    }

    pub fn open_debug(profile: PathBuf, inbox: PathBuf) -> io::Result<(Self, Connection)> {
        Self::open_platform(profile, Some(inbox))
    }

    fn open_platform(root: PathBuf, inbox: Option<PathBuf>) -> io::Result<(Self, Connection)> {
        let platform_dir = root.join("data").join("platform");
        let (commands, requests) = mpsc::channel();
        let (updates, stream) = async_channel::bounded(1);
        let worker = thread::Builder::new()
            .name("plugin-library".into())
            .spawn(move || {
                let mut library = Library::default();
                let catalog = if let Some(inbox) = inbox {
                    library.debug_updates = Some(debug_updates::Inbox::new(inbox));
                    Catalog::open_debug(&root)
                } else {
                    Catalog::open(&root)
                };
                match catalog.and_then(|catalog| {
                    catalog.reopen_tasks().map_err(|e| e.to_string())?;
                    library.activity_store = Some(catalog.clone());
                    library.refresh(&catalog)?;
                    library.resume_upgrades(&catalog)?;
                    Ok(catalog)
                }) {
                    Ok(catalog) => {
                        // 仅启动已登记、已启用且满足后台授权的插件。
                        library.state.writable = true;
                        for package in library
                            .state
                            .packages
                            .clone()
                            .into_iter()
                            .filter(|p| p.enabled)
                        {
                            let id = package.manifest.plugin_id;
                            if library.state.upgrade_blocks(&id) || !library.start_on_enable(&id) {
                                continue;
                            }
                            if let Err(reason) = library.start(&catalog, &id) {
                                library.state.issues.insert(id, reason);
                            }
                        }
                        library.serve(&catalog, requests, updates)
                    }
                    Err(reason) => {
                        host_log(format_args!("event=catalog_open_failed"));
                        library.state.revision = 1;
                        library.state.notice = Some(Err(reason));
                        let _ = updates.force_send(Arc::new(library.state));
                        Ok(())
                    }
                }
            })?;
        let connection = Connection {
            commands: commands.clone(),
            updates: stream,
            platform_dir,
        };
        Ok((Self { commands, worker }, connection))
    }

    pub fn shutdown(self) -> io::Result<()> {
        let _ = self.commands.send(Command::Close);
        self.worker
            .join()
            .map_err(|_| io::Error::other("插件管理线程异常退出"))?
    }
}

#[derive(Default)]
struct Library {
    entry_foreground: Option<Arc<crate::desktop::foreground::Source>>,
    entry_surface: std::sync::Weak<crate::desktop::interaction::Origin>,
    exit_started: Option<std::time::Instant>,
    skipped_exit_history: ExitHistoryErrors,
    waiting_dependencies: BTreeSet<String>,
    activity_store: Option<Catalog>,
    submission_db: Option<rusqlite::Connection>,
    awaiting_feedback: BTreeSet<String>,
    frozen_feedback: BTreeMap<String, Option<activity::FeedbackPlan>>,
    feedback_sequence: u64,
    feedback_receipt_revision: u64,
    exit_feedback_ack: Option<u64>,
    pending_feedback: BTreeMap<
        (String, crate::catalog::activity::FeedbackChannel),
        crate::catalog::activity::FeedbackStatus,
    >,
    // The current snapshot remains in state.sessions. Unpersisted terminal calls stay
    // pinned by awaiting_feedback until the write succeeds or shutdown hands them off.
    history_retries: BTreeMap<String, std::time::Instant>,
    diagnostics: diagnostics::Diagnostics,
    debug_updates: Option<debug_updates::Inbox>,
    lifecycle_retries: BTreeMap<String, std::time::Instant>,
    cleared_history: BTreeSet<String>,
    next_detail_expiry: Option<SystemTime>,
    loaded_tasks: activity::HistoryRead<(Option<String>, Option<u32>)>,
    loaded_events: activity::HistoryRead<Option<String>>,
    runtime: runtime::Coordinator,
    state: LibraryState,
    live: BTreeMap<String, Session>,
    upgrades: BTreeMap<String, UpgradeFlow>,
}

impl Library {
    fn view_snapshot(&mut self) -> Arc<LibraryState> {
        let mut view = self.state.clone();
        if !self.cleared_history.is_empty() {
            // Keep protocol results available to active child calls, but never
            // publish cleared records, including after a session is archived.
            let mut still_cached = BTreeSet::new();
            for records in view
                .sessions
                .values_mut()
                .map(|s| &mut s.executions)
                .chain(view.previous.values_mut())
            {
                records.retain(|e| {
                    if self.cleared_history.contains(&e.id) {
                        still_cached.insert(e.id.clone());
                        return false;
                    }
                    true
                });
            }
            self.cleared_history = still_cached;
        }
        Arc::new(view)
    }

    fn serve(
        mut self,
        catalog: &Catalog,
        requests: Receiver<Command>,
        updates: async_channel::Sender<Arc<LibraryState>>,
    ) -> io::Result<()> {
        let mut changed = true;
        let mut service_closed = false;
        let mut selection_permits = selection::SelectionPermits::default();
        let mut retry_feedback: Option<std::time::Instant> = None;
        loop {
            let mut observing = false;
            self.lifecycle_retries
                .retain(|_, at| *at > std::time::Instant::now());
            if self.pending_feedback.is_empty() {
                retry_feedback = None;
            } else if retry_feedback.is_none_or(|at| at <= std::time::Instant::now()) {
                match self.flush_feedback(catalog, false) {
                    Ok(()) => {
                        retry_feedback = None;
                        changed = true;
                    }
                    Err(error) => {
                        if retry_feedback.is_none() {
                            self.state.notice = Some(Err(error.to_string()));
                            changed = true;
                        }
                        retry_feedback = Some(std::time::Instant::now() + Duration::from_secs(1));
                    }
                }
            }
            for (id, session) in &self.live {
                // 撤销动作注册可能早于进程回收。先读线程状态，再取快照，
                // 保证窗口收到了在途任务的最终状态才停止观察。
                observing |= !session.is_finished();
                observing |= self.force_awaits_exit(id);
                let mut revision = self.state.sessions.get(id).map_or(0, |s| s.revision);
                if let Some(snapshot) = session.snapshot_if_changed(&mut revision) {
                    if self
                        .state
                        .sessions
                        .get(id)
                        .is_none_or(|old| old.phase != snapshot.phase)
                    {
                        let category = match &snapshot.phase {
                            SessionPhase::Starting => Some("PLUGIN_STARTING"),
                            SessionPhase::Handshaking { .. } => Some("PLUGIN_CONNECTING"),
                            SessionPhase::Ready { .. } => Some("PLUGIN_READY"),
                            SessionPhase::Failed(_) => Some("PLUGIN_FAILED"),
                            SessionPhase::Exited { .. } => None,
                        };
                        if let Some(category) = category {
                            self.diagnostics.host(id, category);
                        }
                    }
                    if let Some(record) = self.state.force_uninstalls.get_mut(id) {
                        record.observe(&snapshot);
                    }
                    Self::freeze_feedback(
                        &self.awaiting_feedback,
                        &mut self.frozen_feedback,
                        &self.state.activity,
                        &self.state.packages,
                        id,
                        &snapshot.executions,
                    );
                    self.state.sessions.insert(id.clone(), snapshot);
                    changed = true;
                } else if !self.history_retries.contains_key(id) {
                    continue;
                }
                let snapshot = &self.state.sessions[id];
                let errors = &mut self.state.activity.exit_history_errors.sessions;
                let final_snapshot = self.exit_started.is_some() && session.exited_for_shutdown();
                let final_attempt_due =
                    final_snapshot && !errors.get(id).is_some_and(|e| e.matches(snapshot));
                if !final_attempt_due
                    && self
                        .history_retries
                        .get(id)
                        .is_some_and(|at| *at > std::time::Instant::now())
                {
                    continue;
                }
                if let Err(error) = catalog.observe_executions(id, snapshot) {
                    let retry_at = std::time::Instant::now() + Duration::from_secs(1);
                    if self.history_retries.insert(id.clone(), retry_at).is_none() {
                        self.state.notice = Some(Err(format!("保存任务状态失败：{error}")));
                        changed = true;
                    }
                    if !final_snapshot {
                        continue;
                    }
                    let failure = exit::ExitHistoryError::new(snapshot, error.to_string());
                    changed |= errors.get(id) != Some(&failure);
                    errors.insert(id.clone(), failure);
                } else {
                    changed |= self.history_retries.remove(id).is_some();
                    errors.remove(id);
                }
                Self::publish_feedback(
                    &mut self.awaiting_feedback,
                    &mut self.frozen_feedback,
                    &mut self.feedback_sequence,
                    &mut self.state.activity,
                    id,
                    &snapshot.executions,
                );
            }
            if self.exit_started.is_none() {
                changed |= self.advance_stops(catalog);
                changed |= self.advance_dependencies(catalog);
                changed |= self.advance_upgrades(catalog);
                changed |= self.poll_debug_updates(catalog);
            }
            changed |= self.advance_runtime(catalog);
            match self.diagnostics.flush(catalog, std::time::Instant::now()) {
                Ok(persisted) => changed |= persisted,
                Err(error) => {
                    self.state.notice = Some(Err(format!("保存诊断失败：{error}")));
                    changed = true;
                }
            }
            // 依赖恢复或故障恢复可能刚创建新运行代，须继续轮询它的首次注册或失败。
            observing |= self
                .live
                .iter()
                .any(|(id, s)| !s.is_finished() || !self.state.sessions.contains_key(id));
            observing |= self.upgrades.values().any(UpgradeFlow::observing);
            changed |= self.history_wakeup_in() == Some(Duration::ZERO);
            if self.state.activity.closing {
                // Close is queued after receipts already emitted by the UI. Dropping
                // its snapshot receiver alone does not mean the command queue is empty.
                changed |= self.advance_exit(service_closed);
                observing |= self.exit_started.is_some();
            }
            if changed && !updates.is_closed() {
                self.state.activity.history_read_error = self.read_tasks(catalog);
                self.state.revision += 1;
                // Reuse this index in every reader of the immutable published snapshot.
                let _ = self.state.published_actions();
                // 窗口先销毁也要消费此前入队的命令；服务由 Close 或请求端断开结束。
                let _ = updates.force_send(self.view_snapshot());
            }
            if self.state.activity.exit_ready {
                // For a normal exit the UI barrier has already ordered all receipts.
                break;
            }
            changed = false;
            let poll = if observing {
                Duration::from_millis(120)
            } else {
                Duration::from_secs(15)
            };
            let poll = self
                .debug_updates
                .as_ref()
                .filter(|_| self.exit_started.is_none())
                .map_or(poll, |inbox| poll.min(inbox.wakeup_in()));
            let wait = self
                .history_wakeup_in()
                .filter(|_| !updates.is_closed())
                .map_or(poll, |until| poll.min(until));
            let wait = retry_feedback.map_or(wait, |at| {
                wait.min(at.saturating_duration_since(std::time::Instant::now()))
            });
            let wait = self
                .history_retries
                .values()
                .chain(self.diagnostics.retry_at.iter())
                .chain(self.runtime.recovery_deadlines())
                .chain(self.lifecycle_retries.values())
                .min()
                .map_or(wait, |at| {
                    wait.min(at.saturating_duration_since(std::time::Instant::now()))
                });
            // Publish eligibility only between mutations. Read-only queries can share
            // this idle interval and do not restart the deadline for scheduled work.
            selection_permits.revalidate(&self.state);
            let until = std::time::Instant::now() + wait;
            let next_command = loop {
                match requests
                    .recv_timeout(until.saturating_duration_since(std::time::Instant::now()))
                {
                    Ok(Command::SelectionNeeded { trigger, reply }) => {
                        let _ = reply.try_send(selection_permits.issue(&self.state, trigger));
                        if std::time::Instant::now() >= until {
                            break Err(RecvTimeoutError::Timeout);
                        }
                    }
                    other => break other,
                }
            };
            // Includes autonomous runtime/upgrade/exit progress on a timer tick.
            selection_permits.suspend();
            let command = match next_command {
                Ok(command) => command,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            };
            if let Command::PanelActivationFailed(failure) = command {
                if let Err(error) = failure.write(catalog.platform_dir()) {
                    host_log(format_args!(
                        "event=panel_diagnostic_write_failed request_id={} system_code={:?}",
                        failure.request_id,
                        error.raw_os_error()
                    ));
                    self.state.notice = Some(Err(format!("命令面板唤起诊断写入失败：{error}")));
                    changed = true;
                }
                continue;
            }
            let (foreground, command) = match command {
                Command::FromForeground(source, inner) => (Some(source), *inner),
                other => (None, other),
            };
            let (origin, command) = match command {
                Command::FromSurface(origin, inner) => (origin, *inner),
                command => (
                    foreground.as_ref().map(|s| s.surface()).unwrap_or_default(),
                    command,
                ),
            };
            if matches!(command, Command::SystemEnding) {
                return self.end_system_session(catalog.clone(), &updates);
            }
            if matches!(command, Command::Close) {
                service_closed = true;
                self.begin_exit(false);
                changed = true;
                continue;
            }
            if let Command::FeedbackPresented(through) = command {
                let queue = &mut self.state.activity.feedback;
                if queue.first().is_some_and(|f| f.sequence <= through) {
                    Arc::make_mut(queue).retain(|f| f.sequence > through);
                    changed = true;
                }
                continue;
            }
            if let Command::ExitFeedbackDrained(through) = command {
                if self.state.activity.exit_feedback_barrier == Some(through)
                    && self.exit_feedback_ack != Some(through)
                {
                    self.exit_feedback_ack = Some(through);
                    changed = true;
                }
                continue;
            }
            if let Command::FeedbackOutcome {
                execution,
                channel,
                status,
            } = command
            {
                if self.pending_feedback.insert((execution, channel), status) != Some(status) {
                    self.feedback_receipt_revision += 1;
                    // A previous confirmation cannot authorize dropping a different batch.
                    if let Some(error) = &mut self.state.activity.exit_history_errors.receipts {
                        error.revision = self.feedback_receipt_revision;
                        error.count = self.pending_feedback.len();
                        changed |= self.exit_started.is_some();
                    }
                }
                continue;
            }
            self.state.completed += 1;
            let exit_decision = self.state.activity.choosing_exit
                && matches!(
                    command,
                    Command::Activity(
                        ActivityCommand::KeepRunning | ActivityCommand::BeginExit { .. }
                    )
                );
            if self.state.activity.closing
                && !exit_decision
                && !matches!(
                    command,
                    Command::Panel(_)
                        | Command::Wheel(_)
                        | Command::Activity(
                            ActivityCommand::ForceExit(_)
                                | ActivityCommand::RetryExitHistory
                                | ActivityCommand::ExitWithoutHistory(_)
                        )
                        | Command::Runtime(
                            RuntimeCommand::ScriptEditorClose { .. }
                                | RuntimeCommand::Cancel { .. }
                                | RuntimeCommand::Force(_)
                                | RuntimeCommand::Resync
                        )
                )
            {
                if let Some(source) = foreground {
                    source.finish("cancelled", None);
                }
                self.state.notice = Some(Err("正在退出，已停止接收新请求。".into()));
                changed = true;
                continue;
            }
            self.entry_surface = origin;
            self.entry_foreground = foreground;
            let result = self.apply(command, catalog);
            if let Some(source) = self.entry_foreground.take() {
                if !source.enrolled() {
                    source.finish("legacy", None);
                } else if result.is_err() {
                    source.finish("unavailable", None);
                }
            }
            self.entry_surface = Default::default();
            self.state.notice = result.transpose();
            changed = true;
        }
        self.finish_sessions(catalog, None)
    }

    fn flush_feedback(&mut self, catalog: &Catalog, final_attempt: bool) -> io::Result<()> {
        if !self.pending_feedback.is_empty() {
            if let Err(error) =
                catalog.write_feedback_outcomes(&self.pending_feedback, final_attempt)
            {
                self.state.activity.exit_history_errors.receipts = Some(exit::ExitFeedbackError {
                    revision: self.feedback_receipt_revision,
                    count: self.pending_feedback.len(),
                    message: error.to_string(),
                });
                return Err(io::Error::other(error));
            }
            self.pending_feedback.clear();
            self.state.activity.exit_history_errors.receipts = None;
        }
        Ok(())
    }

    fn finish_sessions(
        mut self,
        catalog: &Catalog,
        system_deadline: Option<std::time::Instant>,
    ) -> io::Result<()> {
        let mut first_error = self.flush_feedback(catalog, true).err();
        self.close_upgrade_workers();
        for (id, mut session) in self.live {
            let result = session.shutdown_with_snapshot().and_then(|snapshot| {
                let already_saved = !self.history_retries.contains_key(&id)
                    && !self
                        .state
                        .activity
                        .exit_history_errors
                        .sessions
                        .contains_key(&id)
                    && self.state.sessions.get(&id).is_some_and(|saved| {
                        saved.runtime_id == snapshot.runtime_id
                            && saved.revision == snapshot.revision
                    });
                if already_saved
                    || self
                        .skipped_exit_history
                        .sessions
                        .get(&id)
                        .is_some_and(|error| error.matches(&snapshot))
                {
                    return Ok(());
                }
                loop {
                    match catalog.observe_executions(&id, &snapshot) {
                        Ok(()) => return Ok(()),
                        Err(error) => {
                            let remaining = system_deadline
                                .map(|deadline| {
                                    deadline.saturating_duration_since(std::time::Instant::now())
                                })
                                .unwrap_or_default();
                            if remaining.is_zero() || !crate::catalog::storage_busy(error.as_ref())
                            {
                                return Err(io::Error::other(error));
                            }
                            // Release the SQLite transaction between attempts. Every plugin
                            // shares the absolute Windows session-ending deadline.
                            thread::sleep(remaining.min(Duration::from_millis(25)));
                        }
                    }
                }
            });
            self.diagnostics.collect(&id, &session, usize::MAX);
            if let Err(error) = result {
                first_error.get_or_insert(error);
            }
        }
        // Shutdown has a single best-effort diagnostic write regardless of plugin count.
        self.diagnostics.retry_at = None;
        if let Err(error) = self.diagnostics.flush(catalog, std::time::Instant::now()) {
            host_log(format_args!("event=final_diagnostics_failed error={error}"));
        } else if self.diagnostics.retry_at.is_some() {
            host_log(format_args!("event=final_diagnostics_busy"));
        }
        first_error.map_or(Ok(()), Err)
    }

    fn archive(&mut self, id: &str) -> Result<(), String> {
        self.archive_preparing(id, || Ok(()))
            .map_err(|e| e.to_string())
    }

    fn background_storage(
        &mut self,
        id: &str,
        work: impl FnOnce(&mut Self) -> crate::catalog::CatalogResult<()>,
    ) -> Result<bool, String> {
        let now = std::time::Instant::now();
        if self.lifecycle_retries.get(id).is_some_and(|at| *at > now) {
            return Ok(false);
        }
        match work(self) {
            Err(error) if crate::catalog::storage_busy(error.as_ref()) => {
                self.lifecycle_retries
                    .insert(id.into(), now + Duration::from_secs(1));
                Ok(false)
            }
            result => {
                self.lifecycle_retries.remove(id);
                result.map(|()| true).map_err(|e| e.to_string())
            }
        }
    }

    fn background_archive(&mut self, id: &str) -> Result<bool, String> {
        self.background_storage(id, |lib| lib.archive_preparing(id, || Ok(())))
    }

    fn archive_preparing<T>(
        &mut self,
        id: &str,
        prepare: impl FnOnce() -> crate::catalog::CatalogResult<T>,
    ) -> crate::catalog::CatalogResult<T> {
        let Some(session) = self.live.get_mut(id) else {
            return prepare();
        };
        let snapshot = session.shutdown_with_snapshot()?;
        Self::freeze_feedback(
            &self.awaiting_feedback,
            &mut self.frozen_feedback,
            &self.state.activity,
            &self.state.packages,
            id,
            &snapshot.executions,
        );
        if let Some(c) = &self.activity_store {
            c.observe_executions(id, &snapshot)?;
        }
        // Keep the old generation until storage and preparation for its successor both succeed.
        let prepared = prepare()?;
        if let Some(record) = self.state.force_uninstalls.get_mut(id) {
            record.observe(&snapshot);
        }
        Self::publish_feedback(
            &mut self.awaiting_feedback,
            &mut self.frozen_feedback,
            &mut self.feedback_sequence,
            &mut self.state.activity,
            id,
            &snapshot.executions,
        );
        // An unresolved result from a reaped process can no longer arrive.
        for execution in &snapshot.executions {
            self.awaiting_feedback.remove(&execution.id);
        }
        if let SessionPhase::Failed(reason) = snapshot.phase {
            self.state.issues.insert(id.to_owned(), reason);
        } else {
            self.state.issues.remove(id);
        }
        self.diagnostics.collect(id, session, usize::MAX);
        self.live.remove(id);
        self.history_retries.remove(id);
        self.state.activity.exit_history_errors.sessions.remove(id);
        self.state.sessions.remove(id);
        let history = self.state.previous.entry(id.to_owned()).or_default();
        history.extend(snapshot.executions);
        if history.len() > 100 {
            history.drain(..history.len() - 100);
        }
        Ok(prepared)
    }

    fn start(&mut self, catalog: &Catalog, id: &str) -> Result<(), String> {
        if let Some(issue) = self.state.dependency_issue(id) {
            return Err(issue);
        }
        let package = catalog
            .prepare_session(id, Duration::from_secs(3))
            .map_err(|e| e.to_string())?;
        self.start_session(id, package).map_err(|e| e.to_string())
    }

    fn start_session(
        &mut self,
        id: &str,
        package: crate::catalog::RuntimePackage,
    ) -> io::Result<()> {
        let session = Session::enable(package)?;
        self.live.insert(id.to_owned(), session);
        self.state.issues.remove(id);
        Ok(())
    }

    fn set_enabled(&mut self, catalog: &Catalog, id: &str, enabled: bool) -> Result<(), String> {
        catalog.set_enabled(id, enabled)?;
        if self
            .state
            .activity
            .prompt
            .as_ref()
            .is_some_and(|p| p.plugin == id)
        {
            self.state.activity.prompt = None;
        }
        self.invalidate_upgrade_preview(id);
        if let Some(pkg) = self
            .state
            .packages
            .iter_mut()
            .find(|p| p.manifest.plugin_id == id)
        {
            pkg.enabled = enabled;
        }
        Ok(())
    }

    fn refresh(&mut self, catalog: &Catalog) -> Result<(), String> {
        self.state.runtime.choices = catalog
            .runtime_choices()?
            .into_iter()
            .map(|(p, k, v)| ((p, k), v))
            .collect();
        self.state.runtime.blocked = self
            .state
            .runtime
            .choices
            .iter()
            .filter(|((_, key), value)| key == "recoveryPaused" && *value == "true")
            .map(|((id, _), _)| id.clone())
            .collect();
        let packages = catalog.list()?;
        let retained = catalog.list_retained()?;
        self.state.entrypoint_preferences = Arc::new(
            catalog
                .entrypoint_preferences()
                .map_err(|e| e.to_string())?,
        );
        self.state.ai = catalog.ai_settings().map_err(|e| e.to_string())?;
        self.state.favorites = Arc::new(catalog.favorites().map_err(|e| e.to_string())?);
        self.state.wheel = Arc::new(catalog.wheel_layout().map_err(|e| e.to_string())?);
        self.state.usage = Arc::new(catalog.usage().map_err(|e| e.to_string())?);
        self.state.activity.load_preferences(catalog, &packages)?;
        self.state.packages = packages;
        self.state.retained = retained;
        Ok(())
    }

    fn force_awaits_exit(&self, id: &str) -> bool {
        self.state.pending_uninstalls.contains_key(id)
            && self.state.sessions.get(id).is_some_and(|s| {
                matches!(
                    s.force_stop,
                    Some(ForceStopState::Requested | ForceStopState::Failed(_))
                )
            })
    }

    fn advance_stops(&mut self, catalog: &Catalog) -> bool {
        let mut ready = Vec::new();
        // 若停用后又确认卸载，保留先前的排空承诺，但同一会话只回收一次。
        let disabling = self.state.pending_disables.iter().filter(|id| {
            !self.state.pending_uninstalls.contains_key(*id) && !self.state.issues.contains_key(*id)
        });
        for id in self.state.pending_uninstalls.keys().chain(disabling) {
            if let Some(session) = self.live.get(id)
                && !session.is_finished()
            {
                if !session.has_active_execution() {
                    session.request_stop();
                }
            } else if !self.force_awaits_exit(id) {
                ready.push(id.clone());
            }
        }
        let mut changed = false;
        for id in ready {
            if let Some(&delete_data) = self.state.pending_uninstalls.get(&id) {
                changed |= self.finish_uninstall(catalog, &id, delete_data);
                continue;
            }
            self.state.notice = Some(match self.background_archive(&id) {
                Ok(false) => continue,
                Ok(true) => {
                    self.state.pending_disables.remove(&id);
                    host_log(format_args!("event=plugin_disabled plugin_id={id:?}"));
                    Ok(format!("已停用 {id}，保存的参数仍可在下次启用时使用。"))
                }
                Err(reason) => {
                    // 保留原会话；用户重试时继续核对同一个进程的退出结果。
                    self.state.issues.insert(id, reason.clone());
                    Err(reason)
                }
            });
            changed = true;
        }
        changed
    }

    fn finish_uninstall(&mut self, catalog: &Catalog, id: &str, delete_data: bool) -> bool {
        let result = match self.background_storage(id, |lib| {
            lib.archive_preparing(id, || {
                catalog.uninstall_with_timeout(id, delete_data, Duration::ZERO)
            })
        }) {
            Ok(false) => return false,
            Ok(true) => Ok(()),
            Err(error) => Err(format!("卸载未完成：{error}。排除问题后可按原选择重试。")),
        };
        self.state.pending_uninstalls.remove(id);
        self.state.pending_disables.remove(id);
        if let Some(record) = self.state.force_uninstalls.get_mut(id)
            && self.state.uninstall_operations.get(id) == Some(&record.target.operation)
        {
            record.cleanup = match &result {
                Ok(()) => ForceCleanup::Completed,
                Err(error) => ForceCleanup::Failed(error.clone()),
            };
        }
        if let Err(error) = &result {
            self.state.issues.insert(id.to_owned(), error.clone());
        } else {
            self.state.uninstall_operations.remove(id);
            self.state.issues.remove(id);
            if delete_data {
                self.diagnostics.discard(id);
                self.state.previous.remove(id);
                Arc::make_mut(&mut self.state.activity.feedback).retain(|f| f.plugin != id);
            }
            host_log(format_args!(
                "event=package_uninstalled plugin_id={id:?} delete_data={delete_data}"
            ));
        }
        let refresh = self.refresh(catalog);
        self.state.notice = Some(result.and(refresh).map(|()| {
            if delete_data {
                format!("已卸载 {id} 并清除其配置和标准数据。")
            } else {
                format!("已卸载 {id}，已保留配置和标准数据。")
            }
        }));
        true
    }

    fn force_uninstall(
        &mut self,
        catalog: &Catalog,
        target: ForceUninstallTarget,
    ) -> Result<String, String> {
        let id = &target.plugin;
        let stale = "卸载范围、进程或在途调用已改变，请重新查看当前状态。";
        let session = self.live.get_mut(id).ok_or(stale)?;
        let snapshot = session.snapshot();
        if self.state.force_target_for_snapshot(id, &snapshot).as_ref() != Some(&target) {
            return Err(stale.into());
        }
        let identity = snapshot.process.ok_or(stale)?;
        // 先持久化需要核实退出的进程身份。强停授权仅属于当前会话的本次确认。
        catalog.guard_force_uninstall(id, target.delete_data, &identity)?;
        session.request_force_stop(target.revision, target.active_executions.iter().map(|(id, _)| id.clone()).collect(), || {
            host_log(format_args!(
                "event=uninstall_force_confirmed plugin_id={id:?} runtime_id={} generation={} plugin_pid={} operation={} delete_data={} active_executions={:?}",
                target.runtime_id,
                target.generation,
                target.pid,
                target.operation,
                target.delete_data,
                target.active_executions
            ));
        })?;
        let snapshot = session.snapshot();
        let notice = match &snapshot.force_stop {
            Some(ForceStopState::Failed(reason)) => Err(format!(
                "强制停止失败：{reason}。可继续等待，或重新确认强制停止。"
            )),
            _ => Ok(format!(
                "已确认强制停止 {id}，核实原进程退出后将按原选择清理。"
            )),
        };
        let mut record = ForceUninstallRecord {
            target,
            stop: ForceStopState::Requested,
            cleanup: ForceCleanup::Waiting,
            execution_states: BTreeMap::new(),
            attempt: self.state.completed,
        };
        record.observe(&snapshot);
        self.state
            .force_uninstalls
            .insert(record.target.plugin.clone(), record);
        notice
    }

    fn apply(&mut self, command: Command, catalog: &Catalog) -> Result<Option<String>, String> {
        match &command {
            Command::Enable(id)
            | Command::Disable(id)
            | Command::Invoke { plugin: id, .. }
            | Command::Save { plugin: id, .. }
            | Command::Uninstall { plugin: id, .. }
                if self.state.upgrade_blocks(id) =>
            {
                return Err("该插件正在升级或等待恢复，暂不接受此操作。".into());
            }
            _ => {}
        }
        match &command {
            Command::Enable(id)
            | Command::Disable(id)
            | Command::Invoke { plugin: id, .. }
            | Command::Save { plugin: id, .. }
                if self.state.pending_uninstalls.contains_key(id) =>
            {
                return Err("正在等待卸载，请等现有调用和插件进程结束。".into());
            }
            _ => {}
        }
        match command {
            Command::FromSurface(..) | Command::FromForeground(..) => {
                unreachable!("source extracted before admission")
            }
            Command::PanelActivationFailed(_) | Command::SelectionNeeded { .. } => {
                unreachable!("handled by serve")
            }
            Command::FeedbackOutcome { .. }
            | Command::FeedbackPresented(_)
            | Command::ExitFeedbackDrained(_) => {
                unreachable!("feedback is handled by serve")
            }
            Command::Panel(command) => return self.panel_command(catalog, command),
            Command::Wheel(command) => return self.wheel_command(catalog, command),
            Command::Activity(command) => return self.activity_command(catalog, command),
            Command::Runtime(command) => {
                return self
                    .runtime_command(catalog, command)
                    .map(|notice| (!notice.is_empty()).then_some(notice));
            }
            Command::Governance(cmd) => return self.governance_command(catalog, cmd),
            Command::AiSettings(cmd) => self.ai_settings_command(catalog, cmd),
            Command::Import(path) => self.inspect_import(catalog, path),
            Command::PrepareUpgrade { plugin, source } => {
                self.preview_upgrade(catalog, plugin, source)
            }
            Command::ApproveUpgrade { plugin, token } => {
                self.approve_upgrade(catalog, plugin, &token)
            }
            Command::CancelUpgrade { plugin, token } => {
                self.cancel_upgrade(catalog, &plugin, &token)
            }
            Command::RetryUpgrade { plugin, token } => self.retry_upgrade(catalog, &plugin, &token),
            Command::ForceUpgrade(target) => self.force_upgrade(catalog, target),
            Command::Enable(id) => {
                if let Some(issue) = self.state.dependency_issue(&id) {
                    return Err(issue);
                }
                if self.state.pending_disables.contains(&id) {
                    return Err("正在停用，请等待现有调用和插件进程结束后再启用。".into());
                }
                if self.live.get(&id).is_some_and(|s| !s.is_finished()) {
                    return Err("插件已有运行实例，请等待其退出后再启用。".into());
                }
                self.archive(&id)?;
                self.set_enabled(catalog, &id, true)?;
                self.reset_runtime_failures(catalog, &id)?;
                if self.start_on_enable(&id)
                    && let Err(error) = self.start(catalog, &id)
                {
                    self.state.issues.insert(id.clone(), error.clone());
                    self.set_enabled(catalog, &id, false)?;
                    return Err(error);
                }
                Ok("已保存此插件的启用选择。".into())
            }
            Command::Disable(id) => {
                self.set_enabled(catalog, &id, false)?;
                self.state.issues.remove(&id);
                if let Some(session) = self.live.get(&id) {
                    session.require_graceful_exit();
                    self.state.pending_disables.insert(id.clone());
                    host_log(format_args!(
                        "event=plugin_disable_requested plugin_id={id:?}"
                    ));
                    Ok(format!(
                        "已停止接收 {id} 的新调用，正在等待现有调用和插件进程结束。"
                    ))
                } else {
                    Ok("已停用，保存的参数仍可在下次启用时使用。".into())
                }
            }
            Command::Uninstall {
                plugin,
                delete_data,
            } => {
                if self.state.pending_uninstalls.contains_key(&plugin) {
                    return Err("本次卸载正在等待插件退出。".into());
                }
                catalog.begin_uninstall(&plugin, delete_data)?;
                self.invalidate_upgrade_preview(&plugin);
                if let Some(session) = self.live.get(&plugin) {
                    session.require_graceful_exit();
                }
                self.state
                    .pending_uninstalls
                    .insert(plugin.clone(), delete_data);
                self.state
                    .uninstall_operations
                    .entry(plugin.clone())
                    .or_insert(self.state.completed);
                self.state.issues.remove(&plugin);
                self.state.packages = catalog.list()?;
                Ok(format!(
                    "正在等待 {plugin} 的在途调用和插件进程结束，随后卸载。"
                ))
            }
            Command::ForceUninstall(target) => self.force_uninstall(catalog, target),
            Command::Save {
                plugin,
                action,
                contract,
                input,
            } => {
                catalog.save_config(&plugin, &action, &contract, &input)?;
                self.state.packages = catalog.list()?;
                Ok("已保存此动作的参数。".into())
            }
            Command::Invoke {
                plugin,
                action,
                contract,
                input,
            } => {
                return self
                    .request_action(catalog, plugin, action, &contract, input)
                    .map(|r| r.notice());
            }
            Command::Close | Command::SystemEnding => unreachable!(),
        }
        .map(Some)
    }
}
