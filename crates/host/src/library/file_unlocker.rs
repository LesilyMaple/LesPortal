//! The inspector is read-only at launch. Its optional file operations must
//! use the plugin's actual policy, not the read-only action default.
use super::LibraryState;
use crate::{
    catalog::activity::RiskPolicy,
    desktop::{WindowTargets, foreground::Source},
};
use lesportal_protocol::ActionDefinition;
use serde_json::{Value, json};

pub(super) const PLUGIN: &str = "org.lesportal.file-unlocker";
pub(super) const ACTION: &str = "unlock.inspect";

pub(super) fn policy(state: &LibraryState) -> RiskPolicy {
    state
        .activity
        .prefs
        .get(PLUGIN)
        .map(|p| p.risk)
        .unwrap_or_default()
}

// The catalog matches content hash, identity and version. Use the same
// eligibility check when planning a capture and when delivering the paths.
pub(super) fn accepts_files(state: &LibraryState, plugin: &str, action: &ActionDefinition) -> bool {
    if plugin != PLUGIN || action.action_id != ACTION || !state.official.installed.contains(PLUGIN)
    {
        return false;
    }
    let fields = action.input.properties();
    action.contract_version == "1.0.0"
        && action.risk == "readOnly"
        && action.cancellation == "cooperative"
        && [
            ("files", "array"),
            ("riskPolicy", "string"),
            ("policyExecution", "string"),
        ]
        .into_iter()
        .all(|(name, kind)| {
            fields.get(name).is_some_and(|field| {
                field.type_name() == kind && field.contains_sensitive_value(&Value::Null)
            })
        })
}

pub(super) fn input(
    state: &LibraryState,
    action: &ActionDefinition,
    execution: &str,
    source: &Source,
    windows: &WindowTargets,
) -> Option<Value> {
    // Only the runtime's inspector branch supplies a foreground source. A
    // saved configuration or edited parameters cannot confer this grant.
    if !accepts_files(state, PLUGIN, action) {
        return None;
    }
    // An older inspector would immediately examine a single path. Never
    // pass copied candidates unless it supports the manual review flow.
    let copied = windows.copied_files();
    let confirm = copied
        && state.activity.desktop.selection_copy
        && action
            .input
            .properties()
            .get("confirmFiles")
            .is_some_and(|field| {
                field.type_name() == "boolean" && field.contains_sensitive_value(&Value::Null)
            });
    let mut value = json!({
        "files": if !copied || confirm {windows.selected_files(source)} else {Vec::new()},
        "riskPolicy": policy(state).as_str(),
        "policyExecution": execution,
    });
    if confirm {
        value["confirmFiles"] = Value::Bool(true);
    }
    Some(value)
}
