//! Common Kit controls. Pages supply content, state and event handlers.
use super::{body, dialog_title};
use gpui_kit::{
    AnyView, App, ElementId, IntoElement, SharedString, Window,
    component::{
        button::Button,
        checkbox::Checkbox,
        dialog::DialogTitle,
        empty::{Empty, EmptyContent, EmptyHeader, EmptyTitle},
        link::Link,
        menu::PopupMenuItem,
        progress::Progress,
        radio::{Radio, RadioGroup},
        switch::Switch,
        tab::{Tab, TabBar},
        tooltip::Tooltip,
    },
    prelude::*,
};

/// Kit replays instance styles even when disabled. Keep the pointer and
/// activation state in sync, including when a control becomes usable again.
pub trait Disableable: Styled + gpui_kit::component::Disableable {
    fn disabled(self, disabled: bool) -> Self {
        action_cursor(
            gpui_kit::component::Disableable::disabled(self, disabled),
            disabled,
        )
    }
}

impl Disableable for Button {}
impl Disableable for Checkbox {}
impl Disableable for Switch {}

pub(super) fn action_cursor<T: Styled>(control: T, disabled: bool) -> T {
    if disabled {
        control.cursor_default()
    } else {
        control.cursor_pointer()
    }
}

pub fn checkbox(id: impl Into<ElementId>) -> Checkbox {
    Checkbox::new(id).cursor_pointer()
}

pub fn switch(id: impl Into<ElementId>) -> Switch {
    Switch::new(id).cursor_pointer()
}

pub fn radio_group(id: impl Into<ElementId>) -> RadioGroup {
    RadioGroup::horizontal(id)
}

pub fn radio(id: impl Into<ElementId>, label: impl Into<SharedString>, scale: f32) -> Radio {
    let label: SharedString = label.into();
    body(Radio::new(id).label(label), scale).cursor_pointer()
}

/// Kit propagates a disabled group to its radios after they are styled.
pub fn radio_with_disabled(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    scale: f32,
    disabled: bool,
) -> Radio {
    action_cursor(radio(id, label, scale).disabled(disabled), disabled)
}

pub fn tab_bar(id: impl Into<ElementId>) -> TabBar {
    TabBar::new(id).underline()
}

pub fn tab(label: impl Into<SharedString>, current: bool) -> Tab {
    Tab::new()
        .cursor_pointer()
        .label(label)
        .when(current, |tab| tab.font_weight(crate::design::WEIGHT_STRONG))
}

pub fn tab_with_disabled(label: impl Into<SharedString>, current: bool, disabled: bool) -> Tab {
    action_cursor(tab(label, current).disabled(disabled), disabled)
}

pub fn link(id: impl Into<ElementId>) -> Link {
    Link::new(id)
}

pub fn menu_item(label: impl Into<SharedString>) -> PopupMenuItem {
    PopupMenuItem::new(label)
}

pub fn tooltip(text: impl Into<SharedString>, window: &mut Window, cx: &mut App) -> AnyView {
    let text: SharedString = text.into();
    Tooltip::new(text).build(window, cx)
}

pub fn progress(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Progress {
    Progress::new(id).accessibility_label(label)
}

pub fn empty(heading: impl IntoElement) -> Empty {
    Empty::new().header(EmptyHeader::new().title(EmptyTitle::new().child(heading)))
}

pub fn empty_content() -> EmptyContent {
    EmptyContent::new()
}

pub fn dialog_heading(scale: f32) -> DialogTitle {
    dialog_title(DialogTitle::new(), scale)
}
