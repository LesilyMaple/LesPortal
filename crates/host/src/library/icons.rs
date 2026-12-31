use super::{Catalog, Library, TargetId};
use lesportal_ui::{IconAppearance, IconCatalog, IconChoice, ScriptIcon, zh};
use std::sync::Arc;

/// A set operation is safe to replay on a newer snapshot, including one
/// which already contains the edit. Keep the order of all other favorites.
#[derive(Clone)]
pub(crate) struct IconFavorite {
    pub id: String,
    pub enabled: bool,
}

impl IconFavorite {
    pub(crate) fn apply(&self, favorites: &mut Vec<String>) -> bool {
        match (self.enabled, favorites.iter().position(|id| id == &self.id)) {
            (true, None) => favorites.push(self.id.clone()),
            (false, Some(index)) => {
                favorites.remove(index);
            }
            _ => return false,
        }
        true
    }
}

impl Library {
    fn can_edit_icons(&self) -> Result<(), String> {
        if self.state.activity.closing {
            return Err(zh!("invoke.quitting").into());
        }
        if !self.state.writable {
            return Err(zh!("host.shell.settingsReadOnly").into());
        }
        Ok(())
    }

    pub(super) fn set_icon(
        &mut self,
        catalog: &Catalog,
        target: &TargetId,
        expected_contract: &str,
        previous: ScriptIcon,
        icon: IconAppearance,
    ) -> Result<(), String> {
        self.can_edit_icons()?;
        if self.state.pending_disables.contains(&target.plugin) {
            return Err(zh!("host.shell.settingsDuringDisable").into());
        }
        if self.state.upgrade_blocks(&target.plugin) {
            return Err(zh!("host.shell.settingsDuringUpgrade").into());
        }
        if self.state.pending_uninstalls.contains_key(&target.plugin) {
            return Err(zh!("host.shell.settingsDuringUninstall").into());
        }
        let package = self
            .state
            .packages
            .iter()
            .find(|p| p.manifest.plugin_id == target.plugin)
            .ok_or(zh!("invoke.uninstalled"))?;
        if package.action_contract(&target.action).as_deref() != Some(expected_contract) {
            return Err(zh!("invoke.replaced").into());
        }
        if let Some(id) = &target.config
            && !package
                .named_configs
                .iter()
                .any(|cfg| cfg.id == *id && cfg.action == target.action)
        {
            return Err(zh!("invoke.configRemoved").into());
        }
        if let IconChoice::Builtin(id) = &icon.choice
            && !IconCatalog::contains(id)
        {
            return Err(zh!("host.icons.changed").into());
        }
        let mut after = previous.clone();
        after.apply_appearance(&icon);
        let mut recent = None;
        if after.choice != previous.choice && matches!(after.choice, IconChoice::Builtin(_)) {
            let mut history = self.state.icon_history.as_ref().clone();
            history.remember(&after.choice);
            if history != *self.state.icon_history {
                recent = Some(history);
            }
        }
        catalog
            .save_action_icon(package, target, &previous, &after, recent.as_ref())
            .inspect_err(|error| {
                crate::platform_log::catalog_failure("action_icon_save", error.as_ref())
            })
            .map_err(|e| e.to_string())?;
        let icons = Arc::make_mut(&mut self.state.icons);
        if after == ScriptIcon::default() {
            icons.remove(target);
        } else {
            icons.insert(target.clone(), after);
        }
        if let Some(history) = recent {
            self.publish_icon_history(history);
        } else if target.is_script() {
            // The parent or a named script can change even when history is identical.
            self.push_script_icons();
        }
        Ok(())
    }

    fn publish_icon_history(&mut self, history: lesportal_ui::IconHistory) {
        if *self.state.icon_history != history {
            self.state.icon_history = Arc::new(history);
        }
        self.push_script_icons();
    }

    pub(super) fn set_icon_favorite(
        &mut self,
        catalog: &Catalog,
        edit: IconFavorite,
    ) -> Result<(), String> {
        self.can_edit_icons()
            .inspect_err(|_| crate::platform_log::record("icon_favorite_blocked", None, None))?;
        if !IconCatalog::contains(&edit.id) {
            crate::platform_log::record("icon_favorite_invalid", None, None);
            return Err(zh!("host.icons.changed").into());
        }
        let mut history = self.state.icon_history.as_ref().clone();
        if !edit.apply(&mut history.favorites) {
            return Ok(());
        }
        catalog
            .save_icon_history(&history)
            .inspect_err(|error| {
                crate::platform_log::catalog_failure("icon_favorite_save", error.as_ref())
            })
            .map_err(|e| e.to_string())?;
        self.publish_icon_history(history);
        Ok(())
    }
}
