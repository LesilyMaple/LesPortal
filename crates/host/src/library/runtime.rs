mod ai;
mod script_editor;
mod scripts;
#[cfg(test)]
mod tests;

use super::*;
use lesportal_protocol::Message;
use std::{collections::VecDeque, time::Instant};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TaskForceTarget {
    pub plugin: String,
    pub runtime: String,
    pub pid: u32,
    pub generation: u64,
    pub affected: Vec<(String, String)>,
    revision: u64,
}
pub(crate) enum RuntimeCommand {
    ScriptEditorOpen {
        owner: String,
        events: async_channel::Sender<Result<Value, String>>,
    },
    ScriptEditorAction {
        owner: String,
        action: Value,
    },
    ScriptEditorRun {
        owner: String,
        id: String,
        revision: u64,
    },
    ScriptEditorClose {
        owner: String,
    },
    Cancel {
        plugin: String,
        execution: String,
    },
    Force(TaskForceTarget),
    SetConcurrency {
        plugin: String,
        hash: String,
        action: String,
        policy: String,
    },
    SetBackground {
        plugin: String,
        hash: String,
        source: String,
        enabled: bool,
    },
    Resync,
}

#[derive(Clone, Default)]
pub(crate) struct RuntimeState {
    pub choices: BTreeMap<(String, String), String>,
    pub blocked: BTreeSet<String>,
    pub force_review: BTreeMap<String, (String, String)>,
}

impl LibraryState {
    pub(crate) fn runtime_discoverable(&self, id: &str) -> bool {
        self.packages
            .iter()
            .find(|p| p.manifest.plugin_id == id)
            .is_some_and(|p| self.package_discoverable(p))
    }

    pub(super) fn package_discoverable(&self, package: &InstalledPackage) -> bool {
        let id = &package.manifest.plugin_id;
        package.enabled
            && package.pending_uninstall.is_none()
            && !self.upgrade_blocks(id)
            && !self.pending_disables.contains(id)
            && !self.runtime.blocked.contains(id)
            && match self.sessions.get(id) {
                Some(session) => session.ready_for_calls(),
                None => package.manifest.runtime.is_some(),
            }
    }

    pub(crate) fn task_force_target(&self, id: &str) -> Option<TaskForceTarget> {
        self.snapshot_force_target(id, self.sessions.get(id)?)
    }
    fn snapshot_force_target(&self, id: &str, s: &SessionSnapshot) -> Option<TaskForceTarget> {
        let affected_call = |e: &Execution| e.state.affected_by_force();
        let reviewed = self
            .runtime
            .force_review
            .get(id)
            .is_some_and(|(runtime, requested)| {
                runtime == &s.runtime_id
                    && s.executions
                        .iter()
                        .any(|e| &e.id == requested && e.state.active())
            });
        if (!reviewed && !s.unresolved_process_alive)
            || self.upgrade_blocks(id)
            || self.pending_disables.contains(id)
            || self.pending_uninstalls.contains_key(id)
            || matches!(
                s.force_stop,
                Some(ForceStopState::Stopped | ForceStopState::Requested | ForceStopState::Exited)
            )
        {
            return None;
        }
        let affected: Vec<_> = s
            .executions
            .iter()
            .filter(|e| affected_call(e))
            .map(|e| (e.id.clone(), e.action_id.clone()))
            .collect();
        if affected.is_empty() {
            return None;
        }
        Some(TaskForceTarget {
            plugin: id.into(),
            runtime: s.runtime_id.clone(),
            pid: s.process?.pid,
            generation: s.generation,
            affected,
            revision: s.revision,
        })
    }
}

struct Link {
    request_id: String,
    plugin: String,
    runtime: String,
    parent: String,
    child_plugin: String,
    child: String,
}
#[derive(Default)]
pub(super) struct Coordinator {
    ai: ai::Routes,
    scripts: scripts::ScriptRoutes,
    attempts: BTreeMap<String, VecDeque<Instant>>,
    recovery_retries: BTreeMap<String, RecoveryRetry>,
    links: Vec<Link>,
    // Only active calls need ancestry for child admission. Durable history is held by Catalog.
    ancestry: BTreeMap<String, (String, Vec<String>, bool)>,
}

struct RecoveryRetry {
    generation: u64,
    at: Instant,
    pause: bool,
}

impl Coordinator {
    pub(super) fn recovery_deadlines(&self) -> impl Iterator<Item = &Instant> {
        self.recovery_retries.values().map(|retry| &retry.at)
    }
}

impl Library {
    pub(super) fn start_on_enable(&self, id: &str) -> bool {
        !self.state.runtime.blocked.contains(id)
            && self
                .state
                .packages
                .iter()
                .find(|p| p.manifest.plugin_id == id)
                .is_some_and(|p| {
                    p.manifest.runtime.is_none()
                        || self
                            .state
                            .runtime
                            .choices
                            .get(&(id.into(), "background".into()))
                            .is_some_and(|v| v == "true")
                })
    }
    pub(super) fn reset_runtime_failures(
        &mut self,
        catalog: &Catalog,
        id: &str,
    ) -> Result<(), String> {
        if self.state.runtime.blocked.contains(id) {
            catalog.set_runtime_choice(id, "recoveryPaused", "false")?;
            self.state
                .runtime
                .choices
                .remove(&(id.into(), "recoveryPaused".into()));
        }
        self.runtime.attempts.remove(id);
        self.runtime.recovery_retries.remove(id);
        self.state.runtime.blocked.remove(id);
        self.state.issues.remove(id);
        self.state.runtime.force_review.remove(id);
        Ok(())
    }
    pub(super) fn invoke_runtime(
        &mut self,
        catalog: &Catalog,
        id: &str,
        action: &str,
        input: Value,
        config: Option<&str>,
        windows: crate::desktop::WindowTargets,
    ) -> Result<String, String> {
        if id == lesportal_protocol::AI_PROVIDER {
            return Err(
                "AI_CONNECTION_REQUIRED · 请从 AI 服务设置或已授权的 AI 动作发起调用。".into(),
            );
        }
        self.invoke_traced(catalog, id, action, input, None, config, windows)
    }
    pub(super) fn invoke_traced(
        &mut self,
        catalog: &Catalog,
        id: &str,
        action: &str,
        input: Value,
        parent: Option<(String, String)>,
        config: Option<&str>,
        windows: crate::desktop::WindowTargets,
    ) -> Result<String, String> {
        let script =
            id == lesportal_protocol::SCRIPT_PLUGIN && action == lesportal_protocol::SCRIPT_RUN;
        let script_chord = if script {
            let target = TargetId {
                plugin: id.into(),
                action: action.into(),
                config: config.map(str::to_owned),
            };
            self.validate_script_run(&target, &input)?;
            let (pkg, def, saved) = self.state.resolve_target(&target)?;
            match crate::catalog::script_chord(&pkg.manifest, &def.action_id, saved)? {
                Some(chord) => {
                    if windows.chord.is_none() {
                        return Err("NO_TRIGGER_TARGET · 请从目标应用重新触发。".into());
                    }
                    Some(crate::session::ScriptChordGrant {
                        chord,
                        revision: saved["revision"].as_u64().ok_or("SCRIPT_CATALOG_INVALID")?,
                        current: Arc::new(std::sync::Mutex::new(true)),
                    })
                }
                None => None,
            }
        } else {
            None
        };
        if self.state.upgrade_blocks(id)
            || self.state.pending_disables.contains(id)
            || self.state.pending_uninstalls.contains_key(id)
            || self.state.runtime.blocked.contains(id)
        {
            return Err("ACTION_UNAVAILABLE · 插件正在停止或需要手动恢复".into());
        }
        if let Some(reason) = self.state.action_dependency_issue(id, action) {
            return Err(reason);
        }
        let pkg = self
            .state
            .packages
            .iter()
            .find(|p| p.manifest.plugin_id == id && p.enabled && p.pending_uninstall.is_none())
            .ok_or("ACTION_UNAVAILABLE · 插件尚未启用")?;
        let def = pkg
            .manifest
            .actions
            .iter()
            .find(|a| a.action_id == action)
            .ok_or("ACTION_UNAVAILABLE · 缺少动作定义")?;
        let individually_confirmed = self.state.activity.risk_policy(pkg, def) == "confirm";
        let policy = self
            .state
            .runtime
            .choices
            .get(&(id.into(), format!("concurrency/{action}")))
            .filter(|p| def.permits_concurrency(p))
            .unwrap_or(&def.concurrency)
            .clone();
        let ancestry = parent
            .as_ref()
            .and_then(|(p, _)| self.runtime.ancestry.get(p));
        let private = ancestry.is_some_and(|(_, _, private)| *private)
            || self.state.action_uses_ai(id, action);
        let mut path = ancestry.map(|(_, p, _)| p.clone()).unwrap_or_default();
        if path.len() >= 16 || path.iter().any(|p| p == id) {
            return Err("DEPENDENCY_UNAVAILABLE · 跨插件调用链成环或过深".into());
        }
        path.push(id.into());
        if self.awaiting_feedback.len() + self.state.activity.feedback.len() >= 256 {
            return Err("QUEUE_FULL · 前一批任务结果仍待交付，请稍后重试。".into());
        }
        let foreground = self
            .entry_foreground
            .as_ref()
            .filter(|_| parent.is_none() && pkg.manifest.foreground_window(action).is_some())
            .cloned();
        let execution = Uuid::new_v4().to_string();
        if let Some(source) = &foreground {
            source.enroll(id, pkg.manifest.action_title(def), &execution);
        }
        let root = parent
            .as_ref()
            .map(|(_, root)| root)
            .unwrap_or(&execution)
            .clone();
        if !self.live.contains_key(id) {
            self.start(catalog, id)?;
        }
        let queued = self.live.values().map(|s| s.queued_count()).sum();
        let session = self.live.get_mut(id).ok_or("插件启动登记失败")?;
        let mut persisted = false;
        let result = session.submit(
            &execution,
            action,
            input,
            &policy,
            individually_confirmed,
            crate::session::InvocationOrigin {
                foreground,
                surface: self.entry_surface.clone(),
                paste: windows.paste,
                chord: windows.chord,
                script_chord: script_chord.clone(),
            },
            queued,
            &self.awaiting_feedback,
            |definition, input| {
                let receipt = catalog.record_submission(
                    &mut self.submission_db,
                    id,
                    definition,
                    &execution,
                    &root,
                    parent.as_ref().map(|p| p.0.as_str()),
                    config,
                    (!private).then_some(input),
                )?;
                persisted = true;
                Ok(receipt)
            },
        );
        let rowid = match result {
            Ok(receipt) => receipt,
            Err(error) => {
                if persisted
                    && let Err(write_error) =
                        catalog.submission_failed(&mut self.submission_db, &execution)
                {
                    // Keep the known non-dispatch in the session snapshot: the normal
                    // terminal-state writer retries it independently from the original command.
                    session.record_dispatch_failure(&execution, action, &self.awaiting_feedback);
                    self.awaiting_feedback.insert(execution.clone());
                    return Err(format!("{error}；任务状态等待写回：{write_error}"));
                }
                return Err(error);
            }
        };
        if script && let Some(script_id) = config {
            self.runtime.scripts.active.insert(
                script_id.into(),
                scripts::ActiveScript {
                    execution: execution.clone(),
                    chord: script_chord,
                },
            );
        }
        self.awaiting_feedback.insert(execution.clone());
        let usage = Arc::make_mut(&mut self.state.usage);
        let target = TargetId {
            plugin: id.into(),
            action: action.into(),
            config: config.map(str::to_owned),
        };
        let count = usage.get(&target).map_or(1, |(count, _)| count + 1);
        usage.insert(target, (count, rowid));
        self.runtime
            .ancestry
            .insert(execution.clone(), (root, path, private));
        Ok(execution)
    }

    pub(super) fn runtime_command(
        &mut self,
        catalog: &Catalog,
        command: RuntimeCommand,
    ) -> Result<String, String> {
        match command {
            RuntimeCommand::ScriptEditorOpen { owner, events } => {
                if let Err(reason) = self.open_script_editor(catalog, owner, events.clone()) {
                    let _ = events.try_send(Err(reason));
                    events.close();
                }
                Ok(String::new())
            }
            RuntimeCommand::ScriptEditorAction { owner, action } => {
                self.editor_action(&owner, action);
                Ok(String::new())
            }
            RuntimeCommand::ScriptEditorRun {
                owner,
                id,
                revision,
            } => {
                self.editor_run(catalog, &owner, &id, revision);
                Ok(String::new())
            }
            RuntimeCommand::ScriptEditorClose { owner } => {
                self.close_script_editor(&owner, None);
                Ok(String::new())
            }
            RuntimeCommand::Resync => {
                self.loaded_tasks = Default::default();
                self.loaded_events = Default::default();
                Ok("已重新读取权威执行与运行状态。".into())
            }
            RuntimeCommand::Cancel { plugin, execution } => {
                let s = self.live.get(&plugin).ok_or("该运行实例已结束")?;
                let snapshot = s.snapshot();
                if !snapshot
                    .executions
                    .iter()
                    .any(|e| e.id == execution && e.state.active())
                {
                    return Err("该执行已经结束，请查看最终结果。".into());
                }
                self.state
                    .runtime
                    .force_review
                    .insert(plugin, (snapshot.runtime_id, execution.clone()));
                s.cancel(&execution)?;
                Ok("已请求取消，以实际执行终态为准。".into())
            }
            RuntimeCommand::Force(target) => {
                let s = self.live.get_mut(&target.plugin).ok_or("运行代已结束")?;
                if !s.original_process_alive()
                    || self
                        .state
                        .snapshot_force_target(&target.plugin, &s.snapshot())
                        .as_ref()
                        != Some(&target)
                {
                    return Err("运行代或在途调用已变化，请重新确认。".into());
                }
                s.request_task_force_stop(
                    target.revision,
                    target.affected.iter().map(|(id, _)| id.clone()).collect(),
                    || host_log(format_args!("event=task_force_confirmed plugin_id={} runtime_id={} pid={} affected={:?}",target.plugin,target.runtime,target.pid,target.affected)),
                )?;
                if let Some(ForceStopState::Failed(error)) = s.snapshot().force_stop {
                    return Err(error);
                }
                Ok("已请求终止此运行实例，等待原进程退出证据。".into())
            }
            RuntimeCommand::SetConcurrency {
                plugin,
                hash,
                action,
                policy,
            } => {
                let pkg = self
                    .state
                    .packages
                    .iter()
                    .find(|p| p.manifest.plugin_id == plugin && p.content_hash == hash)
                    .ok_or("插件安装已改变，请重新查看动作策略。")?;
                let def = pkg
                    .manifest
                    .actions
                    .iter()
                    .find(|a| a.action_id == action)
                    .ok_or("动作未注册")?;
                if !def.permits_concurrency(&policy) {
                    return Err(
                        "CONCURRENCY_REJECTED · 此策略突破插件声明的安全范围，原策略保留。".into(),
                    );
                }
                let key = format!("concurrency/{action}");
                catalog.set_runtime_choice(&plugin, &key, &policy)?;
                self.state.runtime.choices.insert((plugin, key), policy);
                Ok("已保存后续调用的并发策略。".into())
            }
            RuntimeCommand::SetBackground {
                plugin,
                hash,
                source,
                enabled,
            } => {
                let pkg = self
                    .state
                    .packages
                    .iter()
                    .find(|p| {
                        p.manifest.plugin_id == plugin
                            && p.enabled
                            && p.content_hash == hash
                            && p.source == source
                    })
                    .ok_or("插件授权或来源已改变，请重新查看当前安装。")?;
                if !pkg.manifest.roles.iter().any(|r| r == "backgroundServices")
                    || pkg.manifest.runtime.is_none()
                {
                    return Err("插件未声明可授权后台服务".into());
                }
                if self.state.upgrade_blocks(&plugin)
                    || self.state.pending_disables.contains(&plugin)
                    || self.state.runtime.blocked.contains(&plugin)
                {
                    return Err("插件当前不可启动后台服务".into());
                }
                let value = enabled.to_string();
                if enabled && let Some(reason) = self.state.dependency_issue(&plugin) {
                    return Err(reason);
                }
                catalog.set_runtime_choice(&plugin, "background", &value)?;
                self.state
                    .runtime
                    .choices
                    .insert((plugin.clone(), "background".into()), value);
                if enabled && !self.live.contains_key(&plugin) {
                    self.start(catalog, &plugin)?;
                }
                if let Some(s) = self.live.get(&plugin) {
                    s.set_background(enabled);
                }
                Ok("已保存独立后台授权，实际服务状态以插件应答为准。".into())
            }
        }
    }

    pub(super) fn advance_runtime(&mut self, catalog: &Catalog) -> bool {
        let mut calls = Vec::new();
        let mut failed = Vec::new();
        let mut blocked_plugins = None;
        let mut changed = self.advance_ai(catalog);
        changed |= self.advance_scripts(catalog);
        for (id, s) in &self.live {
            self.diagnostics.collect(id, s, 16);
            // An accepted action can still need its existing grants while draining.
            // New child submissions are rejected separately by the admission check below.
            let managed = (!self.state.activity.closing
                || self.state.activity.choosing_exit
                || s.has_active_execution())
                && self
                    .state
                    .packages
                    .iter()
                    .any(|p| p.manifest.plugin_id == *id && p.enabled)
                && !self.state.upgrade_blocks(id)
                && !self.state.pending_disables.contains(id)
                && !self.state.pending_uninstalls.contains_key(id);
            let grant = managed
                && self
                    .state
                    .runtime
                    .choices
                    .get(&(id.clone(), "background".into()))
                    .is_some_and(|v| v == "true");
            s.set_background(
                grant
                    && !blocked_plugins
                        .get_or_insert_with(|| self.state.blocked_plugins())
                        .contains(id),
            );
            for (request_id, capability) in s.take_queries() {
                let allowed = self
                    .state
                    .packages
                    .iter()
                    .find(|p| &p.manifest.plugin_id == id && p.enabled)
                    .is_some_and(|p| {
                        managed
                            && p.manifest
                                .requested_permissions
                                .iter()
                                .any(|f| f == "capability.query")
                            && p.manifest
                                .dependencies
                                .iter()
                                .any(|d| d.kind == "capability" && d.target_id == capability)
                    });
                let providers = if allowed {
                    self.state.compatible_providers(id, &capability)
                } else {
                    Vec::new()
                };
                s.reply_public(Message::CapabilityProviders {
                    request_id,
                    providers,
                });
            }
            for call in s.take_public_calls() {
                calls.push((id.clone(), s.snapshot().runtime_id, call));
            }
            if managed
                && !self.state.activity.closing
                && s.is_finished()
                && !self.state.runtime.blocked.contains(id)
                && !blocked_plugins
                    .get_or_insert_with(|| self.state.blocked_plugins())
                    .contains(id)
            {
                failed.push(id.clone());
            }
        }
        changed |= !calls.is_empty();
        for (caller, runtime, call) in calls {
            let result = (|| {
                if self.state.activity.closing {
                    return Err("ACTION_UNAVAILABLE · Host 正在退出，拒绝创建新子任务".into());
                }
                let p = self
                    .state
                    .packages
                    .iter()
                    .find(|p| p.manifest.plugin_id == caller && p.enabled)
                    .ok_or("PERMISSION_DENIED")?;
                if !p
                    .manifest
                    .requested_permissions
                    .iter()
                    .any(|r| r == "publicAction.invoke")
                    || self.state.upgrade_blocks(&caller)
                    || self.state.pending_disables.contains(&caller)
                    || self.state.pending_uninstalls.contains_key(&caller)
                {
                    return Err("PERMISSION_DENIED · 调用方未授权或正停止接单".into());
                }
                let parent = self.live[&caller].snapshot();
                if !parent.ready_for_calls() {
                    return Err("ACTION_UNAVAILABLE · 调用方无法接收子任务回执".into());
                }
                let parent_execution = parent
                    .executions
                    .iter()
                    .find(|e| e.id == call.parent && e.state == ExecutionState::Running)
                    .ok_or("父执行已结束或正在取消")?;
                if call.plugin == lesportal_protocol::AI_PROVIDER {
                    return Err("PERMISSION_DENIED · AI 提供者只接受通过能力接口调度的请求".into());
                }
                if self.state.action_uses_ai(&call.plugin, &call.action)
                    && !self
                        .state
                        .action_uses_ai(&caller, &parent_execution.action_id)
                {
                    return Err("PERMISSION_DENIED · 调用方动作未声明该 AI 依赖".into());
                }
                let target = self
                    .state
                    .packages
                    .iter()
                    .find(|p| p.manifest.plugin_id == call.plugin && p.enabled)
                    .and_then(|p| {
                        p.manifest
                            .actions
                            .iter()
                            .find(|a| a.action_id == call.action && a.visibility == "public")
                    })
                    .ok_or("ACTION_UNAVAILABLE · 目标公开动作不可用")?;
                if target.risk != "readOnly" {
                    return Err(
                        "PERMISSION_REQUIRED · 跨插件调用不能代替高风险动作的人工确认".into(),
                    );
                }
                if !self
                    .state
                    .permits_public_target(&caller, &call.plugin, &call.action)
                {
                    return Err("PERMISSION_DENIED · 目标或能力未在调用方清单中声明".into());
                }
                let root = self
                    .runtime
                    .ancestry
                    .get(&call.parent)
                    .ok_or("缺少授权父链")?
                    .0
                    .clone();
                self.invoke_traced(
                    catalog,
                    &call.plugin,
                    &call.action,
                    call.input,
                    Some((call.parent.clone(), root)),
                    None,
                    Default::default(),
                )
            })();
            match result {
                Ok(child) => self.runtime.links.push(Link {
                    request_id: call.request_id,
                    plugin: caller,
                    runtime,
                    parent: call.parent,
                    child_plugin: call.plugin,
                    child,
                }),
                Err(e) => {
                    if let Some(s) = self.live.get(&caller) {
                        s.reply_public(Message::PublicResult {
                            request_id: call.request_id,
                            parent: call.parent,
                            child: None,
                            output: None,
                            error: Some(
                                e.split_whitespace()
                                    .next()
                                    .filter(|code| {
                                        code.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
                                    })
                                    .unwrap_or("PUBLIC_ACTION_UNAVAILABLE")
                                    .into(),
                            ),
                        });
                    }
                }
            }
        }
        self.runtime.links.retain(|link| {
            let Some(parent) = self.live.get(&link.plugin) else {
                return false;
            };
            let caller = parent.snapshot();
            if caller.runtime_id != link.runtime || !caller.ready_for_calls() {
                return false;
            }
            let result = self
                .live
                .get(&link.child_plugin)
                .and_then(|s| s.execution_state(&link.child))
                .or_else(|| {
                    self.state
                        .previous
                        .get(&link.child_plugin)?
                        .iter()
                        .find(|e| e.id == link.child)
                        .map(|e| e.state.clone())
                });
            let Some(terminal) = result.filter(|s| !s.active()) else {
                return true;
            };
            let (output, error) = match terminal {
                ExecutionState::Succeeded(v) => (Some(Arc::unwrap_or_clone(v)), None),
                ExecutionState::Failed { code, .. } => (None, Some(code)),
                s => (None, Some(s.label())),
            };
            parent.reply_public(Message::PublicResult {
                request_id: link.request_id.clone(),
                parent: link.parent.clone(),
                child: Some(link.child.clone()),
                output,
                error,
            });
            changed = true;
            false
        });
        self.runtime
            .ancestry
            .retain(|id, _| self.live.values().any(|s| s.has_execution(id)));
        // Discard retries for sessions that have since been disabled, removed or superseded.
        let mut retries = std::mem::take(&mut self.runtime.recovery_retries);
        for id in failed {
            changed |= self.recover_runtime(catalog, &id, retries.remove(&id), Instant::now());
        }
        changed
    }

    fn recover_runtime(
        &mut self,
        catalog: &Catalog,
        id: &str,
        previous: Option<RecoveryRetry>,
        now: Instant,
    ) -> bool {
        if let Some(error) = self.live[id].inspect_exit(|s| match &s.phase {
            SessionPhase::Failed(reason) if s.entrypoint_rejected => Some(reason.clone()),
            _ => None,
        }) {
            self.state.runtime.blocked.insert(id.into());
            self.state.issues.insert(id.into(), error);
            return true;
        }
        let (generation, forced) =
            self.live[id].inspect_exit(|s| (s.generation, s.force_stop.is_some()));
        let pending_pause = match previous.filter(|retry| retry.generation == generation) {
            Some(retry) if retry.at > now => {
                self.runtime.recovery_retries.insert(id.into(), retry);
                return false;
            }
            Some(retry) => retry.pause,
            None => false,
        };
        let attempts = self.runtime.attempts.entry(id.into()).or_default();
        attempts.retain(|t| now.saturating_duration_since(*t) < Duration::from_secs(60));
        let pause = pending_pause || attempts.len() >= 2 || forced;
        let result = if pause {
            catalog
                .set_runtime_choice_with_timeout(id, "recoveryPaused", "true", Duration::ZERO)
                .map(|()| {
                    self.state.runtime.blocked.insert(id.into());
                    self.state
                        .runtime
                        .choices
                        .insert((id.into(), "recoveryPaused".into()), "true".into());
                    self.state.issues.insert(
                        id.into(),
                        "运行实例已停止，自动恢复已暂停。可重新启用以人工恢复。".into(),
                    );
                })
        } else {
            self.restart_after_archive(catalog, id, now)
        };
        if let Err(error) = result {
            if crate::catalog::storage_busy(error.as_ref()) {
                self.runtime.recovery_retries.insert(
                    id.into(),
                    RecoveryRetry {
                        at: now + Duration::from_secs(1),
                        generation,
                        pause,
                    },
                );
                return false;
            }
            self.state.runtime.blocked.insert(id.into());
            self.state.issues.insert(id.into(), error.to_string());
        }
        true
    }

    fn restart_after_archive(
        &mut self,
        catalog: &Catalog,
        id: &str,
        now: Instant,
    ) -> crate::catalog::CatalogResult<()> {
        if let Some(issue) = self.state.dependency_issue(id) {
            return Err(issue.into());
        }
        // Complete both fallible storage operations before retiring the session or spending a restart.
        let package = self.archive_preparing(id, || catalog.prepare_session(id, Duration::ZERO))?;
        let attempts = self.runtime.attempts.entry(id.into()).or_default();
        attempts.push_back(now);
        host_log(format_args!(
            "event=runtime_restart plugin_id={id} attempt={}",
            attempts.len()
        ));
        self.start_session(id, package)?;
        Ok(())
    }
}
