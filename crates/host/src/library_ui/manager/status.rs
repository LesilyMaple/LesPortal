use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RowAction {
    Disable,
    Enable,
    Inspect,
    Details,
}

pub(super) struct Summary {
    pub text: String,
    pub action: RowAction,
    pub attention: bool,
}

impl LibraryWindow {
    pub(in crate::library_ui) fn manager_status(&self, package: &InstalledPackage) -> String {
        self.manager_summary(package).text
    }

    pub(super) fn manager_summary(&self, package: &InstalledPackage) -> Summary {
        let manifest = &package.manifest;
        let id = &manifest.plugin_id;
        let session = self.state.sessions.get(id);
        let phase = session.map(|s| &s.phase);
        let issue = self.state.issues.contains_key(id);
        let repair_settings =
            !package.unavailable_settings.is_empty() || !package.unavailable_configs.is_empty();
        let whole_dependency = self.state.dependency_issue(id).is_some();
        let unavailable_actions = manifest
            .actions
            .iter()
            .filter(|a| {
                self.state
                    .action_dependency_issue(id, &a.action_id)
                    .is_some()
            })
            .count();
        let dependencies = whole_dependency || unavailable_actions > 0;
        let upgrade = self.state.upgrades.get(id).map(|p| p.phase);
        let stopping = self.state.pending_disables.contains(id)
            || self.state.pending_uninstalls.contains_key(id);
        let interrupted =
            package.pending_uninstall.is_some() || upgrade == Some(UpgradePhase::RecoveryFailed);
        let (text, action) = if interrupted {
            (self.package_status(package), RowAction::Inspect)
        } else if stopping || upgrade.is_some_and(UpgradePhase::blocks) {
            (
                self.package_status(package),
                if issue {
                    RowAction::Inspect
                } else {
                    RowAction::Details
                },
            )
        } else if matches!(
            upgrade,
            Some(UpgradePhase::Inspecting | UpgradePhase::Preview)
        ) {
            (zh!("manager.upgradeReview").into(), RowAction::Details)
        } else if !package.enabled {
            (zh!("manager.disabled").into(), RowAction::Enable)
        } else if matches!(
            phase,
            Some(SessionPhase::Starting | SessionPhase::Handshaking { .. })
        ) {
            (zh!("manager.starting").into(), RowAction::Details)
        } else if !self.state.runtime_discoverable(id)
            || whole_dependency
            || unavailable_actions > 0 && unavailable_actions == manifest.actions.len()
        {
            (zh!("manager.unavailable").into(), RowAction::Inspect)
        } else if unavailable_actions > 0 {
            (zh!("manager.partial").into(), RowAction::Inspect)
        } else {
            let status = if session.is_some_and(|s| s.background) {
                zh!("manager.backgroundRunning")
            } else if manifest
                .runtime
                .as_ref()
                .is_some_and(|r| r.mode == "onDemand")
            {
                zh!("manager.onDemand")
            } else {
                zh!("manager.available")
            };
            (
                status.into(),
                if issue {
                    RowAction::Inspect
                } else {
                    RowAction::Disable
                },
            )
        };
        Summary {
            text,
            action,
            attention: interrupted
                || issue
                || repair_settings
                || dependencies
                || action == RowAction::Inspect,
        }
    }
}
