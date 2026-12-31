//! All preview toolbars use the same focusable Kit controls. Keep the icon
//! independent of the window's asset subset, and name every icon-only action.
use gpui_kit::{
    App, Div, Entity,
    assets::IconName,
    component::{button::Button, input::InputState},
    div,
    prelude::*,
};
use lesportal_ui::{CompactControlSize, design, kit_icon};

pub fn icon(id: &'static str, glyph: IconName, label: &'static str, tip: &'static str) -> Button {
    design::icon_button(id)
        .icon(kit_icon(glyph))
        .accessibility_label(label)
        .tooltip(tip)
        .tab_stop(true)
}

pub fn page(
    field: &Entity<InputState>,
    total: usize,
    label: &'static str,
    invalid: bool,
    cx: &App,
) -> Div {
    let size = CompactControlSize::new(1.);
    let range = format!("请输入 1 到 {total} 之间的整数");
    let input = design::compact_input(field, size).aria_label(format!("{label}，{range}"));
    design::inline_row()
        .flex_none()
        .child(div().w(design::COMPACT_HEIGHT.pixels() * 2.).child(input))
        .child(if invalid {
            design::error(format!("请输入 1–{total}"), 1., cx)
        } else {
            design::hint(format!("/ {total}"), cx)
        })
}
