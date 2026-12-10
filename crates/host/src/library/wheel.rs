use super::*;
use crate::catalog::wheel::{WheelBinding, WheelLayout, WheelRevisionConflict};
use lesportal_protocol::ActionEntrypoint;

#[derive(Clone)]
pub(crate) struct WheelTrigger {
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
        if state.wheel.effective(&self.source, self.slot).0 != Some(&self.binding) {
            return Err("此槽位的生效绑定已改变，请重新唤起轮盘。".into());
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

pub(crate) enum WheelCommand {
    Save {
        draft: WheelLayout,
        reply: async_channel::Sender<Result<i64, String>>,
    },
    Submit {
        trigger: WheelTrigger,
        context: PanelContext,
        reply: async_channel::Sender<Result<PanelReceipt, String>>,
    },
}

impl PanelEntry {
    pub(crate) fn wheel_binding(&self) -> WheelBinding {
        let version = self.contract.split('@').next().unwrap_or(&self.contract);
        WheelBinding {
            target: self.target.clone(),
            contract: version.into(),
        }
    }
}

impl LibraryState {
    pub(crate) fn wheel_entry(&self, binding: &WheelBinding) -> Result<PanelEntry, String> {
        let target = &binding.target;
        let (pkg, action, input) = self.resolve_target(target)?;
        self.require_entrypoint(target, ActionEntrypoint::Wheel)?;
        if binding.contract.split('.').next() != action.contract_version.split('.').next() {
            return Err(format!(
                "原绑定的动作契约 {} 与当前版本 {} 不兼容。",
                binding.contract, action.contract_version
            ));
        }
        let title = target
            .config
            .as_ref()
            .and_then(|id| {
                pkg.named_configs
                    .iter()
                    .find(|c| c.action == target.action && &c.id == id)
            })
            .map(|c| c.name.as_str())
            .unwrap_or_else(|| pkg.manifest.action_title(action));
        Ok(self.panel_entry(pkg, action, target.clone(), title, input))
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
                    self.state.wheel_entry(binding).inspect_err(|_| {
                        log_save_failure(c, draft.revision, "resolve_binding", None);
                    })?;
                }
            }
        }
        draft.slots.retain(|_, slots| !slots.is_empty());
        draft.revision = c.save_wheel(&draft).map_err(|error| {
            if error.is::<WheelRevisionConflict>() {
                log_save_failure(c, draft.revision, "revision_conflict", None);
                // A different writer committed first. Publish the winning layout
                // so discarding the stale draft also reloads its actual baseline.
                match c.wheel_layout() {
                    Ok(latest) => self.state.wheel = Arc::new(latest),
                    Err(read_error) => {
                        log_save_failure(
                            c,
                            draft.revision,
                            "reload_layout",
                            Some(read_error.as_ref()),
                        );
                        return format!("{error} · {read_error}");
                    }
                }
            } else {
                log_save_failure(c, draft.revision, "write_layout", Some(error.as_ref()));
            }
            error.to_string()
        })?;
        let revision = draft.revision;
        self.state.wheel = Arc::new(draft);
        Ok(revision)
    }

    pub(super) fn wheel_command(
        &mut self,
        c: &Catalog,
        command: WheelCommand,
    ) -> Result<Option<String>, String> {
        match command {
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
                    trigger.resolve(&self.state).inspect_err(|_| {
                        if trigger.binding.target.is_script() {
                            self.diagnostics.host(
                                &trigger.binding.target.plugin,
                                "SCRIPT_WHEEL_TARGET_CHANGED",
                            );
                        } else {
                            self.diagnostics
                                .host(&trigger.binding.target.plugin, "WHEEL_TARGET_UNAVAILABLE");
                        }
                    })?;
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
