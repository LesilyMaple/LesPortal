use crate::catalog::wheel::{WheelBinding, WheelLayout};
use crate::library::{LibraryState, PanelEntry};
use lesportal_ui::zh;

pub(in crate::library_ui) const RINGS: [&str; 3] = [
    zh!("wheel.inner"),
    zh!("wheel.outer"),
    zh!("wheel.overview.extension"),
];
pub(in crate::library_ui) const DIRECTIONS: [&str; 8] = [
    zh!("wheel.up"),
    zh!("wheel.upRight"),
    zh!("wheel.right"),
    zh!("wheel.downRight"),
    zh!("wheel.down"),
    zh!("wheel.downLeft"),
    zh!("wheel.left"),
    zh!("wheel.upLeft"),
];

pub(in crate::library_ui) fn position(slot: u8) -> String {
    format!(
        zh!("wheel.position"),
        RINGS[(slot / 8) as usize],
        slot % 8 + 1,
        DIRECTIONS[(slot % 8) as usize]
    )
}
pub(in crate::library_ui) fn scope_name(scope: &str) -> &str {
    if scope.is_empty() {
        zh!("wheel.scopeGlobal")
    } else {
        scope
    }
}
pub(in crate::library_ui) fn entry_title(e: &PanelEntry) -> String {
    if e.target.config.is_some() {
        format!(zh!("wheel.actionConfig"), e.action_title, e.title)
    } else {
        e.action_title.clone()
    }
}

pub(in crate::library_ui) fn unavailable_title(
    state: &LibraryState,
    binding: &WheelBinding,
) -> String {
    let target = &binding.target;
    let pkg = state
        .packages
        .iter()
        .chain(&state.retained)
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
    format!(zh!("wheel.actionConfig"), action, config)
}

pub(in crate::library_ui) struct SlotInfo {
    pub slot: u8,
    pub title: String,
    pub origin: &'static str,
    pub local: bool,
    pub binding: Option<WheelBinding>,
    pub unavailable: Option<String>,
    pub(super) short_title: String,
}

pub(in crate::library_ui) fn describe_slots(
    state: &LibraryState,
    layout: &WheelLayout,
    scope: &str,
) -> Vec<SlotInfo> {
    (0..24)
        .map(|slot| describe_slot(state, layout, scope, slot))
        .collect()
}

pub(in crate::library_ui) fn describe_slot(
    state: &LibraryState,
    layout: &WheelLayout,
    scope: &str,
    slot: u8,
) -> SlotInfo {
    let (binding, local) = layout.effective(scope, slot);
    let origin = if scope.is_empty() {
        zh!("wheel.scopeGlobal")
    } else if local {
        zh!("wheel.scopeLocal")
    } else {
        zh!("wheel.scopeInherited")
    };
    let (title, short_title, unavailable) = match binding {
        Some(b) => match state.wheel_entry(b) {
            Ok(entry) => (entry_title(&entry), entry.title, None),
            Err(reason) => {
                let title = unavailable_title(state, b);
                (title.clone(), title, Some(reason))
            }
        },
        None => {
            let title = if local {
                zh!("wheel.appEmpty")
            } else {
                zh!("wheel.unbound")
            };
            (title.to_owned(), String::new(), None)
        }
    };
    // Titles supplied by plugins often start with a plugin name followed by a full-width colon.
    let short_title = short_title
        .split_once('：')
        .map(|(_, suffix)| suffix.trim())
        .filter(|suffix| !suffix.is_empty())
        .unwrap_or(&short_title)
        .to_owned();
    SlotInfo {
        slot,
        title,
        origin,
        local,
        binding: binding.cloned(),
        unavailable,
        short_title,
    }
}
