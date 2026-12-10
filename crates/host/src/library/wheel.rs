use super::*;
use crate::catalog::wheel::{WheelBinding, WheelLayout};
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
                    self.state.wheel_entry(binding)?;
                }
            }
        }
        draft.slots.retain(|_, slots| !slots.is_empty());
        draft.revision = c.save_wheel(&draft).map_err(|e| e.to_string())?;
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
