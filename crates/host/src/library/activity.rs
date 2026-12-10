use super::*;
use crate::catalog::activity::{Binding, PolicyChange, Preferences, TaskRow};
use lesportal_protocol::ActionEntrypoint;
use std::time::Instant;

#[derive(Default)]
pub(super) enum HistoryRead<K> {
    #[default]
    Empty,
    Loaded {
        filter: K,
        revision: u64,
    },
    Failed {
        filter: K,
        retry_at: Instant,
        error: String,
    },
}

impl<K: PartialEq> HistoryRead<K> {
    fn should_read(&self, filter: &K, revision: u64, expired: bool) -> bool {
        match self {
            Self::Empty => true,
            Self::Loaded {
                filter: old,
                revision: seen,
            } => old != filter || *seen != revision || expired,
            Self::Failed {
                filter: old,
                retry_at,
                ..
            } => old != filter || Instant::now() >= *retry_at,
        }
    }

    fn failed(filter: K, error: String) -> Self {
        Self::Failed {
            filter,
            retry_at: Instant::now() + Duration::from_secs(15),
            error,
        }
    }

    fn error(&self) -> Option<&str> {
        match self {
            Self::Failed { error, .. } => Some(error),
            _ => None,
        }
    }

    fn retry_in(&self) -> Option<Duration> {
        match self {
            Self::Failed { retry_at, .. } => {
                Some(retry_at.saturating_duration_since(Instant::now()))
            }
            _ => None,
        }
    }
}

pub(super) const RISK_DENIED: &str = "按此插件的高风险策略拒绝执行";
#[derive(Clone)]
pub(crate) enum SelectionTrigger {
    Panel,
    Wheel(WheelTrigger),
    Hotkey(Binding, String),
}

impl SelectionTrigger {
    pub(super) fn selection_needed(&self, state: &LibraryState) -> Result<bool, String> {
        let (pkg, action, input, explicit) = match self {
            Self::Panel => return Ok(state.panel_context_fields().selection),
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
            return Ok(false);
        }
        if state.activity.risk_policy(pkg, action) == "deny" {
            return Err(RISK_DENIED.into());
        }
        Ok(ContextFields::for_action(pkg, action, input, explicit).selection)
    }
}

pub(crate) enum ActivityCommand {
    Filter(Option<String>),
    FailedFeedbackPage(Option<u32>),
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
    Export(Option<String>, PathBuf),
    Clear(String),
    Deliver {
        execution: String,
        directory: Option<PathBuf>,
    },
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
    ai_connection: Option<(String, i64)>,
    pub action_notice: Option<String>,
    input: Value,
    config: Option<String>,
    entrypoint: Option<ActionEntrypoint>,
    shortcut: Option<Binding>,
}
#[derive(Clone)]
pub(crate) struct FeedbackPlan {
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
    pub history_read_error: Option<String>,
    pub desktop: crate::desktop::Preferences,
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
    pub(super) fn ai(token: String, plugin: String, description: String, source: String) -> Self {
        Self {
            token,
            plugin,
            action: description,
            source,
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
    pub(crate) fn binding_input(&self, b: &Binding) -> Option<&Value> {
        self.resolve_binding(b).map(|(_, _, input, _)| input)
    }

    pub(crate) fn binding_context(&self, b: &Binding) -> Option<(String, ContextFields)> {
        let (pkg, action, input, explicit) = self.resolve_binding(b)?;
        let mut fields = ContextFields::for_action(pkg, action, input, explicit);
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
        if b.plugin == lesportal_protocol::AI_PROVIDER {
            return None;
        }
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
    pub(super) fn freeze_feedback(
        awaiting: &BTreeSet<String>,
        frozen: &mut BTreeMap<String, Option<FeedbackPlan>>,
        activity: &ActivityState,
        packages: &[InstalledPackage],
        plugin: &str,
        executions: &[Execution],
    ) {
        for execution in executions {
            if execution.state.active()
                || execution.state == ExecutionState::OutcomeUnknown
                || !awaiting.contains(&execution.id)
                || frozen.contains_key(&execution.id)
            {
                continue;
            }
            if execution.state == ExecutionState::InteractionDismissed
                || plugin == lesportal_protocol::AI_PROVIDER
            {
                // Closing the interactive surface is feedback enough. Keep the history handoff.
                frozen.insert(execution.id.clone(), None);
                continue;
            }
            let package = packages.iter().find(|p| p.manifest.plugin_id == plugin);
            let action = package.and_then(|p| {
                p.manifest
                    .actions
                    .iter()
                    .find(|a| a.action_id == execution.action_id)
            });
            let mode = activity.feedback_mode(plugin, action);
            let pref = activity.prefs.get(plugin);
            let notify = activity.notifications_enabled(plugin);
            let plan = (mode != "task" || notify).then(|| FeedbackPlan {
                permit: pref.map(|p| p.permit.clone()).unwrap_or_default(),
                package_scope: package.map(|p| (p.content_hash.clone(), p.source.clone())),
                mode,
                notify,
            });
            // Remember a task-only decision too: later settings cannot grant a new channel.
            frozen.insert(execution.id.clone(), plan);
        }
    }

    pub(super) fn publish_feedback(
        awaiting: &mut BTreeSet<String>,
        frozen: &mut BTreeMap<String, Option<FeedbackPlan>>,
        next: &mut u64,
        activity: &mut ActivityState,
        plugin: &str,
        executions: &[Execution],
    ) {
        for execution in executions {
            let Some(plan) = frozen.remove(&execution.id) else {
                continue;
            };
            awaiting.remove(&execution.id);
            if let Some(plan) = plan {
                *next += 1;
                Arc::make_mut(&mut activity.feedback).push(FeedbackItem {
                    sequence: *next,
                    plugin: plugin.to_owned(),
                    plan,
                    execution: execution.clone(),
                });
            }
        }
    }

    pub(super) fn read_activity(&mut self, c: &Catalog) -> Result<(), String> {
        self.state
            .activity
            .load_preferences(c, &self.state.packages)
    }
    pub(super) fn history_wakeup_in(&self) -> Option<Duration> {
        [
            self.next_detail_expiry
                .map(|at| at.duration_since(SystemTime::now()).unwrap_or_default()),
            self.loaded_tasks.retry_in(),
            self.loaded_events.retry_in(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    fn next_visible_result_expiry(&self) -> Option<SystemTime> {
        let now = SystemTime::now();
        self.state
            .sessions
            .values()
            .flat_map(|session| &session.executions)
            .chain(self.state.previous.values().flatten())
            .filter_map(|record| record.result.as_ref()?.expires_at())
            .filter(|at| *at > now)
            .min()
    }

    pub(super) fn read_tasks(&mut self, c: &Catalog) -> Option<String> {
        let (tasks_rev, events_rev) = c.activity_revisions();
        let task_filter = (
            self.state.activity.filter.clone(),
            self.state.activity.failed_feedback_page,
        );
        let expired = self
            .next_detail_expiry
            .is_some_and(|at| at <= SystemTime::now());
        if self
            .loaded_tasks
            .should_read(&task_filter, tasks_rev, expired)
        {
            self.loaded_tasks = match self.read_task_rows(c) {
                Ok(revision) => HistoryRead::Loaded {
                    filter: task_filter,
                    revision,
                },
                Err(error) => {
                    self.state.activity.tasks = Arc::default();
                    self.state.activity.more_failed_feedback = false;
                    // The manager can still display a session result while history storage is offline.
                    self.next_detail_expiry = self.next_visible_result_expiry();
                    HistoryRead::failed(task_filter, error)
                }
            };
        } else if expired {
            // A session result expired during read backoff. Publish its removal and
            // arm the next visible result without issuing another database query.
            self.next_detail_expiry = self.next_visible_result_expiry();
        }
        let a = &mut self.state.activity;
        if self.loaded_events.should_read(&a.filter, events_rev, false) {
            let events = c
                .connection_with_timeout(Duration::ZERO)
                .and_then(|db| Catalog::events(&db, a.filter.as_deref()));
            self.loaded_events = match events {
                Ok(rows) => {
                    a.events = Arc::new(rows);
                    HistoryRead::Loaded {
                        filter: a.filter.clone(),
                        revision: events_rev,
                    }
                }
                Err(error) => {
                    a.events = Arc::default();
                    HistoryRead::failed(a.filter.clone(), error.to_string())
                }
            };
        }
        self.loaded_tasks
            .error()
            .or_else(|| self.loaded_events.error())
            .map(str::to_owned)
    }

    fn read_task_rows(&mut self, c: &Catalog) -> Result<u64, String> {
        let a = &mut self.state.activity;
        // Schedule before reading detail so a deadline crossed during the query wakes the manager.
        let db = c
            .connection_with_timeout(Duration::ZERO)
            .map_err(|e| e.to_string())?;
        let next = c
            .maintain_detail_expiry(&db)
            .map_err(|e| e.to_string())?
            .and_then(|stamp| u64::try_from(stamp).ok())
            .and_then(|stamp| UNIX_EPOCH.checked_add(Duration::from_secs(stamp)));
        let revision = c.activity_revisions().0;
        let (mut tasks, more) = c
            .task_page(&db, a.filter.as_deref(), a.failed_feedback_page)
            .map_err(|e| e.to_string())?;
        if let Some(id) = &a.detail_id {
            if let Some(task) = tasks
                .iter_mut()
                .find(|task| task.id == *id && task.detail_current())
            {
                Catalog::load_task_detail(&db, task).map_err(|e| e.to_string())?;
            } else {
                a.detail_id = None;
            }
        }
        self.next_detail_expiry = next;
        a.tasks = Arc::new(tasks);
        a.more_failed_feedback = more;
        Ok(revision)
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
        windows.chord = windows.chord.filter(|_| {
            saved_chord.is_some() || pkg.manifest.foreground_chord(&a.action_id).is_some()
        });
        if saved_chord.is_some()
            && windows.chord.is_none()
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
                    c.key_ready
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
                    ai_connection: ai.map(|c| (c.id.clone(), c.revision)),
                    action_notice,
                });
                return Ok(PanelReceipt::Confirmation(token));
            }
        }
        self.invoke_runtime(c, &plugin, &action, input, config.as_deref(), windows)
            .map(PanelReceipt::Submitted)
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
        Ok(PanelReceipt::Submitted(execution))
    }

    fn trigger_binding(
        &mut self,
        c: &Catalog,
        key: Binding,
        contract: &str,
        context: PanelContext,
    ) -> Result<PanelReceipt, String> {
        if !self.state.activity.bindings.contains(&key) {
            return Err("快捷键绑定已改变。".into());
        }
        let (_, _, input, explicit) = self.state.resolve_binding(&key).ok_or_else(|| {
            self.diagnostics
                .host(&key.plugin, "SHORTCUT_TARGET_UNAVAILABLE");
            "快捷键对应的动作或配置不可用。"
        })?;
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
        let receipt = self.prepare_target(
            c,
            target,
            Some(contract),
            input,
            context,
            ActionEntrypoint::Shortcut,
        )?;
        if let PanelReceipt::Confirmation(token) = &receipt
            && let Some(prompt) = self
                .state
                .activity
                .prompt
                .as_mut()
                .filter(|p| &p.token == token)
        {
            // A migrated binding may target the original action while using the saved config.
            prompt.shortcut = Some(key);
        }
        Ok(receipt)
    }

    pub(super) fn activity_command(
        &mut self,
        c: &Catalog,
        cmd: ActivityCommand,
    ) -> Result<Option<String>, String> {
        match cmd {
            ActivityCommand::Filter(plugin) => {
                self.state.activity.detail_id = None;
                self.loaded_tasks = HistoryRead::Empty;
                self.state.activity.filter = plugin;
                self.state.activity.failed_feedback_page = None;
                return Ok(Some("已更新。".into()));
            }
            ActivityCommand::FailedFeedbackPage(page) => {
                self.state.activity.detail_id = None;
                self.loaded_tasks = HistoryRead::Empty;
                self.state.activity.failed_feedback_page = page;
                return Ok(Some("已更新。".into()));
            }
            ActivityCommand::TaskDetail(id) => {
                self.state.activity.detail_id = id;
                self.loaded_tasks = HistoryRead::Empty;
                return Ok(Some("已更新。".into()));
            }
            ActivityCommand::PrepareFeedback {
                plugin,
                id,
                channel,
                reply,
            } => {
                use crate::catalog::activity::FeedbackStatus;
                let result = match self.pending_feedback.get(&(id.clone(), channel)) {
                    Some(FeedbackStatus::NoFailure) => {
                        Err("此渠道已完成投递，回执正在保存。".into())
                    }
                    Some(FeedbackStatus::UnsupportedText) => {
                        Err(lesportal_ui::zh!("feedback.copyUnsupported").into())
                    }
                    _ => c
                        .feedback_task(&plugin, &id, channel)
                        .map_err(|e| e.to_string()),
                };
                let _ = reply.try_send(result);
                return Ok(Some("已读取当前投递状态。".into()));
            }
            ActivityCommand::Desktop(change) => {
                let mut db = c.connection().map_err(|e| e.to_string())?;
                crate::desktop::save_change(&mut db, change, &self.state.activity.bindings)
                    .map_err(|e| e.to_string())?;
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
                        session.commit_risk_change(risk.as_str(), || tx.commit())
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
            ActivityCommand::HotkeyWithContext(key, contract, context) => {
                return self
                    .trigger_binding(c, key, &contract, context)
                    .map(|r| r.notice());
            }
            ActivityCommand::Export(id, path) => {
                return c
                    .export_report(id.as_deref(), &path)
                    .map(|p| Some(format!("已导出诊断报告到 {}", p.display())))
                    .map_err(|e| e.to_string());
            }
            ActivityCommand::Clear(id) => {
                let cached = self
                    .state
                    .sessions
                    .get(&id)
                    .into_iter()
                    .flat_map(|s| &s.executions)
                    .chain(self.state.previous.get(&id).into_iter().flatten())
                    .map(|e| e.id.clone())
                    .chain(self.awaiting_feedback.iter().cloned())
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
                self.diagnostics.discard(&id);
                if let Some(session) = self.live.get(&id) {
                    session.take_diagnostics(usize::MAX);
                }
                self.awaiting_feedback
                    .retain(|execution| !deleted.contains(execution));
                self.frozen_feedback.retain(|id, _| !deleted.contains(id));
                Arc::make_mut(&mut self.state.activity.feedback)
                    .retain(|f| !deleted.contains(&f.execution.id));
                self.cleared_history.extend(deleted);
                self.state.usage = Arc::new(c.usage().map_err(|e| e.to_string())?);
            }
            ActivityCommand::Deliver {
                execution,
                directory,
            } => {
                if self.cleared_history.contains(&execution) {
                    return Err("本次运行的结果内容已释放".into());
                }
                let result = self
                    .state
                    .sessions
                    .values()
                    .flat_map(|s| &s.executions)
                    .chain(self.state.previous.values().flatten())
                    .find(|e| e.id == execution);
                let request = if let Some(dir) = directory.as_deref() {
                    let Some(Execution {
                        state: crate::session::ExecutionState::Succeeded(v),
                        ..
                    }) = result
                    else {
                        return Err("本次运行的结果内容已释放".into());
                    };
                    Some((dir, v.as_ref()))
                } else {
                    None
                };
                let result = c.deliver(&execution, request);
                return result
                    .map(|p| Some(format!("结果已投递到 {}", p.display())))
                    .map_err(|e| format!("结果投递失败：{e}"));
            }
            ActivityCommand::RetryExitHistory => {
                return self.resolve_exit_history(c, None).map(Some);
            }
            ActivityCommand::ExitWithoutHistory(errors) => {
                return self.resolve_exit_history(c, Some(errors)).map(Some);
            }
            ActivityCommand::ForceExit(target) => return self.force_exit_process(target).map(Some),
            ActivityCommand::RequestExit => {
                if !self.state.activity.closing {
                    self.state.activity.closing = true;
                    self.state.activity.choosing_exit = true;
                    self.state.activity.prompt = None;
                }
                return Ok(Some("已收到退出请求。".into()));
            }
            ActivityCommand::KeepRunning => {
                if self.state.activity.choosing_exit {
                    self.state.activity.choosing_exit = false;
                    self.state.activity.closing = false;
                }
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

    pub(super) fn begin_exit(&mut self, cancel_tasks: bool) {
        self.exit_started
            .get_or_insert_with(std::time::Instant::now);
        self.state.activity.closing = true;
        self.state.activity.choosing_exit = false;
        self.state.activity.prompt = None;
        for session in self.live.values() {
            session.drain_for_app_exit();
            if cancel_tasks {
                for task in session
                    .snapshot()
                    .executions
                    .into_iter()
                    .filter(|e| e.state.active())
                {
                    // 不支持安全取消的任务仍按等待策略收尾。
                    let _ = session.cancel(&task.id);
                }
            }
        }
    }
}
