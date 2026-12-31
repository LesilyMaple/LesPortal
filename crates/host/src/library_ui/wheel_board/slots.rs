use crate::catalog::wheel::{WheelBinding, WheelLayout};
use crate::library::LibraryState;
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
pub(in crate::library_ui) fn entry_title(action: &str, config: Option<&str>) -> String {
    match config {
        Some(name) => format!(zh!("wheel.actionConfig"), action, name),
        None => action.to_owned(),
    }
}

pub(in crate::library_ui) fn unavailable_title(
    state: &LibraryState,
    binding: &WheelBinding,
) -> String {
    state.unavailable_target_title(&binding.target)
}

pub(in crate::library_ui) struct SlotInfo {
    pub slot: u8,
    pub title: String,
    pub origin: &'static str,
    pub icon: Option<lesportal_ui::IconAppearance>,
    pub bound: bool,
    pub unavailable: Option<String>,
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
    let (binding, local, appearance) = layout.effective_with_appearance(scope, slot);
    let origin = if scope.is_empty() {
        zh!("wheel.scopeGlobal")
    } else if local {
        zh!("wheel.scopeLocal")
    } else {
        zh!("wheel.scopeInherited")
    };
    let custom_title = appearance.and_then(|a| a.title.as_deref());
    let (title, unavailable) = match binding {
        Some(b) => match state.wheel_target(b) {
            Ok(entry) => (
                custom_title.unwrap_or_else(|| entry.title()).to_owned(),
                None,
            ),
            Err(reason) => (
                custom_title
                    .map(str::to_owned)
                    .unwrap_or_else(|| unavailable_title(state, b)),
                Some(reason),
            ),
        },
        None => (
            if local {
                zh!("wheel.appEmpty")
            } else {
                zh!("wheel.unbound")
            }
            .into(),
            None,
        ),
    };
    let icon = binding.and_then(|binding| {
        crate::wheel_icons::resolved(
            state,
            appearance.unwrap_or(&Default::default()),
            &binding.target,
            unavailable.is_some(),
        )
    });
    SlotInfo {
        slot,
        title,
        origin,
        bound: binding.is_some(),
        icon,
        unavailable,
    }
}
