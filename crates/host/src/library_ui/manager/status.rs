use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Availability {
    Available,
    Partial,
    Unavailable,
}

pub(in crate::library_ui) struct Summary {
    availability: Availability,
    session_state: Option<&'static str>,
    pub(in crate::library_ui) operation: Option<String>,
    pub(in crate::library_ui) attention: bool,
    note: Option<&'static str>,
}

impl Summary {
    pub(in crate::library_ui) fn availability_label(&self) -> &'static str {
        match self.availability {
            Availability::Available => zh!("manager.available"),
            Availability::Partial => zh!("manager.partial"),
            Availability::Unavailable => zh!("manager.unavailable"),
        }
    }

    pub(in crate::library_ui) fn availability_issue(&self) -> Option<&'static str> {
        (self.availability != Availability::Available).then(|| self.availability_label())
    }

    pub(in crate::library_ui) fn row_text(&self, enabled: bool) -> String {
        if let Some(operation) = &self.operation {
            return operation.clone();
        }
        let status = if !enabled {
            zh!("manager.disabled")
        } else if let Some(status) = self.session_state {
            status
        } else if let Some(issue) = self.availability_issue() {
            issue
        } else {
            zh!("detail.enabled")
        };
        self.note
            .map_or_else(|| status.into(), |note| format!("{status} · {note}"))
    }

    // The switch already communicates the user's choice. Reserve extra text
    // for changes in availability, background activity and operations.
    pub(super) fn show_status(&self, enabled: bool) -> bool {
        self.attention || self.operation.is_some() || (enabled && self.session_state.is_some())
    }
}

impl LibraryWindow {
    pub(in crate::library_ui) fn plugin_settings_status(&self, index: usize) -> String {
        let package = &self.state.packages[index];
        let id = &package.manifest.plugin_id;
        let summary = self.installed_summary(index);
        if let Some(operation) = summary.operation.as_deref() {
            if !self.state.pending_uninstalls.contains_key(id)
                && package.pending_uninstall.is_none()
                && let Some(upgrade) = self.state.upgrades.get(id)
                && !matches!(
                    upgrade.phase,
                    UpgradePhase::Completed | UpgradePhase::RolledBack
                )
            {
                return self.upgrade_phase_title(id, upgrade.phase).into();
            }
            return operation
                .strip_prefix(zh!("manager.disabled"))
                .and_then(|rest| rest.strip_prefix(" · "))
                .unwrap_or(operation)
                .to_owned();
        }
        if !package.enabled {
            return zh!("manager.disabled").into();
        }
        if let Some(status) = summary.session_state {
            return status.into();
        }
        if summary.availability == Availability::Available
            && let Some(note) = summary.note
        {
            return note.into();
        }
        summary.availability_label().into()
    }

    pub(in crate::library_ui) fn package_issues(&self, package: &InstalledPackage) -> Vec<String> {
        let id = &package.manifest.plugin_id;
        let session = self.state.sessions.get(id);
        let mut issues = Vec::new();
        let mut push = |reason: String| {
            let reason = crate::library::public_error("plugin_runtime", &reason);
            if !issues.contains(&reason) {
                issues.push(reason);
            }
        };
        if let Some(reason) = self.state.issues.get(id) {
            push(reason.clone());
        }
        if !package.unavailable_settings.is_empty() || !package.unavailable_configs.is_empty() {
            push(format!(
                zh!("detail.needsRepair"),
                settings = package.unavailable_settings.len(),
                configs = package.unavailable_configs.len(),
            ));
        }
        if let Some(SessionPhase::Failed(reason)) = session.map(|s| &s.phase) {
            push(reason.clone());
        }
        if let Some(reason) = self.state.dependency_issue(id) {
            push(reason);
        } else {
            for action in &package.manifest.actions {
                if let Some(reason) = self.state.action_dependency_issue(id, &action.action_id) {
                    push(reason);
                }
            }
        }
        if self.state.pending_uninstalls.contains_key(id)
            && let Some(ForceStopState::Failed(reason)) =
                session.and_then(|s| s.force_stop.as_ref())
        {
            push(reason.clone());
        }
        issues
    }

    // Indices refer to the current published package list, never the sorted
    // view. Detail dialogs own a separate snapshot and use manager_summary.
    pub(in crate::library_ui) fn installed_summary(&self, index: usize) -> &Summary {
        let packages = &self.state.packages;
        let summaries = self
            .manager
            .summaries
            .get_or_init(|| packages.iter().map(|_| OnceCell::new()).collect());
        summaries[index].get_or_init(|| self.manager_summary(&packages[index]))
    }

    pub(super) fn manager_attention(&self, index: usize) -> bool {
        let id = &self.state.packages[index].manifest.plugin_id;
        self.installed_summary(index).attention || self.state.official.update_error(id).is_some()
    }

    pub(super) fn manager_stop_pending(&self, package: &InstalledPackage) -> bool {
        let id = &package.manifest.plugin_id;
        package.pending_uninstall.is_some()
            || self.state.pending_disables.contains(id)
            || self.state.pending_uninstalls.contains_key(id)
    }

    pub(in crate::library_ui) fn manager_summary(&self, package: &InstalledPackage) -> Summary {
        let manifest = &package.manifest;
        let id = &manifest.plugin_id;
        let session = self.state.sessions.get(id);
        let phase = session.map(|s| &s.phase);
        let issue = self.state.issues.contains_key(id)
            || session.is_some_and(|s| {
                s.health.is_some()
                    || s.unresolved_process_alive
                    || matches!(s.force_stop, Some(ForceStopState::Failed(_)))
            });
        let repair_settings =
            !package.unavailable_settings.is_empty() || !package.unavailable_configs.is_empty();
        let whole_dependency = self.state.dependency_issue(id).is_some();
        let availability = if !self.state.runtime_discoverable(id) || whole_dependency {
            Availability::Unavailable
        } else if manifest.dependencies.is_empty() {
            Availability::Available
        } else {
            // Row status only distinguishes none, some and all. The details
            // page still enumerates every issue in package_issues.
            let mut blocked = manifest.actions.iter().map(|a| {
                self.state
                    .action_dependency_issue(id, &a.action_id)
                    .is_some()
            });
            match blocked.next() {
                Some(first) if blocked.any(|value| value != first) => Availability::Partial,
                Some(true) => Availability::Unavailable,
                Some(false) | None => Availability::Available,
            }
        };
        let session_state = match phase {
            Some(SessionPhase::Starting) => Some(zh!("manager.processStarting")),
            Some(SessionPhase::Handshaking { .. }) => Some(zh!("manager.starting")),
            Some(SessionPhase::Ready { .. })
                if availability == Availability::Available
                    && session.is_some_and(|s| s.background) =>
            {
                Some(zh!("manager.backgroundRunning"))
            }
            Some(SessionPhase::Failed(_)) => Some(zh!("manager.sessionFailed")),
            _ => None,
        };
        let upgrade = self.state.upgrades.get(id).map(|p| p.phase);
        let operation = if self.manager_stop_pending(package) {
            Some(self.package_status(package))
        } else {
            upgrade
                .filter(|p| !matches!(p, UpgradePhase::Completed | UpgradePhase::RolledBack))
                .map(|phase| self.upgrade_phase_title(id, phase).into())
        };
        // A disabled plugin, a session still connecting and a planned stop all
        // reject calls by design. Only unexpected unavailability needs action.
        let interrupted = (package.pending_uninstall.is_some()
            && !self.state.pending_uninstalls.contains_key(id))
            || upgrade == Some(UpgradePhase::RecoveryFailed);
        let unavailable = package.enabled
            && operation.is_none()
            && !matches!(
                phase,
                Some(SessionPhase::Starting | SessionPhase::Handshaking { .. })
            )
            && availability != Availability::Available;
        let note = if repair_settings {
            Some(zh!("manager.repairConfiguration"))
        } else if issue && (!package.enabled || !matches!(phase, Some(SessionPhase::Failed(_)))) {
            Some(zh!("manager.hostIssue"))
        } else if unavailable && (whole_dependency || availability == Availability::Partial) {
            Some(zh!("manager.dependencyIssue"))
        } else {
            None
        };
        Summary {
            availability,
            session_state,
            operation,
            attention: interrupted || unavailable || issue || repair_settings,
            note,
        }
    }
}
