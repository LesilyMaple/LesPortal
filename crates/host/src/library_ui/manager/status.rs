use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RowAction {
    Disable,
    Enable,
    Inspect,
    Details,
}

pub(in crate::library_ui) struct Summary {
    pub(in crate::library_ui) availability: &'static str,
    pub(in crate::library_ui) session_state: &'static str,
    pub(in crate::library_ui) operation: Option<String>,
    pub(super) action: RowAction,
    note: Option<&'static str>,
}

impl Summary {
    pub(super) fn row_text(&self, enabled: bool) -> String {
        let enabled_state = if enabled {
            zh!("detail.enabled")
        } else {
            zh!("manager.disabled")
        };
        let mut fields = Vec::new();
        if let Some(operation) = self.operation.as_deref() {
            // The lifecycle message may already name the state printed in the next field.
            let progress = operation
                .strip_prefix(enabled_state)
                .and_then(|rest| rest.strip_prefix(" · "))
                .unwrap_or(operation);
            fields.push(progress);
        }
        fields.push(enabled_state);
        if enabled || self.operation.is_some() {
            fields.extend([self.availability, self.session_state]);
        }
        fields.extend(self.note);
        fields.join(" · ")
    }
}

impl LibraryWindow {
    pub(in crate::library_ui) fn manager_summary(&self, package: &InstalledPackage) -> Summary {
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
        let (availability, availability_action) = if !self.state.runtime_discoverable(id)
            || whole_dependency
            || unavailable_actions > 0 && unavailable_actions == manifest.actions.len()
        {
            (zh!("manager.unavailable"), RowAction::Inspect)
        } else if unavailable_actions > 0 {
            (zh!("manager.partial"), RowAction::Inspect)
        } else {
            (zh!("manager.available"), RowAction::Disable)
        };
        let session_state = match phase {
            Some(SessionPhase::Starting) => zh!("manager.processStarting"),
            Some(SessionPhase::Handshaking { .. }) => zh!("manager.starting"),
            Some(SessionPhase::Ready { .. }) if session.is_some_and(|s| s.background) => {
                zh!("manager.backgroundRunning")
            }
            Some(SessionPhase::Ready { .. }) => zh!("manager.ready"),
            Some(SessionPhase::Failed(_)) => zh!("manager.sessionFailed"),
            Some(SessionPhase::Exited { .. }) => zh!("manager.exited"),
            None if self.state.pending_disables.contains(id) && issue => {
                zh!("manager.unknownSession")
            }
            None => zh!("manager.notLoaded"),
        };
        let upgrade = self.state.upgrades.get(id).map(|p| p.phase);
        let stopping = self.state.pending_disables.contains(id)
            || self.state.pending_uninstalls.contains_key(id);
        let interrupted =
            package.pending_uninstall.is_some() || upgrade == Some(UpgradePhase::RecoveryFailed);
        let (operation, action) = if interrupted {
            (Some(self.package_status(package)), RowAction::Inspect)
        } else if stopping || upgrade.is_some_and(UpgradePhase::blocks) {
            (Some(self.package_status(package)), RowAction::Details)
        } else if matches!(
            upgrade,
            Some(UpgradePhase::Inspecting | UpgradePhase::Preview)
        ) {
            (Some(zh!("manager.upgradeReview").into()), RowAction::Details)
        } else if !package.enabled {
            (None, RowAction::Enable)
        } else if matches!(
            phase,
            Some(SessionPhase::Starting | SessionPhase::Handshaking { .. })
        ) {
            (None, RowAction::Details)
        } else {
            (None, availability_action)
        };
        let note = if repair_settings {
            Some(zh!("manager.repairConfiguration"))
        } else if issue {
            Some(zh!("manager.hostIssue"))
        } else if dependencies && action != RowAction::Inspect {
            Some(zh!("manager.dependencyIssue"))
        } else {
            None
        };
        Summary {
            availability,
            session_state,
            operation,
            action: if note.is_some() {
                RowAction::Inspect
            } else {
                action
            },
            note,
        }
    }
}
