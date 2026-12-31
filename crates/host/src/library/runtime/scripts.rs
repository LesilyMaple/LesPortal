use super::*;
use lesportal_protocol::{SCRIPT_MANAGE, SCRIPT_PLUGIN, SCRIPT_RUN, ScriptCatalogItem};

#[derive(Default)]
pub(super) struct ScriptRoutes {
    pub(super) editor: Option<super::script_editor::Editor>,
    pub(super) active: BTreeMap<String, ActiveScript>,
    confirmation: Option<ScriptConfirmation>,
}

pub(super) struct ActiveScript {
    pub(super) execution: String,
    pub(super) chord: Option<crate::session::ScriptChordGrant>,
}

struct ScriptConfirmation {
    token: String,
    request_id: String,
    runtime: String,
    manager: String,
}

impl LibraryState {
    // Only references actually deleted by the transaction are affected.
    // A wheel slot keeps its original target even after the script is gone.
    fn forget_script_references(&mut self, removed: &BTreeSet<String>) {
        if removed.is_empty() {
            return;
        }
        let gone = |target: &TargetId| {
            target.is_script()
                && target
                    .config
                    .as_ref()
                    .is_some_and(|id| removed.contains(id))
        };
        if self.favorites.iter().any(gone) {
            Arc::make_mut(&mut self.favorites).retain(|target| !gone(target));
        }
        if self.entrypoint_preferences.keys().any(gone) {
            Arc::make_mut(&mut self.entrypoint_preferences).retain(|target, _| !gone(target));
        }
        let mut bindings = self.activity.bindings.as_ref().clone();
        bindings.retain(|binding| {
            binding.plugin != SCRIPT_PLUGIN
                || binding.action != SCRIPT_RUN
                || !binding
                    .config
                    .as_ref()
                    .is_some_and(|id| removed.contains(id))
        });
        self.activity.set_bindings(bindings);
    }
}

impl Library {
    pub(super) fn request_saved_script(
        &mut self,
        catalog: &Catalog,
        target: TargetId,
        revision: u64,
    ) -> Result<PanelReceipt, String> {
        let input = self.state.panel_input(&target)?;
        if input["revision"].as_u64() != Some(revision) {
            return Err("SCRIPT_VERSION_CHANGED · 脚本已更新，请重新选择。".into());
        }
        let input = input.clone();
        self.request_target(catalog, target, input, None, Default::default())
    }

    pub(in crate::library) fn validate_script_run(
        &self,
        target: &TargetId,
        input: &Value,
    ) -> Result<(), String> {
        let config = target
            .config
            .as_deref()
            .ok_or("请从脚本管理窗口或已保存的脚本入口运行。")?;
        if input.get("scriptId").and_then(Value::as_str) != Some(config)
            || self.state.panel_input(target)? != input
        {
            return Err("SCRIPT_VERSION_CHANGED · 脚本已更新，请重新选择。".into());
        }
        if self
            .runtime
            .scripts
            .active
            .get(config)
            .is_some_and(|active| {
                self.live
                    .get(SCRIPT_PLUGIN)
                    .is_some_and(|s| s.has_execution(&active.execution))
            })
        {
            return Err("SCRIPT_ALREADY_RUNNING · 这个脚本正在运行。".into());
        }
        Ok(())
    }

    fn script_manager_open(&self, runtime: &str, manager: &str) -> bool {
        self.live.get(SCRIPT_PLUGIN).is_some_and(|s| {
            s.inspect(|snap| {
                snap.ready_for_runtime(runtime)
                    && snap.running_action(manager) == Some(SCRIPT_MANAGE)
            })
        })
    }

    pub(in crate::library) fn check_script_confirmation(&self, token: &str) -> Result<(), String> {
        self.check_editor_confirmation(token)?;
        if self
            .runtime
            .scripts
            .confirmation
            .as_ref()
            .is_some_and(|p| p.token == token && !self.script_manager_open(&p.runtime, &p.manager))
        {
            return Err("SCRIPT_MANAGER_CLOSED · 原脚本管理窗口已关闭。".into());
        }
        Ok(())
    }

    pub(in crate::library) fn finish_script_confirmation(
        &mut self,
        token: &str,
        result: &Result<PanelReceipt, String>,
    ) {
        self.finish_editor_confirmation(token, result);
        if !self
            .runtime
            .scripts
            .confirmation
            .as_ref()
            .is_some_and(|p| p.token == token)
        {
            return;
        }
        let route = self.runtime.scripts.confirmation.take().unwrap();
        if let Some(session) = self.live.get(SCRIPT_PLUGIN)
            && session.inspect(|s| s.runtime_id == route.runtime)
        {
            let (status, execution_id, error) = match result {
                Ok(PanelReceipt::Submitted(id)) => ("submitted", Some(id.clone()), None),
                _ => ("failed", None, result.as_ref().err().cloned()),
            };
            session.reply_public(Message::ScriptHostResult {
                request_id: route.request_id,
                status: status.into(),
                execution_id,
                error,
            });
        }
    }

    fn script_icon_snapshot(&self) -> Option<lesportal_ui::ScriptIconSnapshot> {
        let package = self.state.packages.iter().find(|p| {
            p.manifest.plugin_id == SCRIPT_PLUGIN && p.enabled && p.manifest.supports_script_icons()
        })?;
        let styled = package.manifest.supports_script_icon_style();
        let mut parent = lesportal_ui::IconAppearance::default();
        let icons = self
            .state
            .icons
            .iter()
            .filter_map(|(target, icon)| {
                if target.plugin != SCRIPT_PLUGIN || target.action != SCRIPT_RUN {
                    return None;
                }
                let Some(id) = &target.config else {
                    if styled {
                        parent = icon.manual();
                    }
                    return None;
                };
                // The plugin already has the source type. Keep this Host hint
                // out of before/after comparisons and out of 1.5.0's wire schema.
                let mut item = icon.clone();
                item.source_icon = None;
                if !styled {
                    item.style = Default::default();
                }
                (item != lesportal_ui::ScriptIcon::default()).then(|| (id.clone(), item))
            })
            .collect();
        Some(lesportal_ui::ScriptIconSnapshot {
            parent,
            icons,
            history: (*self.state.icon_history).clone(),
        })
    }

    pub(crate) fn push_script_icons(&self) {
        if let Some(session) = self.live.get(SCRIPT_PLUGIN)
            && session.inspect(SessionSnapshot::ready_for_calls)
            && let Some(snapshot) = self.script_icon_snapshot()
            && session.send_script_icons(snapshot, None).is_err()
        {
            crate::platform_log::record("SCRIPT_ICON_SNAPSHOT", None, None);
        }
    }

    fn sync_script_index(
        &mut self,
        catalog: &Catalog,
        items: &[ScriptCatalogItem],
        update: Option<crate::catalog::ScriptIconEdits>,
    ) -> Result<(), String> {
        let package = self
            .state
            .packages
            .iter_mut()
            .find(|p| p.manifest.plugin_id == SCRIPT_PLUGIN && p.enabled)
            .ok_or_else(|| {
                crate::platform_log::record("script_catalog_unavailable", None, None);
                "SCRIPT_CATALOG_UNAVAILABLE"
            })?;
        // A send already in progress finishes under its original revision. Once
        // the replacement index commits, queued requests for that revision lose
        // the permission, even if the plugin still has an old execution ID.
        let mut superseded = Vec::new();
        for (id, active) in &self.runtime.scripts.active {
            if let Some(grant) = &active.chord
                && !items.iter().any(|item| {
                    item.script_id == *id
                        && item.revision == grant.revision
                        && item.chord == Some(grant.chord)
                })
            {
                superseded.push(grant.current.lock().unwrap());
            }
        }
        let commit = catalog
            .sync_script_catalog(package, items, update)
            .map_err(|error| error.to_string())?;
        for mut valid in superseded {
            *valid = false;
        }
        let crate::catalog::ScriptCatalogCommit {
            configs,
            removed,
            icons,
            history,
        } = commit;
        configs.apply_to(package);
        self.state.forget_script_references(&removed);
        let named = |target: &TargetId| target.is_script() && target.config.is_some();
        if self
            .state
            .icons
            .iter()
            .filter(|(target, _)| named(target))
            .ne(icons.iter())
        {
            let current = Arc::make_mut(&mut self.state.icons);
            current.retain(|target, _| !named(target));
            current.extend(icons);
        }
        if let Some(history) = history
            && history != *self.state.icon_history
        {
            self.state.icon_history = Arc::new(history);
        }
        Ok(())
    }

    pub(super) fn advance_scripts(&mut self, catalog: &Catalog) -> bool {
        let editor_changed = self.advance_script_editor();
        self.runtime.scripts.active.retain(|_, active| {
            self.live
                .get(SCRIPT_PLUGIN)
                .is_some_and(|s| s.has_execution(&active.execution))
        });
        let stale = self
            .runtime
            .scripts
            .confirmation
            .as_ref()
            .filter(|p| {
                !self
                    .state
                    .activity
                    .prompt
                    .as_ref()
                    .is_some_and(|v| v.token == p.token)
                    || !self.script_manager_open(&p.runtime, &p.manager)
            })
            .map(|p| p.token.clone());
        let mut changed = stale.is_some() || editor_changed;
        if let Some(token) = stale {
            if self
                .state
                .activity
                .prompt
                .as_ref()
                .is_some_and(|p| p.token == token)
            {
                self.state.activity.prompt = None;
            }
            self.finish_script_confirmation(
                &token,
                &Err("SCRIPT_RUN_DISMISSED · 此次运行已取消。".into()),
            );
        }

        let Some(session) = self.live.get(SCRIPT_PLUGIN) else {
            return changed;
        };
        let requests = session.take_script_requests();
        if requests.is_empty() {
            return changed;
        }
        let runtime = session.runtime_id();
        for message in requests {
            if let Message::ScriptEditorSavedRun {
                owner,
                ticket,
                script_id,
                revision,
            } = &message
            {
                self.editor_saved_run(catalog, &runtime, owner, ticket, script_id, *revision);
                changed = true;
                continue;
            }
            let manager = match &message {
                Message::ScriptRunRequest {
                    management_execution_id,
                    ..
                } => Some(management_execution_id.clone()),
                _ => None,
            };
            let available = !self.state.activity.closing
                && self.state.runtime_discoverable(SCRIPT_PLUGIN)
                && !self.state.pending_uninstalls.contains_key(SCRIPT_PLUGIN)
                && self
                    .live
                    .get(SCRIPT_PLUGIN)
                    .is_some_and(|s| s.inspect(SessionSnapshot::ready_for_calls));
            let (request_id, result) = match message {
                Message::ScriptCatalogSync { request_id, items } => {
                    let update = self
                        .live
                        .get(SCRIPT_PLUGIN)
                        .map_or(Ok(None), |s| s.take_icon_update(&request_id));
                    let r = match update {
                        _ if !available => {
                            crate::platform_log::record("script_catalog_unavailable", None, None);
                            Err("SCRIPT_CATALOG_UNAVAILABLE".into())
                        }
                        Err(code) => {
                            crate::platform_log::record(
                                "script_history_base_unavailable",
                                None,
                                None,
                            );
                            Err(code.into())
                        }
                        Ok(update) => self
                            .sync_script_index(catalog, &items, update)
                            .map(|_| ("synced", None)),
                    };
                    (request_id, r)
                }
                Message::ScriptRunRequest {
                    request_id,
                    management_execution_id,
                    script_id,
                    revision,
                } => {
                    let r = if available
                        && self.script_manager_open(&runtime, &management_execution_id)
                    {
                        let target = TargetId {
                            plugin: SCRIPT_PLUGIN.into(),
                            action: SCRIPT_RUN.into(),
                            config: Some(script_id.clone()),
                        };
                        self.request_saved_script(catalog, target, revision)
                            .and_then(|receipt| match receipt {
                                PanelReceipt::ScriptSettings => {
                                    Err("SCRIPT_TARGET_REQUIRED".into())
                                }
                                PanelReceipt::Submitted(execution) => {
                                    Ok(("submitted", Some(execution)))
                                }
                                PanelReceipt::Confirmation(token) => {
                                    self.runtime.scripts.confirmation = Some(ScriptConfirmation {
                                        token,
                                        request_id: request_id.clone(),
                                        runtime: runtime.clone(),
                                        manager: management_execution_id,
                                    });
                                    Ok(("confirmation", None))
                                }
                            })
                    } else {
                        Err("SCRIPT_MANAGER_CLOSED · 原脚本管理窗口已关闭。".into())
                    };
                    (request_id, r)
                }
                _ => continue,
            };
            let (status, execution_id, error) = match result {
                Ok((status, id)) => (status, id, None),
                Err(error) => {
                    if manager.is_some() {
                        crate::platform_log::record_failure("submit_script", &error);
                    }
                    self.diagnostics
                        .host(SCRIPT_PLUGIN, "SCRIPT_REQUEST_FAILED");
                    ("failed", None, Some(error))
                }
            };
            if let Some(session) = self.live.get(SCRIPT_PLUGIN) {
                let reply = Message::ScriptHostResult {
                    request_id: request_id.clone(),
                    status: status.into(),
                    execution_id,
                    error,
                };
                if manager.is_none()
                    && available
                    && let Some(snapshot) = self.script_icon_snapshot()
                {
                    if let Err(error) = session.send_script_icons(snapshot, Some(reply)) {
                        // A failed transfer does not undo a committed index. Never
                        // acknowledge "synced" before the snapshot is delivered.
                        let step = if status == "synced" {
                            "script_catalog_committed_icon_delivery"
                        } else {
                            "script_catalog_rejected_icon_delivery"
                        };
                        crate::platform_log::record(step, None, error.raw_os_error());
                        session.reply_public(Message::ScriptHostResult {
                            request_id,
                            status: "failed".into(),
                            execution_id: None,
                            error: Some("SCRIPT_ICON_TRANSFER_FAILED".into()),
                        });
                    }
                } else {
                    session.reply_public(reply);
                }
            }
            changed = true;
        }
        changed
    }
}
