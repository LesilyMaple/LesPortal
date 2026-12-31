use super::*;
use crate::catalog::activity::{Binding, PolicyChange, Preferences, TaskRow};
use lesportal_protocol::ActionEntrypoint;

pub(super) const RISK_DENIED: &str = "按此插件的高风险策略拒绝执行";

/// Stable reasons for direct entry points. The library still returns the
/// original diagnostic to its caller, never to the passive desktop surface.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SubmissionFailure {
    BindingChanged,
    Unavailable,
    Denied,
    Running,
    QueueFull,
    NoTarget,
    Other,
}

impl SubmissionFailure {
    pub(crate) fn from_receipt(reason: &str) -> Self {
        let code = reason.split_once(" · ").map_or(reason, |(code, _)| code);
        match code {
            RISK_DENIED | "RISK_DENIED" => Self::Denied,
            "SCRIPT_ALREADY_RUNNING" | "ALREADY_RUNNING" => Self::Running,
            "QUEUE_FULL" => Self::QueueFull,
            "NO_TRIGGER_TARGET" => Self::NoTarget,
            "SCRIPT_VERSION_CHANGED" | "WHEEL_TARGET_CHANGED" => Self::BindingChanged,
            "ACTION_UNAVAILABLE" | "ACTION_ENTRYPOINT_DISABLED" => Self::Unavailable,
            _ => Self::Other,
        }
    }
}

#[derive(Clone)]
pub(crate) enum SelectionTrigger {
    Panel,
    Wheel(WheelTrigger),
    Hotkey(Binding, String),
    Copy { origin: Box<Self>, files: bool },
}

impl SelectionTrigger {
    pub(super) fn selection_needed(&self, state: &LibraryState) -> Result<bool, String> {
        if let Self::Copy { origin, files } = self {
            if !state.activity.desktop.selection_copy {
                return Ok(false);
            }
            let fields = origin.fields(state)?;
            return Ok(if *files {
                fields.files
            } else {
                fields.selection
            });
        }
        Ok(self.fields(state)?.selection)
    }

    fn fields(&self, state: &LibraryState) -> Result<ContextFields, String> {
        let (pkg, action, input, explicit) = match self {
            Self::Copy { .. } => return Ok(ContextFields::default()),
            Self::Panel => return Ok(state.panel_context_fields()),
            Self::Wheel(trigger) => {
                let (pkg, action, input) = trigger.resolve(state)?;
                (pkg, action, input, trigger.binding.target.config.is_some())
            }
            Self::Hotkey(binding, contract) => {
                if !state.activity.bindings.contains(binding) {
                    return Err("快捷键绑定已改变。".into());
                }
                let resolved = state
                    .resolve_binding(binding)
                    .ok_or("快捷键对应的动作或配置不可用。")?;
                if super::panel::invocation_contract(
                    resolved.0,
                    resolved.1,
                    binding.config.is_some(),
                    resolved.2,
                ) != *contract
                {
                    return Err(lesportal_ui::zh!("invoke.replaced").into());
                }
                resolved
            }
        };
        if TargetId::is_script_settings(&pkg.manifest.plugin_id, &action.action_id, explicit)
            && input.as_object().is_some_and(|v| v.is_empty())
        {
            return Ok(ContextFields::default());
        }
        if state.activity.risk_policy(pkg, action) == "deny" {
            return Err(RISK_DENIED.into());
        }
        Ok(state.action_context_fields(pkg, action, input, explicit))
    }
}

pub(crate) struct TaskFileOutput {
    pub path: PathBuf,
    pub possibly_incomplete: bool,
}

pub(crate) enum TaskFileRequest {
    Export {
        filter: Option<String>,
        directory: PathBuf,
    },
    Deliver {
        execution: String,
        directory: Option<PathBuf>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TaskFileError {
    ReadReport,
    Write,
    Expired,
    Unknown,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct HistoryClearTarget {
    pub(crate) id: String,
    installation: Option<(bool, String, String)>,
    failed_page: Option<u32>,
}

pub(crate) enum ActivityCommand {
    Filter(Option<String>),
    FailedFeedbackPage {
        source: Option<String>,
        page: u32,
    },
    TaskDetail(Option<String>),
    PrepareFeedback {
        plugin: String,
        id: String,
        channel: crate::catalog::activity::FeedbackChannel,
        reply: async_channel::Sender<
            Result<(TaskRow, crate::catalog::activity::FeedbackPermit), String>,
        >,
    },
    Desktop(crate::desktop::Change),
    // None refreshes the system state on entering Settings.
    LoginStart(Option<bool>),
    Blacklist(crate::desktop::BlacklistChange),
    FeedbackMode {
        plugin: String,
        hash: String,
        source: String,
        mode: String,
    },
    FeedbackNotify {
        plugin: String,
        notify: bool,
    },
    SetPolicy {
        plugin: String,
        hash: String,
        source: String,
        change: PolicyChange,
    },
    Confirm(String),
    Dismiss(String),
    HotkeyWithContext(Binding, String, PanelContext),
    QuickPreview(crate::desktop::file_preview::Request),
    WriteFile {
        request: TaskFileRequest,
        reply: async_channel::Sender<Result<TaskFileOutput, TaskFileError>>,
    },
    Clear(HistoryClearTarget),
    RequestExit,
    ForceExit(ExitTarget),
    RetryExitHistory,
    ExitWithoutHistory(ExitHistoryErrors),
    KeepRunning,
    BeginExit {
        cancel_tasks: bool,
    },
}
#[derive(Clone)]
pub(crate) struct RiskPrompt {
    pub(crate) windows: crate::desktop::WindowTargets,
    pub token: String,
    pub plugin: String,
    pub action: String,
    hash: String,
    source: String,
    ai_request: bool,
    ai_connection: Option<(String, i64)>,
    pub action_notice: Option<String>,
    input: Value,
    config: Option<String>,
    entrypoint: Option<ActionEntrypoint>,
    shortcut: Option<Binding>,
}
#[derive(Clone)]
pub(crate) struct FeedbackPlan {
    pub attention: bool,
    pub permit: crate::catalog::activity::FeedbackPermit,
    pub package_scope: Option<(String, String)>,
    pub mode: &'static str,
    pub notify: bool,
}

#[derive(Clone)]
pub(crate) struct FeedbackItem {
    pub sequence: u64,
    pub plugin: String,
    pub plan: FeedbackPlan,
    pub execution: Execution,
}

#[derive(Clone, Default)]
pub(crate) struct ActivityState {
    pub filter: Option<String>,
    pub detail_id: Option<String>,
    pub failed_feedback_page: Option<u32>,
    pub more_failed_feedback: bool,
    /// (Total tasks, tasks outside the status filter) in the report window,
    /// available separately when the list is a page of feedback failures.
    pub feedback_report_counts: Option<(usize, usize)>,
    pub history_read_error: Option<String>,
    pub tasks_loaded: bool,
    pub events_loaded: bool,
    pub desktop: crate::desktop::Preferences,
    pub login_start: Option<crate::installation::login::Status>,
    pub tasks: Arc<Vec<TaskRow>>,
    pub feedback: Arc<Vec<FeedbackItem>>,
    pub events: Arc<Vec<crate::catalog::activity::Diagnostic>>,
    pub prefs: Arc<BTreeMap<String, Preferences>>,
    pub bindings: Arc<Vec<Binding>>,
    pub prompt: Option<RiskPrompt>,
    pub script_settings_request: u64,
    pub script_settings_origin: Option<crate::desktop::foreground::Previous>,
    pub closing: bool,
    pub choosing_exit: bool,
    pub exit_feedback_barrier: Option<u64>,
    pub exit_ready: bool,
    pub exit_delayed: bool,
    pub exit_targets: Vec<ExitTarget>,
    pub exit_history_errors: ExitHistoryErrors,
    pub exit_history_decision: bool,
}
impl ActivityState {
    pub(super) fn load_preferences(
        &mut self,
        catalog: &Catalog,
        packages: &[InstalledPackage],
    ) -> Result<(), String> {
        let desktop = crate::desktop::load_preferences(
            &catalog.connection().map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
        let prefs = catalog
            .activity_preferences(packages)
            .map_err(|error| error.to_string())?;
        let bindings = catalog.bindings().map_err(|error| error.to_string())?;
        self.desktop = desktop;
        self.prefs = Arc::new(prefs);
        self.set_bindings(bindings);
        Ok(())
    }

    pub(crate) fn risk_policy(
        &self,
        package: &InstalledPackage,
        action: &lesportal_protocol::ActionDefinition,
    ) -> &'static str {
        if matches!(action.risk.as_str(), "privileged" | "destructive") {
            self.prefs
                .get(&package.manifest.plugin_id)
                .map(|p| p.risk)
                .unwrap_or_default()
                .as_str()
        } else {
            "allow"
        }
    }

    pub(super) fn set_bindings(&mut self, bindings: Vec<Binding>) {
        // A fresh Preferences snapshot may arrive even when bindings did not change.
        self.desktop.resolve_navigation(&bindings);
        if *self.bindings != bindings {
            self.bindings = Arc::new(bindings);
        }
    }

    pub(crate) fn feedback_mode(
        &self,
        plugin: &str,
        action: Option<&lesportal_protocol::ActionDefinition>,
    ) -> &'static str {
        let mode = match self.prefs.get(plugin).map(|p| p.feedback.as_str()) {
            Some("auto") | None => action.and_then(|a| a.feedback.as_deref()),
            chosen => chosen,
        };
        match mode {
            Some("copy") => "copy",
            Some("window") => "window",
            _ => "task",
        }
    }

    pub(crate) fn notifications_enabled(&self, plugin: &str) -> bool {
        self.prefs.get(plugin).is_some_and(|p| p.notify)
    }

    pub(crate) fn notify_if_enabled(&self, plugin: &str, send: impl FnOnce()) {
        if let Some(pref) = self.prefs.get(plugin).filter(|p| p.notify) {
            let _ = pref.permit.present(|access| {
                if access.notification {
                    send();
                }
            });
        }
    }
}

impl RiskPrompt {
    pub(crate) fn is_ai_request(&self) -> bool {
        self.ai_request
    }

    pub(super) fn ai(token: String, plugin: String, description: String, source: String) -> Self {
        Self {
            token,
            plugin,
            action: description,
            source,
            ai_request: true,
            ai_connection: None,
            action_notice: None,
            windows: Default::default(),
            hash: String::new(),
            input: Value::Null,
            config: None,
            entrypoint: None,
            shortcut: None,
        }
    }
    pub(crate) fn is_panel(&self) -> bool {
        self.entrypoint == Some(ActionEntrypoint::Palette)
    }

    pub(crate) fn action_label<'a>(&'a self, state: &'a LibraryState) -> &'a str {
        let name = self.config.as_ref().and_then(|id| {
            state
                .packages
                .iter()
                .find(|p| p.manifest.plugin_id == self.plugin)?
                .named_configs
                .iter()
                .find(|config| &config.id == id && config.action == self.action)
        });
        name.map_or(&self.action, |config| config.name.as_str())
    }

    pub(crate) fn scope(&self) -> &str {
        self.action_notice.as_deref().unwrap_or(&self.source)
    }
}
impl LibraryState {
    pub(crate) fn history_clear_target(&self) -> Option<HistoryClearTarget> {
        let activity = &self.activity;
        if !self.writable
            || activity.closing
            || activity.prompt.is_some()
            || activity.history_read_error.is_some()
        {
            return None;
        }
        let id = activity.filter.as_deref()?;
        let installation = if id == crate::catalog::ai::AI_SERVICE {
            None
        } else {
            let (retained, package) = self
                .packages
                .iter()
                .map(|p| (false, p))
                .chain(self.retained.iter().map(|p| (true, p)))
                .find(|(_, p)| p.manifest.plugin_id == id)?;
            Some((
                retained,
                package.source.clone(),
                package.content_hash.clone(),
            ))
        };
        Some(HistoryClearTarget {
            id: id.to_owned(),
            installation,
            failed_page: activity.failed_feedback_page,
        })
    }

    pub(crate) fn binding_input(&self, b: &Binding) -> Option<&Value> {
        self.resolve_binding(b).map(|(_, _, input, _)| input)
    }

    pub(crate) fn binding_context(&self, b: &Binding) -> Option<(String, ContextFields)> {
        let (pkg, action, input, explicit) = self.resolve_binding(b)?;
        let mut fields = self.action_context_fields(pkg, action, input, explicit);
        fields.handoff = TargetId::is_script_settings(&b.plugin, &b.action, b.config.is_some())
            || (fields.handoff && self.activity.risk_policy(pkg, action) == "allow");
        Some((
            super::panel::invocation_contract(pkg, action, b.config.is_some(), input),
            fields,
        ))
    }

    fn resolve_binding(
        &self,
        b: &Binding,
    ) -> Option<(
        &InstalledPackage,
        &lesportal_protocol::ActionDefinition,
        &Value,
        bool,
    )> {
        let p = self.packages.iter().find(|p| {
            p.manifest.plugin_id == b.plugin && p.enabled && p.pending_uninstall.is_none()
        })?;
        if self.upgrade_blocks(&b.plugin)
            || self.pending_disables.contains(&b.plugin)
            || self.pending_uninstalls.contains_key(&b.plugin)
            || self.closing_or_unavailable(b)
        {
            return None;
        }
        let a = p.manifest.actions.iter().find(|a| {
            a.action_id == b.action
                && a.contract_version.split('.').next() == b.contract.split('.').next()
        })?;
        let target = TargetId {
            plugin: b.plugin.clone(),
            action: b.action.clone(),
            config: b.config.clone(),
        };
        if !self.action_entrypoint_enabled(&target, a, ActionEntrypoint::Shortcut) {
            return None;
        }
        if let Some(config) = &b.config {
            let input = p
                .named_configs
                .iter()
                .find(|c| c.id == *config && c.action == b.action)?
                .parameters
                .as_ref()
                .ok()?;
            return Some((p, a, input, true));
        }
        if !b.use_saved {
            return Some((p, a, &a.defaults, false));
        }
        if p.unavailable_configs.contains_key(&b.action) {
            return None;
        }
        let saved = p.configs.get(&b.action);
        if saved.is_some()
            && !self.action_entrypoint_enabled(
                &TargetId {
                    config: Some("saved".into()),
                    ..target
                },
                a,
                ActionEntrypoint::Shortcut,
            )
        {
            return None;
        }
        Some((p, a, saved.unwrap_or(&a.defaults), saved.is_some()))
    }
    fn closing_or_unavailable(&self, b: &Binding) -> bool {
        self.activity.closing
            || !self.runtime_discoverable(&b.plugin)
            || self.action_dependency_issue(&b.plugin, &b.action).is_some()
    }
}
impl Library {
    pub(super) fn read_activity(&mut self, c: &Catalog) -> Result<(), String> {
        self.state
            .activity
            .load_preferences(c, &self.state.packages)
    }

    pub(crate) fn request_action(
        &mut self,
        c: &Catalog,
        plugin: String,
        action: String,
        contract: &str,
        input: Value,
    ) -> Result<PanelReceipt, String> {
        let target = TargetId::action(&plugin, &action);
        let (package, definition, _) = self.state.resolve_target(&target)?;
        if super::panel::selection_contract(package, definition) != contract {
            return Err(lesportal_ui::zh!("invoke.replaced").into());
        }
        self.request_target(c, target, input, None, Default::default())
    }

    pub(super) fn request_target(
        &mut self,
        c: &Catalog,
        target: TargetId,
        input: Value,
        entrypoint: Option<ActionEntrypoint>,
        mut windows: crate::desktop::WindowTargets,
    ) -> Result<PanelReceipt, String> {
        if TargetId::is_script_settings(&target.plugin, &target.action, target.config.is_some()) {
            self.state.resolve_target(&target)?;
            if !input.as_object().is_some_and(|v| v.is_empty()) {
                return Err("脚本管理入口不接受运行参数，请选择已保存的脚本。".into());
            }
            if entrypoint != Some(ActionEntrypoint::Palette) {
                self.state.activity.script_settings_origin = self
                    .entry_foreground
                    .as_ref()
                    .map(|source| source.origin_window());
                self.state.activity.script_settings_request =
                    self.state.activity.script_settings_request.wrapping_add(1);
            }
            return Ok(PanelReceipt::ScriptSettings);
        }
        if target.is_script() {
            self.validate_script_run(&target, &input)
                .inspect_err(|error| {
                    let step = if error.starts_with("SCRIPT_ALREADY_RUNNING") {
                        "SCRIPT_ALREADY_RUNNING"
                    } else {
                        "SCRIPT_TARGET_CHANGED"
                    };
                    self.diagnostics.host(&target.plugin, step);
                })?;
        }
        let TargetId {
            plugin,
            action,
            config,
        } = target;
        if self.state.activity.closing
            || self.state.upgrade_blocks(&plugin)
            || self.state.pending_disables.contains(&plugin)
            || self.state.pending_uninstalls.contains_key(&plugin)
        {
            return Err("当前不接受新的动作调用".into());
        }
        if let Some(reason) = self.state.action_dependency_issue(&plugin, &action) {
            return Err(reason);
        }
        let pkg = self
            .state
            .packages
            .iter()
            .find(|p| p.manifest.plugin_id == plugin && p.enabled)
            .ok_or("插件尚未启用")?;
        let a = pkg
            .manifest
            .actions
            .iter()
            .find(|a| a.action_id == action)
            .ok_or("动作不可用")?;
        a.input.validate(&input).map_err(|e| e.to_string())?;
        windows.paste = windows
            .paste
            .filter(|_| pkg.manifest.permits_clipboard_paste(a));
        let saved_chord = crate::catalog::script_chord(&pkg.manifest, &action, &input)?;
        windows.foreground = windows.foreground.filter(|_| {
            saved_chord.is_some()
                || pkg.manifest.foreground_chord(&a.action_id).is_some()
                || pkg.manifest.foreground_topmost(&a.action_id)
        });
        if saved_chord.is_some()
            && windows.foreground.is_none()
            && self.state.activity.risk_policy(pkg, a) != "deny"
        {
            self.diagnostics.host(&plugin, "CHORD_NO_TRIGGER_TARGET");
            return Err(
                "NO_TRIGGER_TARGET · 请切到目标应用，再从命令面板、轮盘或触发快捷键运行。".into(),
            );
        }
        match self.state.activity.risk_policy(pkg, a) {
            "deny" => {
                self.diagnostics.host(&plugin, "RISK_DENIED");
                return Err(RISK_DENIED.into());
            }
            "allow" => {}
            _ => {
                if self.state.activity.prompt.is_some() {
                    return Err("请先处理已有的动作确认".into());
                }
                let token = uuid::Uuid::new_v4().to_string();
                let ai = self.state.ai.default_connection().filter(|c| {
                    self.state.ai.enabled
                        && c.key_ready
                        && !c.model.is_empty()
                        && self.state.action_uses_ai(&plugin, &action)
                });
                let ai_notice = ai.map(|c| {
                    format!(
                        "本次动作可向 {} 发送一次 AI 请求（{}，{}），由服务商计费。",
                        c.endpoint, c.name, c.model
                    )
                });
                let chord_notice =
                    saved_chord.map(|chord| format!("向触发时的前台窗口发送 {chord}。"));
                let action_notice = match (chord_notice, ai_notice) {
                    (Some(chord), Some(ai)) => Some(format!("{chord}{ai}")),
                    (chord, ai) => chord.or(ai),
                };
                self.state.activity.prompt = Some(RiskPrompt {
                    windows,
                    token: token.clone(),
                    entrypoint,
                    shortcut: None,
                    config,
                    plugin,
                    action,
                    input,
                    hash: pkg.content_hash.clone(),
                    source: pkg.source.clone(),
                    ai_request: false,
                    ai_connection: ai.map(|c| (c.id.clone(), c.revision)),
                    action_notice,
                });
                return Ok(PanelReceipt::Confirmation(token));
            }
        }
        let id = self.invoke_runtime(c, &plugin, &action, input, config.as_deref(), windows)?;
        // The palette closes on submission, just like the wheel.
        if entrypoint.is_some() {
            self.completion.mark_direct(&id);
        }
        Ok(PanelReceipt::Submitted(id))
    }

    fn check_prompt(&self, token: &str) -> Result<(), String> {
        if self
            .state
            .activity
            .prompt
            .as_ref()
            .is_some_and(|p| p.token == token)
        {
            Ok(())
        } else {
            Err("原确认已失效。".into())
        }
    }

    pub(super) fn confirm_request(
        &mut self,
        c: &Catalog,
        token: &str,
    ) -> Result<PanelReceipt, String> {
        let result = self.confirm_request_inner(c, token);
        self.finish_script_confirmation(token, &result);
        result
    }

    fn confirm_request_inner(&mut self, c: &Catalog, token: &str) -> Result<PanelReceipt, String> {
        self.check_prompt(token)?;
        let p = self.state.activity.prompt.take().ok_or("原确认已失效。")?;
        self.check_script_confirmation(token)?;
        if let Some(result) = self.confirm_ai(c, token) {
            return result.map(PanelReceipt::Submitted);
        }
        let target = TargetId {
            plugin: p.plugin,
            action: p.action,
            config: p.config,
        };
        let (pkg, a, _) = self.state.resolve_target(&target)?;
        if let Some(entry) = p.entrypoint {
            self.state
                .require_entrypoint(&target, entry)
                .inspect_err(|_| {
                    self.diagnostics
                        .host(&target.plugin, "ACTION_ENTRYPOINT_DISABLED");
                })?;
        }
        if let Some(binding) = &p.shortcut
            && (!self.state.activity.bindings.contains(binding)
                || self.state.resolve_binding(binding).is_none())
        {
            self.diagnostics
                .host(&target.plugin, "SHORTCUT_TARGET_CHANGED");
            return Err(lesportal_ui::zh!("shortcut.targetChanged").into());
        }
        if pkg.content_hash != p.hash
            || pkg.source != p.source
            || self.state.activity.risk_policy(pkg, a) == "deny"
        {
            return Err("插件授权、来源或风险策略已改变。".into());
        }
        a.input.validate(&p.input).map_err(|e| e.to_string())?;
        let execution = self.invoke_runtime(
            c,
            &target.plugin,
            &target.action,
            p.input,
            target.config.as_deref(),
            p.windows,
        )?;
        if let Some(profile) = p.ai_connection {
            self.remember_ai_consent(execution.clone(), profile);
        }
        if p.entrypoint.is_some() {
            self.completion.mark_direct(&execution);
        }
        Ok(PanelReceipt::Submitted(execution))
    }

    fn trigger_binding(
        &mut self,
        c: &Catalog,
        key: &Binding,
        contract: &str,
        context: PanelContext,
    ) -> Result<PanelReceipt, (SubmissionFailure, String)> {
        if !self.state.activity.bindings.contains(key) {
            return Err((
                SubmissionFailure::BindingChanged,
                "快捷键绑定已改变。".into(),
            ));
        }
        let (pkg, action, input, explicit) = self.state.resolve_binding(key).ok_or_else(|| {
            self.diagnostics
                .host(&key.plugin, "SHORTCUT_TARGET_UNAVAILABLE");
            (
                SubmissionFailure::Unavailable,
                "快捷键对应的动作或配置不可用。".into(),
            )
        })?;
        // Let prepare_target perform the actual rejection and diagnostics.
        // Preserve the classification independently of the localized reply.
        let replaced =
            super::panel::invocation_contract(pkg, action, key.config.is_some(), input) != contract;
        let input = explicit.then(|| input.clone());
        // 从 v5 迁移的绑定继续跟随旧保存槽。新绑定到原动作时使用定义的默认参数。
        let legacy = key.use_saved && key.config.is_none() && explicit;
        let target = TargetId {
            plugin: key.plugin.clone(),
            action: key.action.clone(),
            config: if legacy {
                Some("saved".into())
            } else {
                key.config.clone()
            },
        };
        let receipt = self
            .prepare_target(
                c,
                target,
                Some(contract),
                input,
                context,
                ActionEntrypoint::Shortcut,
            )
            .map_err(|reason| {
                let kind = if replaced {
                    SubmissionFailure::BindingChanged
                } else {
                    SubmissionFailure::from_receipt(&reason)
                };
                (kind, reason)
            })?;
        if let PanelReceipt::Confirmation(token) = &receipt
            && let Some(prompt) = self
                .state
                .activity
                .prompt
                .as_mut()
                .filter(|p| &p.token == token)
        {
            // A migrated binding may target the original action while using the saved config.
            prompt.shortcut = Some(key.clone());
        }
        Ok(receipt)
    }

    fn write_task_file(
        &self,
        catalog: &Catalog,
        request: TaskFileRequest,
    ) -> Result<PathBuf, (TaskFileError, String)> {
        match request {
            TaskFileRequest::Export { filter, directory } => {
                let performance = filter.is_none().then(|| {
                    let processes = self
                        .state
                        .sessions
                        .values()
                        .filter(|s| !matches!(s.phase, SessionPhase::Exited { .. }))
                        .filter_map(|s| s.process);
                    crate::performance::snapshot(processes)
                });
                catalog
                    .export_report(filter.as_deref(), &directory, performance)
                    .map_err(|e| {
                        let kind = if e.is::<rusqlite::Error>() {
                            TaskFileError::ReadReport
                        } else {
                            TaskFileError::Write
                        };
                        (kind, e.to_string())
                    })
            }
            TaskFileRequest::Deliver {
                execution,
                directory,
            } => {
                let expired = || (TaskFileError::Expired, "本次运行的结果内容已释放".into());
                if self.history.is_cleared(&execution) {
                    return Err(expired());
                }
                let new = if let Some(dir) = directory.as_deref() {
                    let value = self
                        .state
                        .sessions
                        .values()
                        .flat_map(|s| &s.executions)
                        .chain(self.state.previous.values().flatten())
                        .find(|e| e.id == execution && e.result_current())
                        .and_then(|e| match &e.state {
                            ExecutionState::Succeeded(v) => Some(v.as_ref()),
                            _ => None,
                        })
                        .ok_or_else(expired)?;
                    Some((dir, value))
                } else {
                    // Only the original outbox entry may be retried.
                    None
                };
                catalog.deliver(&execution, new).map_err(|e| {
                    let kind = if e.is::<crate::catalog::activity::DeliveryExpired>() {
                        TaskFileError::Expired
                    } else if e.is::<rusqlite::Error>() {
                        TaskFileError::Unknown
                    } else {
                        TaskFileError::Write
                    };
                    (kind, e.to_string())
                })
            }
        }
    }

    pub(super) fn activity_command(
        &mut self,
        c: &Catalog,
        cmd: ActivityCommand,
    ) -> Result<Option<String>, String> {
        match cmd {
            ActivityCommand::Filter(plugin) => {
                self.state.activity.detail_id = None;
                self.history.invalidate_tasks();
                self.state.activity.filter = plugin;
                self.state.activity.failed_feedback_page = None;
                return Ok(Some("已更新。".into()));
            }
            ActivityCommand::FailedFeedbackPage { source, page } => {
                self.state.activity.detail_id = None;
                self.history.invalidate_tasks();
                self.state.activity.filter = source;
                self.state.activity.failed_feedback_page = Some(page);
                return Ok(Some("已更新。".into()));
            }
            ActivityCommand::TaskDetail(id) => {
                self.state.activity.detail_id = id;
                self.history.invalidate_tasks();
                return Ok(Some("已更新。".into()));
            }
            ActivityCommand::PrepareFeedback {
                plugin,
                id,
                channel,
                reply,
            } => {
                use crate::catalog::activity::FeedbackStatus;
                let result = match self.feedback_receipts.status(&id, channel) {
                    Some(FeedbackStatus::NoFailure) => {
                        Err("此渠道已完成投递，回执正在保存。".into())
                    }
                    Some(FeedbackStatus::UnsupportedText) => {
                        Err(lesportal_ui::zh!("feedback.copyUnsupported").into())
                    }
                    _ => c.feedback_task(&plugin, &id, channel).map_err(|error| {
                        let code = error
                            .downcast_ref::<std::io::Error>()
                            .and_then(std::io::Error::raw_os_error);
                        crate::platform_log::record("prepare_feedback", Some(&id), code);
                        if error.is::<rusqlite::Error>() || error.is::<std::io::Error>() {
                            lesportal_ui::zh!("hint.feedbackRetry").to_owned()
                        } else {
                            super::public_error("prepare_feedback", &error.to_string())
                        }
                    }),
                };
                let _ = reply.try_send(result);
                return Ok(Some("已读取当前投递状态。".into()));
            }
            ActivityCommand::Blacklist(change) => {
                // The UI can submit several edits before receiving the next snapshot.
                let current = &self.state.activity.desktop.app_blacklist;
                let mut rules = current.clone();
                change.apply(&mut rules);
                if &rules == current {
                    return Ok(None);
                }
                return self.activity_command(
                    c,
                    ActivityCommand::Desktop(crate::desktop::Change::AppBlacklist(rules)),
                );
            }
            ActivityCommand::LoginStart(request) => {
                use crate::installation::login::{self, Status};
                if self.state.activity.login_start.is_none() {
                    return Ok(None);
                }
                let mut status = login::update(request);
                if request.is_some() && status == Status::Failed {
                    // Reconcile partial writes before acknowledging the page edit.
                    status = login::update(None);
                }
                self.state.activity.login_start = Some(status);
                if let Some(enabled) = request
                    && !matches!(
                        (status, enabled),
                        (Status::Enabled, true) | (Status::Disabled, false)
                    )
                {
                    return Err(match status {
                        Status::Blocked => lesportal_ui::zh!("desktop.loginStartBlocked"),
                        Status::Conflict => lesportal_ui::zh!("desktop.loginStartConflict"),
                        _ => lesportal_ui::zh!("desktop.loginStartFailure"),
                    }
                    .into());
                }
                return Ok(None);
            }
            ActivityCommand::Desktop(change) => {
                let mut db = c.connection().map_err(|e| e.to_string())?;
                crate::desktop::save_change(
                    &mut db,
                    change.clone(),
                    &self.state.activity.bindings,
                )?;
                // Publish only after commit, independent of unrelated plugin preference reads.
                match change {
                    crate::desktop::Change::AppBlacklist(rules) => {
                        self.state.activity.desktop.app_blacklist = rules;
                        return Ok(None);
                    }
                    crate::desktop::Change::ElevatedWheel(enabled) => {
                        self.state.activity.desktop.elevated_wheel = enabled;
                        return Ok(None);
                    }
                    crate::desktop::Change::WheelSkipInjected(skip) => {
                        self.state.activity.desktop.wheel_skip_injected = skip;
                        return Ok(None);
                    }
                    crate::desktop::Change::SelectionCopy(enabled) => {
                        self.state.activity.desktop.selection_copy = enabled;
                        return Ok(None);
                    }
                    _ => {}
                }
            }
            ActivityCommand::FeedbackMode {
                plugin,
                hash,
                source,
                mode,
            } => {
                c.set_feedback_mode(&plugin, &hash, &source, &mode)
                    .map_err(|e| e.to_string())?;
            }
            ActivityCommand::FeedbackNotify { plugin, notify } => {
                c.set_feedback_notify(&plugin, notify)
                    .map_err(|e| e.to_string())?;
            }
            ActivityCommand::SetPolicy {
                plugin,
                hash,
                source,
                change,
            } => {
                c.set_activity_policy_with(&plugin, &hash, &source, &change, |tx| {
                    if let (PolicyChange::Risk(risk), Some(session)) =
                        (&change, self.live.get(&plugin))
                    {
                        let revoke = plugin == super::file_unlocker::PLUGIN
                            && self.state.official.installed.contains(&plugin)
                            && super::file_unlocker::policy(&self.state) != *risk;
                        session.commit_risk_change(risk.as_str(), || {
                            tx.commit()?;
                            if revoke {
                                session.revoke_action(super::file_unlocker::ACTION);
                            }
                            Ok(())
                        })
                    } else {
                        tx.commit()
                    }
                })
                .map_err(|e| e.to_string())?;
                if matches!(change, PolicyChange::Risk(_))
                    && self
                        .state
                        .activity
                        .prompt
                        .as_ref()
                        .is_some_and(|prompt| prompt.plugin == plugin)
                {
                    self.state.activity.prompt = None;
                }
                // The transaction is authoritative even when an unrelated settings read fails.
                Arc::make_mut(&mut self.state.activity.prefs)
                    .entry(plugin)
                    .or_default()
                    .apply_committed(change);
                return Ok(Some("已更新。".into()));
            }
            ActivityCommand::Dismiss(token) => {
                self.check_prompt(&token)?;
                self.state.activity.prompt.take();
                return Ok(Some("已取消此次调用".into()));
            }
            ActivityCommand::Confirm(token) => {
                return self.confirm_request(c, &token).map(|r| r.notice());
            }
            ActivityCommand::QuickPreview(request) => {
                return self.quick_preview(c, request).map(|()| None);
            }
            ActivityCommand::HotkeyWithContext(key, contract, context) => {
                return self
                    .trigger_binding(c, &key, &contract, context)
                    .map_err(|(kind, reason)| {
                        if !self.entry_foreground.as_ref().is_some_and(|s| s.enrolled()) {
                            crate::library_ui::submission_failure(&key, kind);
                        }
                        reason
                    })
                    .map(|r| r.notice());
            }
            ActivityCommand::WriteFile { request, reply } => {
                // Only the requesting page holds the file path. The common page receipt
                // carries completion, never a path rendered as a string.
                // Keep the report's write-time status even if retries succeed before publication.
                let possibly_incomplete = matches!(request, TaskFileRequest::Export { .. })
                    && (self.report_records_pending()
                        || self.state.storage_warning.diagnostics_lost);
                let result = self.write_task_file(c, request);
                let status = result
                    .as_ref()
                    .map(|_| None)
                    .map_err(|(_, reason)| reason.clone());
                let _ = reply.try_send(
                    result
                        .map(|path| TaskFileOutput {
                            path,
                            possibly_incomplete,
                        })
                        .map_err(|(kind, _)| kind),
                );
                return status;
            }
            ActivityCommand::Clear(target) => {
                // An installation or filter change may have preceded this command in the queue.
                if self.state.history_clear_target().as_ref() != Some(&target) {
                    return Err(lesportal_ui::zh!("host.task.clearChanged").into());
                }
                let id = target.id;
                let cached = self
                    .state
                    .sessions
                    .get(&id)
                    .into_iter()
                    .flat_map(|s| &s.executions)
                    .chain(self.state.previous.get(&id).into_iter().flatten())
                    .map(|e| e.id.clone())
                    .chain(self.completion.pinned().iter().cloned())
                    .chain(
                        self.state
                            .activity
                            .feedback
                            .iter()
                            .filter(|f| f.plugin == id)
                            .map(|f| f.execution.id.clone()),
                    )
                    .collect();
                let deleted = c.clear_history(&id, cached).map_err(|e| e.to_string())?;
                if id == crate::catalog::ai::AI_SERVICE {
                    self.state.ai.recent_failure = None;
                }
                self.diagnostics.discard(&id);
                if let Some(session) = self.live.get(&id) {
                    session.take_diagnostics(usize::MAX);
                }
                self.completion
                    .discard_deleted(&mut self.state.activity, &deleted);
                self.history.mark_cleared(deleted);
                self.state.usage = Arc::new(c.usage().map_err(|e| e.to_string())?);
            }
            ActivityCommand::RetryExitHistory => {
                return self.resolve_exit_history(c, None).map(Some);
            }
            ActivityCommand::ExitWithoutHistory(errors) => {
                return self.resolve_exit_history(c, Some(errors)).map(Some);
            }
            ActivityCommand::ForceExit(target) => return self.force_exit_process(target).map(Some),
            ActivityCommand::RequestExit => {
                self.exit.request(&mut self.state.activity);
                return Ok(Some("已收到退出请求。".into()));
            }
            ActivityCommand::KeepRunning => {
                self.exit.keep_running(&mut self.state.activity);
                return Ok(Some("已取消退出。".into()));
            }
            ActivityCommand::BeginExit { cancel_tasks } => {
                self.begin_exit(cancel_tasks);
                return Ok(Some("正在等待已接受的任务完成，然后退出。".into()));
            }
        }
        self.read_activity(c)?;
        Ok(Some("已更新。".into()))
    }
}
