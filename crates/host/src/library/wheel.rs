use super::*;
use crate::catalog::wheel::{WheelBinding, WheelLayout, WheelRevisionConflict, WheelSlotChange};
use lesportal_protocol::ActionEntrypoint;

#[derive(Clone)]
pub(crate) struct WheelTrigger {
    pub wheel_revision: i64,
    pub source: String,
    pub slot: u8,
    pub binding: WheelBinding,
    /// Pin both the original installation and the action shown in this gesture.
    pub contract: String,
}

impl WheelTrigger {
    pub(super) fn resolve<'a>(
        &self,
        state: &'a LibraryState,
    ) -> Result<
        (
            &'a InstalledPackage,
            &'a lesportal_protocol::ActionDefinition,
            &'a Value,
        ),
        String,
    > {
        if self.wheel_revision != state.wheel.revision
            || state.wheel.effective(&self.source, self.slot).0 != Some(&self.binding)
        {
            return Err("轮盘场景或槽位的生效绑定已改变，请重新唤起轮盘。".into());
        }
        let (pkg, action, input) = state.resolve_target(&self.binding.target)?;
        state.require_entrypoint(&self.binding.target, ActionEntrypoint::Wheel)?;
        if super::panel::invocation_contract(
            pkg,
            action,
            self.binding.target.config.is_some(),
            input,
        ) != self.contract
            || self.binding.contract.split('.').next() != action.contract_version.split('.').next()
        {
            if self.binding.target.is_script() {
                return Err("SCRIPT_VERSION_CHANGED · 脚本入口已更新，请重新唤起轮盘。".into());
            }
            return Err(lesportal_ui::zh!("invoke.replaced").into());
        }
        Ok((pkg, action, input))
    }
}

pub(crate) enum WheelSlotEdit {
    Editor(u8),
    Drag([u8; 2]),
}

pub(crate) enum WheelCommand {
    Save {
        draft: WheelLayout,
        reply: async_channel::Sender<Result<i64, String>>,
    },
    SaveSlots {
        base: Arc<WheelLayout>,
        source: String,
        edit: WheelSlotEdit,
        changes: Vec<WheelSlotChange>,
        reply: async_channel::Sender<Result<i64, String>>,
    },
    Submit {
        trigger: WheelTrigger,
        context: PanelContext,
        reply: async_channel::Sender<Result<PanelReceipt, String>>,
    },
}

impl PanelEntry {
    fn wheel_contract(&self) -> &str {
        self.contract.split('@').next().unwrap_or(&self.contract)
    }

    pub(crate) fn wheel_binding(&self) -> WheelBinding {
        WheelBinding {
            target: self.target.clone(),
            contract: self.wheel_contract().into(),
        }
    }

    pub(crate) fn matches_wheel_binding(&self, binding: &WheelBinding) -> bool {
        self.target == binding.target && self.wheel_contract() == binding.contract
    }
}

impl LibraryState {
    // The directory and wheel preview also display broken bindings. Their titles
    // can come from a retained package that is absent from the launcher index.
    pub(crate) fn wheel_entries_changed(&self, prev: &Self) -> bool {
        !Arc::ptr_eq(&self.wheel, &prev.wheel)
            || self.panel_index_changed(prev)
            || self.retained_titles_changed(prev)
    }

    pub(crate) fn retained_titles_changed(&self, prev: &Self) -> bool {
        self.retained.len() != prev.retained.len()
            || self.retained.iter().zip(&prev.retained).any(|(p, old)| {
                p.manifest.plugin_id != old.manifest.plugin_id
                    || p.content_hash != old.content_hash
                    || !Arc::ptr_eq(&p.named_configs, &old.named_configs)
            })
    }

    pub(crate) fn unavailable_target_title(&self, target: &TargetId) -> String {
        let pkg = self
            .packages
            .iter()
            .chain(&self.retained)
            .find(|p| p.manifest.plugin_id == target.plugin);
        let action = pkg
            .and_then(|p| {
                p.manifest
                    .actions
                    .iter()
                    .find(|a| a.action_id == target.action)
                    .map(|a| p.manifest.action_title(a))
            })
            .unwrap_or(&target.action);
        let Some(config_id) = target.config.as_deref() else {
            return action.into();
        };
        let config = pkg
            .and_then(|p| {
                p.named_configs
                    .iter()
                    .find(|c| c.id == config_id && c.action == target.action)
            })
            .map(|c| c.name.as_str())
            .unwrap_or(config_id);
        format!(lesportal_ui::zh!("wheel.actionConfig"), action, config)
    }

    pub(crate) fn wheel_target(
        &self,
        binding: &WheelBinding,
    ) -> Result<super::panel::ResolvedTarget<'_>, String> {
        let resolved = self.resolve_target_details(&binding.target)?;
        self.require_entrypoint(&binding.target, ActionEntrypoint::Wheel)?;
        let version = &resolved.action.contract_version;
        if binding.contract.split('.').next() != version.split('.').next() {
            return Err(format!(
                "原绑定的动作契约 {} 与当前版本 {} 不兼容。",
                binding.contract, version
            ));
        }
        Ok(resolved)
    }

    pub(crate) fn wheel_entry(&self, binding: &WheelBinding) -> Result<PanelEntry, String> {
        let resolved = self.wheel_target(binding)?;
        Ok(self.panel_entry(
            resolved.package,
            resolved.action,
            binding.target.clone(),
            resolved.title(),
            resolved.input,
        ))
    }
}

impl Library {
    fn save_wheel_layout(&mut self, c: &Catalog, mut draft: WheelLayout) -> Result<i64, String> {
        if self.state.activity.closing {
            return Err(lesportal_ui::zh!("invoke.quitting").into());
        }
        // 允许原位保留已失效的绑定，使其他槽位可以独立修改。
        for (source, slots) in &draft.slots {
            for (&slot, binding) in slots {
                if let Some(binding) = binding
                    && self
                        .state
                        .wheel
                        .slots
                        .get(source)
                        .and_then(|s| s.get(&slot))
                        .and_then(Option::as_ref)
                        != Some(binding)
                {
                    self.state.wheel_target(binding).inspect_err(|_| {
                        log_save_failure(c, draft.revision, "resolve_binding", None);
                    })?;
                }
            }
        }
        draft.slots.retain(|_, slots| !slots.is_empty());
        draft.revision = c
            .save_wheel(&draft)
            .map_err(|error| self.wheel_save_error(c, draft.revision, error))?;
        let revision = draft.revision;
        self.state.wheel = Arc::new(draft);
        Ok(revision)
    }

    fn save_wheel_slots(
        &mut self,
        c: &Catalog,
        base: &WheelLayout,
        source: &str,
        edit: WheelSlotEdit,
        changes: &[WheelSlotChange],
    ) -> Result<i64, String> {
        if self.state.activity.closing {
            return Err(lesportal_ui::zh!("invoke.quitting").into());
        }
        for change in changes {
            if let Some(value) = &change.value
                && base
                    .slots
                    .get(source)
                    .and_then(|slots| slots.get(&change.slot))
                    .and_then(Option::as_ref)
                    != Some(&value.binding)
            {
                self.state.wheel_target(&value.binding).inspect_err(|_| {
                    log_save_failure(c, base.revision, "resolve_binding", None);
                })?;
            }
        }
        // A drag-copy changes just the destination, but must still check both
        // slots and must never count as a new icon selection.
        let checked: &[u8] = match &edit {
            WheelSlotEdit::Editor(slot) => std::slice::from_ref(slot),
            WheelSlotEdit::Drag(pair) => pair,
        };
        let mut history = None;
        if let WheelSlotEdit::Editor(slot) = &edit
            && let [change] = changes
            && change.slot == *slot
            && let Some(crate::catalog::wheel::WheelIcon::Builtin(id)) = change
                .value
                .as_ref()
                .and_then(|v| v.appearance.icon.as_ref())
            && base
                .effective_slot(source, change.slot)
                .and_then(|v| v.appearance.icon)
                != change
                    .value
                    .as_ref()
                    .and_then(|v| v.appearance.icon.clone())
        {
            let mut next = self.state.icon_history.as_ref().clone();
            next.remember(&lesportal_ui::IconChoice::Builtin(id.clone()));
            if next != *self.state.icon_history {
                history = Some(next);
            }
        }
        let saved = c
            .save_wheel_slots_with_history(base, source, checked, changes, history.as_ref())
            .map_err(|error| self.wheel_save_error(c, base.revision, error))?;
        let revision = saved.revision;
        self.state.wheel = Arc::new(saved);
        if let Some(history) = history {
            self.state.icon_history = Arc::new(history);
            self.push_script_icons();
        }
        Ok(revision)
    }

    fn wheel_save_error(
        &mut self,
        c: &Catalog,
        revision: i64,
        error: Box<dyn std::error::Error + Send + Sync>,
    ) -> String {
        if error.is::<WheelRevisionConflict>() {
            log_save_failure(c, revision, "revision_conflict", None);
            // A different writer committed first. Publish the winning layout
            // so discarding the stale draft also reloads its actual baseline.
            match c.wheel_layout() {
                Ok(latest) => self.state.wheel = Arc::new(latest),
                Err(read_error) => {
                    log_save_failure(c, revision, "reload_layout", Some(read_error.as_ref()));
                    return format!("{error} · {read_error}");
                }
            }
        } else {
            log_save_failure(c, revision, "write_layout", Some(error.as_ref()));
        }
        error.to_string()
    }

    pub(super) fn wheel_command(
        &mut self,
        c: &Catalog,
        command: WheelCommand,
    ) -> Result<Option<String>, String> {
        match command {
            WheelCommand::SaveSlots {
                base,
                source,
                edit,
                changes,
                reply,
            } => {
                let result = self.save_wheel_slots(c, &base, &source, edit, &changes);
                let _ = reply.try_send(result.clone());
                result.map(|_| None)
            }
            WheelCommand::Save { draft, reply } => {
                let result = self.save_wheel_layout(c, draft);
                let _ = reply.try_send(result.clone());
                result.map(|_| Some("已保存轮盘布局。".into()))
            }
            WheelCommand::Submit {
                trigger,
                context,
                reply,
            } => {
                let result = (|| {
                    trigger
                        .resolve(&self.state)
                        .inspect_err(|_| {
                            if trigger.binding.target.is_script() {
                                self.diagnostics.host(
                                    &trigger.binding.target.plugin,
                                    "SCRIPT_WHEEL_TARGET_CHANGED",
                                );
                            } else {
                                self.diagnostics.host(
                                    &trigger.binding.target.plugin,
                                    "WHEEL_TARGET_UNAVAILABLE",
                                );
                            }
                        })
                        .map_err(|reason| format!("WHEEL_TARGET_CHANGED · {reason}"))?;
                    if let Some(reason) = context.unavailable.as_deref() {
                        // Optional inputs can open the plugin successfully even
                        // when capture failed. Record only a fixed stage code.
                        use lesportal_ui::zh;
                        let step = match reason {
                            zh!("context.selectionUnverified") => "wheel_selection_unverified",
                            zh!("context.changedBefore") | zh!("context.changedDuring") => {
                                "wheel_selection_changed"
                            }
                            zh!("context.timedOut") | zh!("context.expired") => {
                                "wheel_selection_timeout"
                            }
                            zh!("context.inaccessible") => "wheel_selection_unsupported",
                            zh!("context.noSelection") | zh!("context.empty") => {
                                "wheel_selection_empty"
                            }
                            zh!("context.tooLong") => "wheel_selection_limit",
                            zh!("context.leftApp") => "wheel_selection_process",
                            _ => "wheel_selection_unavailable",
                        };
                        crate::platform_log::record(step, None, None);
                    }
                    self.prepare_target(
                        c,
                        trigger.binding.target,
                        Some(&trigger.contract),
                        None,
                        context,
                        ActionEntrypoint::Wheel,
                    )
                })();
                let _ = reply.try_send(result.clone());
                result.map(|r| r.notice())
            }
        }
    }
}

fn log_save_failure(
    catalog: &Catalog,
    revision: i64,
    stage: &'static str,
    error: Option<&(dyn std::error::Error + 'static)>,
) {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let mut line = format!("time_unix_ms={stamp} revision={revision} stage={stage}");
    if let Some(rusqlite::Error::SqliteFailure(code, _)) =
        error.and_then(|e| e.downcast_ref::<rusqlite::Error>())
    {
        line.push_str(&format!(" sqlite_code={}", code.extended_code));
    }
    if let Some(code) = error
        .and_then(|e| e.downcast_ref::<io::Error>())
        .and_then(io::Error::raw_os_error)
    {
        line.push_str(&format!(" win32={code}"));
    }
    line.push('\n');
    if let Err(write_error) = crate::platform_log::append(
        catalog.platform_dir(),
        "wheel-config.log",
        "wheel-config.log.1",
        b"LesPortal wheel configuration diagnostics v1\n",
        &line,
    ) {
        host_log(format_args!(
            "event=wheel_config_diagnostic_write_failed stage={stage} code={:?}",
            write_error.raw_os_error()
        ));
    }
}
