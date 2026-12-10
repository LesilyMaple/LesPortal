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
            let snap = s.snapshot();
            snap.runtime_id == runtime
                && snap.ready_for_calls()
                && snap.executions.iter().any(|e| {
                    e.id == manager
                        && e.action_id == SCRIPT_MANAGE
                        && e.state == ExecutionState::Running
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
            && session.snapshot().runtime_id == route.runtime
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

    fn sync_script_index(
        &mut self,
        catalog: &Catalog,
        items: &[ScriptCatalogItem],
        request_id: &str,
    ) -> Result<(), String> {
        let package = self
            .state
            .packages
            .iter()
            .find(|p| p.manifest.plugin_id == SCRIPT_PLUGIN && p.enabled)
            .ok_or("SCRIPT_CATALOG_UNAVAILABLE")?;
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
        catalog.sync_script_configs(package, items).map_err(|error| {
            let os_code = error.downcast_ref::<io::Error>().and_then(io::Error::raw_os_error);
            let sqlite = error.downcast_ref::<rusqlite::Error>().and_then(|e| e.sqlite_error())
                .map(|e| e.extended_code);
            host_log(format_args!("event=script_catalog_failed request_id={request_id} step=sync_index system_code={os_code:?} sqlite_code={sqlite:?}"));
            error.to_string()
        })?;
        for mut valid in superseded {
            *valid = false;
        }
        // Publish the same committed snapshot to the three existing trigger surfaces.
        let packages = catalog.list()?;
        let favorites = catalog.favorites().map_err(|e| e.to_string())?;
        let entrypoints = catalog.entrypoint_preferences().map_err(|e| e.to_string())?;
        let bindings = catalog.bindings().map_err(|e| e.to_string())?;
        self.state.packages = packages;
        self.state.favorites = Arc::new(favorites);
        self.state.entrypoint_preferences = Arc::new(entrypoints);
        self.state.activity.set_bindings(bindings);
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
        let runtime = session.snapshot().runtime_id;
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
                    .is_some_and(|s| s.snapshot().ready_for_calls());
            let (request_id, result) = match message {
                Message::ScriptCatalogSync { request_id, items } => {
                    let r = if available {
                        self.sync_script_index(catalog, &items, &request_id)
                            .map(|_| ("synced", None))
                    } else {
                        Err("SCRIPT_CATALOG_UNAVAILABLE".into())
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
                    let step = if manager.is_some() {
                        "submit_script"
                    } else {
                        "publish_catalog"
                    };
                    let code = error
                        .split_whitespace()
                        .next()
                        .filter(|s| {
                            s.len() <= 64 && s.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
                        })
                        .unwrap_or("SCRIPT_REQUEST_FAILED");
                    host_log(format_args!(
                        "event=script_request_failed request_id={request_id} management_execution_id={manager:?} step={step} code={code}"
                    ));
                    self.diagnostics
                        .host(SCRIPT_PLUGIN, "SCRIPT_REQUEST_FAILED");
                    ("failed", None, Some(error))
                }
            };
            if let Some(session) = self.live.get(SCRIPT_PLUGIN) {
                session.reply_public(Message::ScriptHostResult {
                    request_id,
                    status: status.into(),
                    execution_id,
                    error,
                });
            }
            changed = true;
        }
        changed
    }
}
