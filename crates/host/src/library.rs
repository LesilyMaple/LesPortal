mod ai_settings;
mod clipboard;
mod entrypoints;
mod icons;
pub(crate) use icons::IconFavorite;
mod panel;
pub(crate) use ai_settings::{AiSettingsCommand, ai_error_hint};
mod selection;
pub(crate) use selection::SelectionPermit;
mod wheel;
#[cfg(test)]
mod wheel_tests;
pub(crate) use wheel::{WheelCommand, WheelSlotEdit, WheelTrigger};
#[cfg(test)]
mod panel_tests;
pub(crate) use crate::catalog::TargetId;
pub(crate) use panel::{
    ConfigDeletion, ContextFields, PanelCommand, PanelContext, PanelEntry, PanelReceipt,
};
mod governance;
mod lifecycle;
mod stops;
pub(crate) use stops::{ForceCleanup, ForceUninstallTarget};
use stops::{ForceUninstallRecord, PendingDisables};
mod upgrade;
pub(crate) use governance::{GovernanceCommand, ImportIssue, TranslationReadingChange};
mod activity;
mod catalog_sync;
mod completion;
mod cycle;
mod debug_updates;
mod diagnostics;
mod dispatch;
mod exit;
mod feedback;
mod file_unlocker;
mod history;
mod official;
mod publication;
pub(crate) mod quick_preview;
pub(crate) use activity::{
    ActivityCommand, HistoryClearTarget, SelectionTrigger, SubmissionFailure, TaskFileError,
    TaskFileOutput, TaskFileRequest,
};
pub(crate) use exit::{ExitHistoryErrors, ExitTarget};
pub(crate) use official::OfficialCommand;
mod runtime;
use completion::CompletionTracker;
use dispatch::CommandOutcome;
pub(crate) use runtime::{RuntimeCommand, RuntimeState, TaskForceTarget};
use upgrade::UpgradeFlow;
pub(crate) use upgrade::{UpgradeForceTarget, UpgradePhase, UpgradeView};

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::catalog::{Catalog, InstalledPackage};
use crate::performance::Stage;
use crate::plugin_process::host_log;
use crate::session::{
    Execution, ExecutionState, ForceStopState, ManagerWake, Session, SessionPhase, SessionSnapshot,
};

pub(crate) enum Command {
    Cloud(crate::cloud::Action),
    AppearanceSaved,
    /// A page can have one outstanding request. Desktop commands can interleave
    /// and snapshots can coalesce, so the global command count is not an ack.
    FromPage(u64, Box<Command>),
    /// Independent settings have an ordered snapshot acknowledgement and
    /// separate results, so coalescing snapshots cannot drop an error.
    FromPageEdit(u64, Box<Command>, async_channel::Sender<Result<(), String>>),
    /// Catalog controls can save independently. The snapshot acknowledges the
    /// ordered requests, while each PanelCommand carries its own result.
    FromCatalog(u64, PanelCommand),
    PanelActivationFailed(crate::platform_log::PanelFailure),
    FromDesktop(
        Option<Arc<crate::desktop::foreground::Source>>,
        std::time::Instant,
        Box<Command>,
    ),
    FromSurface(
        std::sync::Weak<crate::desktop::interaction::Origin>,
        Box<Command>,
    ),
    // Internal scheduling token only. The requests stay in their session queues.
    SessionsReady(Arc<AtomicBool>),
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
    ClipboardSettings {
        hash: String,
        source: String,
        generation: u64,
        request: lesportal_protocol::clipboard::ClipboardRequest,
        reply: crate::session::ClipboardReply,
    },
    AiSettings(AiSettingsCommand),
    Activity(ActivityCommand),
    Runtime(RuntimeCommand),
    Official(OfficialCommand),
    Import(PathBuf),
    PrepareUpgrade {
        plugin: String,
        source: PathBuf,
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

#[derive(Clone, Default)]
pub(crate) enum PageFeedback {
    #[default]
    Silent,
    Error(String),
}

impl Command {
    pub(crate) fn from_desktop(
        source: Option<Arc<crate::desktop::foreground::Source>>,
        command: Self,
    ) -> Self {
        Self::FromDesktop(source, std::time::Instant::now(), Box::new(command))
    }

    fn operation(&self) -> &'static str {
        match self {
            Self::Import(_) => "plugin_import",
            Self::Official(OfficialCommand::SetSource { .. }) => "plugin_setting",
            Self::Official(_) => "official_plugins",
            Self::PrepareUpgrade { .. }
            | Self::RetryUpgrade { .. }
            | Self::ForceUpgrade(_)
            | Self::CancelUpgrade { .. } => "plugin_upgrade",
            Self::Uninstall { .. } | Self::ForceUninstall(_) => "plugin_uninstall",
            Self::Enable(_) => "plugin_enable",
            Self::Disable(_) => "plugin_disable",
            Self::Governance(_) | Self::ClipboardSettings { .. } => "plugin_setting",
            Self::AiSettings(_) => "ai_setting",
            Self::Activity(ActivityCommand::LoginStart(_)) => "login_start",
            Self::Activity(ActivityCommand::WriteFile { request, .. }) => match request {
                TaskFileRequest::Export { .. } => "diagnostics_export",
                TaskFileRequest::Deliver { .. } => "result_delivery",
            },
            Self::Activity(ActivityCommand::Desktop(_) | ActivityCommand::Blacklist(_)) => {
                "desktop_preferences"
            }
            Self::Activity(
                ActivityCommand::HotkeyWithContext(..) | ActivityCommand::QuickPreview(_),
            ) => "hotkey_submit",
            Self::Activity(_) => "task_activity",
            Self::Panel(_) => "panel_command",
            Self::Wheel(_) => "wheel_command",
            Self::Runtime(_) => "runtime_command",
            Self::Invoke { .. } => "action_invoke",
            Self::Save { .. } => "action_save",
            _ => "platform_command",
        }
    }
}

pub(crate) fn public_error(step: &str, reason: &str) -> String {
    // Preserve actionable validation (including conflicts and data-loss warnings),
    // but never surface an OS error chain, internal identifier or package path.
    let reason = reason
        .split_once(" · ")
        .filter(|(code, _)| {
            code.contains('_')
                && code
                    .bytes()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
        })
        .map_or(reason, |(_, advice)| advice);
    if !reason.is_empty()
        && reason.chars().count() <= 110
        && reason.chars().any(|ch| ('一'..='鿿').contains(&ch))
        && !reason
            .split(|ch: char| !ch.is_ascii_hexdigit() && ch != '-')
            .any(|token| token.len() >= 32 && uuid::Uuid::parse_str(token).is_ok())
        && ![
            "(os error ",
            "HRESULT",
            "0x",
            "SQLite",
            "SQLITE_",
            "PID ",
            "pid=",
            "系统错误 ",
            "执行 ID",
            "org.lesportal.",
            ":\\",
            "\n",
            "serde_json",
        ]
        .iter()
        .any(|s| reason.contains(s))
    {
        return reason.to_owned();
    }
    match step {
        "plugin_import" => "无法安装插件，请检查插件包和目录权限。",
        "import_enable" => "插件已安装，启用未完成。请在插件详情中检查后重试启用。",
        "official_bundle" => "预装未完成，请重新获取完整发行包并重启。",
        "official_plugins" => "操作未完成，请检查插件包、目录权限或网络后重试。",
        "plugin_upgrade" => "升级未完成，请在插件详情中检查并重试。",
        "plugin_uninstall" => "卸载未完成，请关闭占用文件的程序后重试。",
        "ai_setting" => "无法保存连接，请检查服务地址和密钥。",
        "plugin_setting" | "desktop_preferences" => "未能保存设置，请检查目录权限后重试。",
        _ => "操作未完成，请查看任务中心的诊断。",
    }
    .into()
}

#[derive(Clone, Copy, Default)]
pub(crate) struct StorageWarning {
    pub records_pending: bool,
    pub receipts_pending: bool,
    pub diagnostics_lost: bool,
    pub panel_log_lost: bool,
}

#[derive(Clone, Default)]
pub(crate) struct LibraryState {
    pub cloud: Arc<crate::cloud::View>,
    pub revision: u64,
    pub official: official::OfficialState,
    pub ai: crate::catalog::ai::AiSettings,
    pub translation_sources: Option<Result<lesportal_translation_preferences::Sources, String>>,
    pub translation_reading:
        Option<Result<lesportal_translation_preferences::ReadingPreferences, String>>,
    pub recording_tool: Option<Result<Arc<lesportal_recording_tool::FfmpegSettings>, String>>,
    pub ai_running: usize,
    pub ai_probe: BTreeMap<String, (String, bool, Option<Result<Vec<String>, String>>)>,
    pub activity: activity::ActivityState,
    pub wheel: Arc<crate::catalog::wheel::WheelLayout>,
    pub runtime: RuntimeState,
    pub favorites: Arc<BTreeSet<TargetId>>,
    pub(crate) icons: Arc<BTreeMap<TargetId, lesportal_ui::ScriptIcon>>,
    pub(crate) icon_history: Arc<lesportal_ui::IconHistory>,
    entrypoint_preferences: Arc<crate::catalog::EntrypointPreferences>,
    usage: Arc<sum_tree::TreeMap<TargetId, (u64, i64)>>,
    dependencies: governance::DependencyCache,
    pub packages: Vec<InstalledPackage>,
    pub retained: Vec<InstalledPackage>,
    pub upgrades: BTreeMap<String, UpgradeView>,
    waiting_dependencies: BTreeSet<String>,
    pub pending_disables: PendingDisables,
    pub pending_uninstalls: BTreeMap<String, bool>,
    uninstall_operations: BTreeMap<String, u64>,
    pub force_uninstalls: BTreeMap<String, ForceUninstallRecord>,
    pub sessions: BTreeMap<String, SessionSnapshot>,
    pub previous: BTreeMap<String, Vec<Execution>>,
    pub issues: BTreeMap<String, String>,
    pub completed: u64,
    pub page_ack: u64,
    pub page_edit_ack: u64,
    pub catalog_ack: u64,
    pub page_ok: bool,
    pub page_feedback: PageFeedback,
    pub storage_warning: StorageWarning,
    pub imported: Option<(u64, String)>,
    pub import_issues: BTreeMap<String, governance::ImportNotice>,
    pub notice: Option<Result<String, String>>,
    pub writable: bool,
}

impl LibraryState {
    // Resolve the destination before writing so publication after commit cannot fail.
    fn package_mut(&mut self, id: &str) -> Result<&mut InstalledPackage, String> {
        self.packages
            .iter_mut()
            .find(|p| p.manifest.plugin_id == id)
            .ok_or_else(|| lesportal_ui::zh!("invoke.uninstalled").into())
    }

    fn action_destination(
        &mut self,
        id: &str,
        action: &str,
        contract: &str,
    ) -> Result<&mut InstalledPackage, String> {
        let package = self.package_mut(id)?;
        if package.action_contract(action).as_deref() != Some(contract) {
            return Err(lesportal_ui::zh!("invoke.replaced").into());
        }
        Ok(package)
    }
}

// Timestamp the actual channel handoff, including commands without a desktop
// origin. Preserve the channel's disconnect semantics and return the original
// command on send failure.
#[derive(Clone)]
pub(crate) struct CommandSender(Arc<Sender<(Instant, Command)>>);

impl CommandSender {
    pub(crate) fn channel() -> (Self, Receiver<(Instant, Command)>) {
        let (commands, requests) = mpsc::channel();
        (Self(Arc::new(commands)), requests)
    }

    fn manager_wake(&self) -> ManagerWake {
        // One outstanding token for the entire library. A live session must
        // not keep the command channel connected after the last owner leaves.
        let commands = Arc::downgrade(&self.0);
        let pending = Arc::new(AtomicBool::new(false));
        Arc::new(move || {
            if !pending.swap(true, Ordering::AcqRel)
                && let Some(tx) = commands.upgrade()
            {
                let _ = tx.send((Instant::now(), Command::SessionsReady(Arc::clone(&pending))));
            }
        })
    }

    pub(crate) fn send(&self, command: Command) -> Result<(), mpsc::SendError<Command>> {
        self.0
            .send((Instant::now(), command))
            .map_err(|mpsc::SendError((_, command))| mpsc::SendError(command))
    }
}

pub(crate) struct Connection {
    pub commands: CommandSender,
    pub updates: async_channel::Receiver<Arc<LibraryState>>,
    pub platform_dir: PathBuf,
}

pub(crate) struct LibraryService {
    commands: CommandSender,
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
        let platform_dir = root.join("Data/Platform");
        let (commands, requests) = CommandSender::channel();
        let manager_wake = commands.manager_wake();
        let (updates, stream) = async_channel::bounded(1);
        let worker = thread::Builder::new()
            .name("plugin-library".into())
            .spawn(move || {
                let _diagnostics = crate::platform_log::start(root.join("Data/Platform"));
                let mut library = Library {
                    manager_wake: Some(manager_wake),
                    ..Default::default()
                };
                let catalog = if let Some(inbox) = inbox {
                    library.debug_updates = Some(debug_updates::Inbox::new(inbox));
                    Catalog::open_debug(&root)
                } else {
                    library.debug_updates = Some(debug_updates::Inbox::new(
                        if crate::installation::switchable() {
                            root.join("Updates")
                        } else {
                            root.join("plugin-updates/release")
                        },
                    ));
                    Catalog::open(&root)
                };
                match catalog.and_then(|catalog| {
                    catalog.reopen_tasks().map_err(|e| e.to_string())?;
                    library.activity_store = Some(catalog.clone());
                    if !catalog.debug_profile {
                        library.load_official(&catalog);
                    }
                    library.refresh(&catalog)?;
                    library.resume_upgrades(&catalog)?;
                    if let Some(notice) = &catalog.portable_notice {
                        library.state.notice = Some(Ok(notice.clone()));
                    }
                    Ok(catalog)
                }) {
                    Ok(catalog) => {
                        // 按插件的启用状态和后台运行开关恢复服务。
                        library.state.writable = true;
                        library.cloud.init(&root);
                        library.state.cloud = Arc::new(library.cloud.view.clone());
                        crate::host_update::health(false);
                        if !catalog.debug_profile && crate::installation::login::available() {
                            library.state.activity.login_start =
                                Some(crate::installation::login::initialize());
                        }
                        for package in library
                            .state
                            .packages
                            .clone()
                            .into_iter()
                            .filter(|p| p.enabled)
                        {
                            let id = package.manifest.plugin_id;
                            if !library.start_on_enable(&id) {
                                continue;
                            }
                            if let Err(reason) = library.start(&catalog, &id) {
                                library.state.issues.insert(id, reason);
                            }
                        }
                        crate::performance::Stage::HostReady.record(crate::performance::start());
                        library.serve(&catalog, requests, updates)
                    }
                    Err(reason) => {
                        crate::platform_log::record_failure("catalog_open", &reason);
                        if std::env::var_os("LESPORTAL_UPDATE_HEALTH").is_some() {
                            // The waiting updater still owns the recovery point.
                            std::process::exit(1);
                        }
                        host_log(format_args!("event=catalog_open_failed"));
                        library.publish_open_failure(&updates, reason);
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
    cloud: crate::cloud::Manager,
    cloud_installations: Option<BTreeMap<String, (String, bool)>>,
    preview: Option<(String, crate::desktop::file_preview::Request)>,
    manager_wake: Option<ManagerWake>,
    official: official::Manager,
    entry_foreground: Option<Arc<crate::desktop::foreground::Source>>,
    entry_surface: std::sync::Weak<crate::desktop::interaction::Origin>,
    exit: exit::ExitControl,
    activity_store: Option<Catalog>,
    submission_db: Option<rusqlite::Connection>,
    completion: CompletionTracker,
    feedback_receipts: feedback::FeedbackReceipts,
    history: history::HistoryState,
    diagnostics: diagnostics::Diagnostics,
    debug_updates: Option<debug_updates::Inbox>,
    lifecycle_retries: BTreeMap<String, std::time::Instant>,
    catalog_sync: catalog_sync::CatalogSync,

    recovery: runtime::RecoveryState,
    runtime: runtime::Coordinator,
    state: LibraryState,
    live: BTreeMap<String, Session>,
    upgrades: BTreeMap<String, UpgradeFlow>,
}

impl Library {
    fn serve(
        mut self,
        catalog: &Catalog,
        requests: Receiver<(Instant, Command)>,
        updates: publication::Updates,
    ) -> io::Result<()> {
        let mut changed = true;
        let mut service_closed = false;
        let mut selection_permits = selection::SelectionPermits::default();
        let mut publishing_import = None;
        loop {
            let mut cycle = Stage::ManagerCycle.timer();
            let progress = self.advance_cycle(catalog, service_closed);
            changed |= progress.changed;
            self.publish_if_changed(catalog, &updates, changed, &mut publishing_import);
            if self.state.activity.exit_ready {
                // For a normal exit the UI barrier has already ordered all receipts.
                break;
            }
            changed = false;
            let wait = self.next_wakeup_in(progress.observing, &updates);
            // Publish eligibility only between mutations. Read-only queries can share
            // this idle interval and do not restart the deadline for scheduled work.
            selection_permits.revalidate(&self.state);
            let until = std::time::Instant::now() + wait;
            let next_command = loop {
                // Selection queries share this idle interval. Exclude every wait,
                // but keep the work and the original timer deadline intact.
                let received = cycle.excluding(|| {
                    requests.recv_timeout(until.saturating_duration_since(Instant::now()))
                });
                let (queued, command) = match received {
                    Ok((_, Command::SessionsReady(pending))) => {
                        // Rearm before the next scan. Later enqueues can then wake
                        // us even if their particular queue was already drained.
                        pending.store(false, Ordering::Release);
                        break Err(RecvTimeoutError::Timeout);
                    }
                    Ok(request) => request,
                    Err(error) => break Err(error),
                };
                Stage::ManagerQueue.record(queued);
                let processing = Stage::ManagerCommand.timer();
                let Command::SelectionNeeded { trigger, reply } = command else {
                    break Ok((command, processing));
                };
                let _ = reply.try_send(selection_permits.issue(&self.state, trigger));
                if Instant::now() >= until {
                    break Err(RecvTimeoutError::Timeout);
                }
            };
            // Suspend permits before any mutation, including timer and session wakes.
            selection_permits.suspend();
            let (command, _processing) = match next_command {
                Ok(request) => request,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            };
            // Keep the command timer alive through synchronous shutdown. All
            // ordinary changes are published after the next runtime pass.
            match self.dispatch_command(catalog, command) {
                CommandOutcome::Unchanged => continue,
                CommandOutcome::Publish => {}
                CommandOutcome::PublishImport(id) => publishing_import = Some(id),
                CommandOutcome::ServiceClosed => service_closed = true,
                CommandOutcome::SystemEnding => {
                    return self.end_system_session(catalog.clone(), &updates);
                }
            }
            changed = true;
        }
        self.finish_sessions(catalog, None)
    }

    fn finish_sessions(
        mut self,
        catalog: &Catalog,
        system_deadline: Option<std::time::Instant>,
    ) -> io::Result<()> {
        // System shutdown and channel disconnect can bypass begin_exit. Drop
        // staged downloads here, outside the system-ending snapshot path.
        self.stop_official_updates();
        let mut first_error = self
            .feedback_receipts
            .flush(
                catalog,
                &mut self.state.activity.exit_history_errors.receipts,
                true,
            )
            .err();
        self.close_upgrade_workers();
        for (id, mut session) in self.live {
            let result = session.shutdown_with_snapshot().and_then(|snapshot| {
                self.history.write_on_shutdown(
                    catalog,
                    &id,
                    &snapshot,
                    &self.state,
                    self.exit.confirmed_session(&id),
                    system_deadline,
                )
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
        if id == quick_preview::PLUGIN {
            self.preview = None;
        }
        self.completion.freeze(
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
        self.completion
            .retire(&mut self.state.activity, id, &snapshot.executions);
        // Dependency retirement may follow a pause or a failed pause write.
        // Its process status must not clear the reason for manual recovery.
        if !self.state.runtime.blocked.contains(id) {
            if let SessionPhase::Failed(reason) = snapshot.phase {
                self.state.issues.insert(id.to_owned(), reason);
            } else {
                self.state.issues.remove(id);
            }
        }
        self.diagnostics.collect(id, session, usize::MAX);
        self.live.remove(id);
        self.history
            .forget_session(id, &mut self.state.activity.exit_history_errors.sessions);
        self.state.sessions.remove(id);
        CompletionTracker::retain_archived(
            self.state.previous.entry(id.to_owned()).or_default(),
            snapshot.executions,
        );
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
        let session = Session::enable(package, self.manager_wake.clone())?;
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

    fn apply(&mut self, command: Command, catalog: &Catalog) -> Result<Option<String>, String> {
        match &command {
            Command::Enable(id) | Command::Disable(id) | Command::Uninstall { plugin: id, .. }
                if self.state.upgrade_pending(id) =>
            {
                return Err("该插件已有升级任务，请等待结束或先取消升级。".into());
            }
            Command::Invoke { plugin: id, .. } | Command::Save { plugin: id, .. }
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
            Command::Cloud(action) => {
                let result = self.cloud.command(catalog, action);
                self.state.cloud = Arc::new(self.cloud.view.clone());
                return result.map(|_| None);
            }
            Command::FromPage(..)
            | Command::FromPageEdit(..)
            | Command::FromCatalog(..)
            | Command::FromSurface(..)
            | Command::FromDesktop(..) => {
                unreachable!("source extracted before admission")
            }
            Command::PanelActivationFailed(_)
            | Command::AppearanceSaved
            | Command::SelectionNeeded { .. }
            | Command::SessionsReady(_) => {
                unreachable!("handled before command execution")
            }
            Command::FeedbackOutcome { .. }
            | Command::FeedbackPresented(_)
            | Command::ExitFeedbackDrained(_) => {
                unreachable!("feedback is handled by dispatch_command")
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
            Command::ClipboardSettings {
                hash,
                source,
                generation,
                request,
                reply,
            } => {
                if let Err(reason) = self.clipboard_settings(
                    catalog,
                    &hash,
                    &source,
                    generation,
                    request,
                    reply.clone(),
                ) {
                    let _ = reply.try_send(Err(public_error("plugin_setting", &reason)));
                }
                return Ok(None);
            }
            Command::Official(cmd) => return self.official_command(catalog, cmd),
            Command::AiSettings(cmd) => self.ai_settings_command(catalog, cmd),
            Command::Import(path) => return self.inspect_import(catalog, path),
            Command::PrepareUpgrade { plugin, source } => {
                self.preview_upgrade(catalog, plugin, source)
            }
            Command::CancelUpgrade { plugin, token } => {
                self.cancel_upgrade(catalog, &plugin, &token)
            }
            Command::RetryUpgrade { plugin, token } => self.retry_upgrade(catalog, &plugin, &token),
            Command::ForceUpgrade(target) => self.force_upgrade(catalog, target),
            Command::Enable(id) => {
                // A manual retry now owns its error. Keep only the outstanding activation.
                if let Some(notice) = self.state.import_issues.get_mut(&id)
                    && matches!(notice.issue, ImportIssue::Failed(_))
                {
                    notice.issue = ImportIssue::Enable;
                }
                self.ensure_import_ready(catalog, &id)?;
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
            Command::Disable(id) => self.begin_disable(catalog, id),
            Command::Uninstall {
                plugin,
                delete_data,
            } => self.begin_uninstall(catalog, plugin, delete_data),
            Command::ForceUninstall(target) => self.force_uninstall(catalog, target),
            Command::Save {
                plugin,
                action,
                contract,
                input,
            } => {
                let package = self.state.action_destination(&plugin, &action, &contract)?;
                catalog
                    .save_config(&plugin, &action, &contract, &input)?
                    .apply_to(package);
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
