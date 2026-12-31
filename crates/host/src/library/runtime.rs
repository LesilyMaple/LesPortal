mod ai;
mod recovery;
pub(super) use recovery::RecoveryState;
mod script_editor;
mod scripts;
#[cfg(test)]
mod tests;

use super::*;
use lesportal_protocol::Message;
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
        history_edit: Option<Box<lesportal_script_editor::IconHistoryDraft>>,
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
    links: Vec<Link>,
    // Only active calls need ancestry for child admission. Durable history is held by Catalog.
    ancestry: BTreeMap<String, (String, Vec<String>, bool)>,
}

impl Library {
    pub(super) fn invoke_runtime(
        &mut self,
        catalog: &Catalog,
        id: &str,
        action: &str,
        input: Value,
        config: Option<&str>,
        windows: crate::desktop::WindowTargets,
    ) -> Result<String, String> {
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
                    if windows.foreground.is_none() {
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
        let pkg = self
            .state
            .packages
            .iter()
            .find(|p| p.manifest.plugin_id == id && p.enabled && p.pending_uninstall.is_none())
            .ok_or("ACTION_UNAVAILABLE · 插件尚未启用")?;
        if !self.state.accepts_runtime(pkg) {
            return Err("ACTION_UNAVAILABLE · 插件正在停止或需要手动恢复".into());
        }
        if let Some(reason) = self.state.action_dependency_issue(id, action) {
            return Err(reason);
        }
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
        if self.completion.at_capacity(&self.state.activity) {
            return Err("QUEUE_FULL · 前一批任务结果仍待交付，请稍后重试。".into());
        }
        let foreground = self
            .entry_foreground
            .as_ref()
            .filter(|_| parent.is_none() && pkg.manifest.foreground_window(action).is_some())
            .cloned();
        let execution = Uuid::new_v4().to_string();
        let (input, policy_bound) =
            if id == file_unlocker::PLUGIN && action == file_unlocker::ACTION {
                // A child invocation has no foreground source and cannot supply
                // its own selection or authority to act on files and processes.
                let grant = foreground.as_deref().and_then(|source| {
                    file_unlocker::input(&self.state, def, &execution, source, &windows)
                });
                let bound = grant.is_some();
                (grant.unwrap_or_else(|| serde_json::json!({})), bound)
            } else {
                (input, false)
            };
        if let Some(source) = &foreground {
            source.enroll(id, &execution);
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
                policy_bound,
                foreground,
                surface: self.entry_surface.clone(),
                paste: windows.paste,
                foreground_target: windows.foreground,
                script_chord: script_chord.clone(),
            },
            queued,
            self.completion.pinned(),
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
                crate::performance::submit_rejected();
                if persisted
                    && let Err(write_error) =
                        catalog.submission_failed(&mut self.submission_db, &execution)
                {
                    // Keep the known non-dispatch in the session snapshot: the normal
                    // terminal-state writer retries it independently from the original command.
                    session.record_dispatch_failure(&execution, action, self.completion.pinned());
                    self.completion.track(execution);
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
        self.completion.track(execution.clone());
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
            RuntimeCommand::ScriptEditorAction {
                owner,
                action,
                history_edit,
            } => {
                self.editor_action(&owner, action, history_edit);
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
                self.history.invalidate_reads();
                Ok("已重新读取权威执行与运行状态。".into())
            }
            RuntimeCommand::Cancel { plugin, execution } => {
                if plugin == crate::catalog::ai::AI_SERVICE {
                    return self.cancel_ai_task(&execution);
                }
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
                    .ok_or("插件状态或来源已改变，请重新查看当前安装。")?;
                if !pkg.manifest.roles.iter().any(|r| r == "backgroundServices")
                    || pkg.manifest.runtime.is_none()
                {
                    return Err("插件未声明后台服务".into());
                }
                if !self.state.maintains_runtime(pkg) {
                    return Err("插件当前不可启动后台服务".into());
                }
                let value = enabled.to_string();
                if enabled && let Some(reason) = self.state.dependency_issue(&plugin) {
                    return Err(reason);
                }
                if enabled && self.state.draining_dependencies(&plugin) {
                    return Err("插件当前不可启动后台服务".into());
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
                Ok(if enabled {
                    "已开启后台运行。"
                } else {
                    "已关闭后台运行。"
                }
                .into())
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
            let managed = self
                .state
                .packages
                .iter()
                .find(|p| p.manifest.plugin_id == *id)
                .filter(|p| self.state.maintains_runtime(p))
                .filter(|_| !self.exit.is_draining() || s.has_active_execution());
            let available = managed.filter(|_| !self.state.draining_dependencies(id));
            let background = available.is_some_and(|p| self.state.runtime.background_enabled(p));
            s.set_background(
                background
                    && !blocked_plugins
                        .get_or_insert_with(|| self.state.blocked_plugins())
                        .contains(id),
            );
            for (request_id, capability) in s.take_queries() {
                let allowed = managed.is_some_and(|p| {
                    p.manifest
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
            let pending = s.take_public_calls();
            if !pending.is_empty() {
                let runtime = s.runtime_id();
                calls.extend(
                    pending
                        .into_iter()
                        .map(|call| (id.clone(), runtime.clone(), call)),
                );
            }
            if let Some(package) = managed
                && !self.exit.is_closing()
                && s.is_finished()
            {
                let restart_allowed = available.is_some()
                    && !blocked_plugins
                        .get_or_insert_with(|| self.state.blocked_plugins())
                        .contains(id);
                // A pending pause must be able to finish even if its dependency
                // is offline. No ordinary restart is allowed through this gate.
                if restart_allowed
                    || s.inspect_exit(|snapshot| {
                        snapshot.entrypoint_rejected
                            || self.recovery.pending_pause(
                                id,
                                &package.content_hash,
                                snapshot.generation,
                            )
                    })
                {
                    failed.push((id.clone(), package.content_hash.clone()));
                }
            }
        }
        changed |= !calls.is_empty();
        for (caller, runtime, call) in calls {
            let result = (|| {
                if self.exit.is_closing() {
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
                    || !self.state.maintains_runtime(p)
                {
                    return Err("PERMISSION_DENIED · 调用方未授权或正停止接单".into());
                }
                let parent_action = self.live[&caller].inspect(|parent| {
                    if !parent.ready_for_runtime(&runtime) {
                        return Err("ACTION_UNAVAILABLE · 调用方无法接收子任务回执");
                    }
                    parent
                        .running_action(&call.parent)
                        .map(str::to_owned)
                        .ok_or("父执行已结束或正在取消")
                })?;
                if self.state.action_uses_ai(&call.plugin, &call.action)
                    && !self.state.action_uses_ai(&caller, &parent_action)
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
                    if let Some(s) = self.live.get(&caller)
                        && s.inspect(|state| state.runtime_id == runtime)
                    {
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
            if !parent.inspect(|caller| {
                caller.ready_for_runtime(&link.runtime)
                    && caller
                        .executions
                        .iter()
                        .any(|e| e.id == link.parent && e.state.active())
            }) {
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
            // submit registers the execution before creating a link. Active
            // executions cannot be evicted. A missing result (e.g. uninstall
            // with data removal) will never arrive from a later generation.
            let (output, error) = match result {
                Some(state) if state.active() => return true,
                Some(ExecutionState::Succeeded(v)) => (Some(Arc::unwrap_or_clone(v)), None),
                Some(ExecutionState::Failed { code, .. }) => (None, Some(code)),
                Some(state) => (None, Some(state.label())),
                None => (None, Some("RESULT_UNAVAILABLE".into())),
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
        changed |= self.advance_recovery(catalog, failed);
        changed
    }
}
