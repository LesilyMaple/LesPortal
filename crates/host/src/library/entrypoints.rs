use super::{Catalog, Library, LibraryState, TargetId};
use lesportal_protocol::{ActionDefinition, ActionEntrypoint};
use std::sync::Arc;

impl LibraryState {
    pub(crate) fn entrypoint_enabled(&self, target: &TargetId, entry: ActionEntrypoint) -> bool {
        self.packages
            .iter()
            .find(|p| p.manifest.plugin_id == target.plugin)
            .and_then(|p| {
                p.manifest
                    .actions
                    .iter()
                    .find(|a| a.action_id == target.action)
            })
            .is_some_and(|action| self.action_entrypoint_enabled(target, action, entry))
    }

    pub(crate) fn action_entrypoint_enabled(
        &self,
        target: &TargetId,
        action: &ActionDefinition,
        entry: ActionEntrypoint,
    ) -> bool {
        action.supports_entrypoint(entry)
            && !self
                .entrypoint_preferences
                .get(target)
                .is_some_and(|disabled| disabled.contains(entry.as_str()))
    }
}

impl Library {
    pub(super) fn require_target_write(&self, target: &TargetId) -> Result<(), String> {
        if self.state.activity.closing {
            return Err(lesportal_ui::zh!("invoke.quitting").into());
        }
        if !self.state.writable {
            return Err(lesportal_ui::zh!("host.shell.settingsReadOnly").into());
        }
        if self.state.pending_disables.contains(&target.plugin) {
            return Err(lesportal_ui::zh!("host.shell.settingsDuringDisable").into());
        }
        if self.state.upgrade_blocks(&target.plugin) {
            return Err(lesportal_ui::zh!("host.shell.settingsDuringUpgrade").into());
        }
        if self.state.pending_uninstalls.contains_key(&target.plugin) {
            return Err(lesportal_ui::zh!("host.shell.settingsDuringUninstall").into());
        }
        Ok(())
    }

    pub(super) fn set_entrypoint(
        &mut self,
        catalog: &Catalog,
        target: &TargetId,
        entry: ActionEntrypoint,
        enabled: bool,
        expected_contract: &str,
    ) -> Result<(), String> {
        self.require_target_write(target)?;
        let pkg = self
            .state
            .packages
            .iter()
            .find(|p| p.manifest.plugin_id == target.plugin)
            .ok_or(lesportal_ui::zh!("invoke.uninstalled"))?;
        let action = pkg
            .manifest
            .actions
            .iter()
            .find(|a| a.action_id == target.action)
            .ok_or(lesportal_ui::zh!("invoke.actionRemoved"))?;
        if super::panel::selection_contract(pkg, action) != expected_contract {
            return Err(lesportal_ui::zh!("invoke.replaced").into());
        }
        if let Some(id) = &target.config
            && !pkg
                .named_configs
                .iter()
                .any(|c| c.id == *id && c.action == target.action)
        {
            return Err(lesportal_ui::zh!("invoke.configRemoved").into());
        }
        if !action.supports_entrypoint(entry) {
            return Err("插件未声明支持此动作入口。".into());
        }
        catalog
            .save_entrypoint(pkg, target, entry, enabled)
            .map_err(|e| e.to_string())?;
        if self.state.action_entrypoint_enabled(target, action, entry) == enabled {
            return Ok(());
        }
        let preferences = Arc::make_mut(&mut self.state.entrypoint_preferences);
        if enabled {
            if let Some(disabled) = preferences.get_mut(target) {
                disabled.remove(entry.as_str());
                if disabled.is_empty() {
                    preferences.remove(target);
                }
            }
        } else {
            preferences
                .entry(target.clone())
                .or_default()
                .insert(entry.as_str().into());
        }
        Ok(())
    }
}
