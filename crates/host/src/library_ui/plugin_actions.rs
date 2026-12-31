use super::*;
use crate::{
    catalog::activity::Binding,
    library::{PanelCommand, TargetId},
};
use lesportal_protocol::ActionEntrypoint;
use lesportal_ui::zh;
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TargetField {
    Favorite,
    Entrypoint(ActionEntrypoint),
    Binding,
    DeleteConfig,
}

#[derive(Default)]
pub(super) struct TargetEdits {
    last_request: u64,
    fields: Vec<TargetEdit>,
}

struct TargetEdit {
    target: TargetId,
    field: TargetField,
    state: EditState,
}

enum EditState {
    Saving {
        request: u64,
        reply: async_channel::Receiver<Result<(), String>>,
    },
    Failed(String),
}

impl TargetEdits {
    pub(super) fn deleting(&self, target: &TargetId) -> bool {
        self.saving(target, TargetField::DeleteConfig)
    }

    pub(super) fn saving_target(&self, target: &TargetId) -> bool {
        self.fields
            .iter()
            .any(|edit| &edit.target == target && matches!(edit.state, EditState::Saving { .. }))
    }

    pub(super) fn next_request(&mut self) -> u64 {
        self.last_request += 1;
        self.last_request
    }

    fn state(&self, target: &TargetId, field: TargetField) -> Option<&EditState> {
        self.fields
            .iter()
            .find(|edit| &edit.target == target && edit.field == field)
            .map(|edit| &edit.state)
    }

    pub(super) fn saving(&self, target: &TargetId, field: TargetField) -> bool {
        matches!(self.state(target, field), Some(EditState::Saving { .. }))
    }

    fn clear_error(&mut self, target: &TargetId, field: TargetField) {
        self.fields.retain(|edit| {
            &edit.target != target
                || edit.field != field
                || matches!(edit.state, EditState::Saving { .. })
        });
    }

    pub(super) fn reset(&mut self) {
        self.fields
            .retain(|edit| matches!(edit.state, EditState::Saving { .. }));
    }

    pub(super) fn settle(&mut self, acknowledged: u64) {
        // A reply may already be queued while the UI is applying an older
        // snapshot. Only consume it alongside data that includes this write.
        let mut deleted = Vec::new();
        self.fields.retain_mut(|edit| {
            let EditState::Saving { request, reply } = &edit.state else {
                return true;
            };
            if *request > acknowledged {
                return true;
            }
            match reply.try_recv() {
                Ok(Ok(())) => {
                    if edit.field == TargetField::DeleteConfig {
                        deleted.push(edit.target.clone());
                    }
                    return false;
                }
                Ok(Err(reason)) => edit.state = EditState::Failed(reason),
                Err(_) => edit.state = EditState::Failed(zh!("palette.noReply").into()),
            }
            true
        });
        // A later legacy save can reuse the same target ID.
        if !deleted.is_empty() {
            self.fields.retain(|edit| {
                matches!(edit.state, EditState::Saving { .. }) || !deleted.contains(&edit.target)
            });
        }
    }

    pub(super) fn service_ended(&mut self) -> bool {
        let mut changed = false;
        for edit in &mut self.fields {
            if matches!(edit.state, EditState::Saving { .. }) {
                edit.state = EditState::Failed(zh!("library.serviceEnded").into());
                changed = true;
            }
        }
        changed
    }
}

pub(super) fn shortcut_failure<'a>(state: &'a LibraryState, plugin: &str) -> Option<&'a str> {
    if let Some(reason) = state.issues.get(plugin) {
        return Some(reason);
    }
    match &state.sessions.get(plugin)?.phase {
        SessionPhase::Failed(reason) => Some(reason),
        _ => None,
    }
}

impl LibraryWindow {
    pub(super) fn registered_action_keys(&self) -> BTreeSet<String> {
        self.desktop
            .as_ref()
            .map(|desktop| desktop.registered_keys())
            .unwrap_or_default()
    }

    pub(super) fn shortcut_action_issue(
        &self,
        package: &InstalledPackage,
        action: &lesportal_protocol::ActionDefinition,
        ready: bool,
        named: bool,
    ) -> Option<String> {
        let plugin = &package.manifest.plugin_id;
        if !package.enabled {
            return Some(zh!("detail.disabled").into());
        }
        if let Some(reason) = self
            .state
            .action_dependency_issue(plugin, &action.action_id)
        {
            return Some(crate::library::public_error("plugin_runtime", &reason));
        }
        if !ready {
            return Some(match shortcut_failure(&self.state, plugin) {
                Some(reason) => crate::library::public_error("plugin_runtime", reason),
                None => zh!("manager.unavailable").into(),
            });
        }
        (!TargetId::is_script_settings(plugin, &action.action_id, named)
            && self.state.activity.risk_policy(package, action) == "deny")
            .then(|| zh!("detail.actionDenied").into())
    }

    pub(super) fn target_edit_blocked(&self, package: Option<&InstalledPackage>) -> bool {
        !self.state.writable
            || package.is_some_and(|p| self.settings_blocked_reason(p).is_some())
            || self.state.activity.closing
            || (self.pending.is_some() && self.pending_page != Some(ShellPage::Catalog))
    }

    pub(super) fn target_edit_error(&self, target: &TargetId, field: TargetField) -> Option<&str> {
        match self.target_edits.state(target, field) {
            Some(EditState::Failed(reason)) => Some(reason),
            _ => None,
        }
    }

    pub(super) fn shortcut_registration(
        &self,
        bound: &Binding,
        registered: &BTreeSet<String>,
    ) -> (&'static str, Option<&str>) {
        if self
            .desktop
            .as_ref()
            .is_some_and(|d| d.key_paused(&bound.key))
        {
            return (zh!("desktop.pausedByApp"), None);
        }
        if registered.contains(&bound.key) && self.state.binding_input(bound).is_some() {
            return (zh!("desktop.registered"), None);
        }
        let error = self.key_errors.iter().find(|reason| {
            reason
                .strip_prefix(&bound.key)
                .is_some_and(|suffix| suffix.starts_with(' '))
        });
        (zh!("desktop.unregistered"), error.map(String::as_str))
    }

    pub(super) fn save_target_edit(
        &mut self,
        target: TargetId,
        field: TargetField,
        command: impl FnOnce(async_channel::Sender<Result<(), String>>) -> PanelCommand,
        cx: &mut Context<Self>,
    ) {
        let edits = &mut self.target_edits;
        if edits.saving(&target, field)
            || edits.deleting(&target)
            || (field == TargetField::DeleteConfig && edits.saving_target(&target))
        {
            return;
        }
        edits.clear_error(&target, field);
        let request = edits.next_request();
        let (send, reply) = async_channel::bounded(1);
        let state = if self
            .commands
            .send(Command::FromCatalog(request, command(send)))
            .is_ok()
        {
            // The normal library snapshot is the only refresh for this save.
            EditState::Saving { request, reply }
        } else {
            cx.notify();
            EditState::Failed(zh!("library.serviceEnded").into())
        };
        edits.fields.push(TargetEdit {
            target,
            field,
            state,
        });
    }
}
