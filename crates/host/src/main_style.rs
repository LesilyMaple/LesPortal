//! Metrics for the two Host main windows. Detached windows keep their Kit theme.
use gpui_kit::{
    App, Div, ElementId, Entity, Pixels, Window,
    component::{ActiveTheme, button::Button, input::InputState},
    div,
    prelude::*,
    px,
};

pub(crate) const PAGE_TITLE: Pixels = px(24.);
pub(crate) const CARD_TITLE: Pixels = px(18.);
pub(crate) const BODY: Pixels = px(16.);
pub(crate) const AUXILIARY: Pixels = px(14.);
pub(crate) const CONTROL_HEIGHT: Pixels = px(36.);
pub(crate) const ROW_MIN_HEIGHT: Pixels = px(56.);
pub(crate) const CONTROL_RADIUS: Pixels = px(6.);
pub(crate) const STATUS_RADIUS: Pixels = px(4.);
pub(crate) const CARD_RADIUS: Pixels = px(12.);
pub(crate) const CARD_PADDING: Pixels = px(16.);
pub(crate) const CARD_GAP: Pixels = px(20.);
pub(crate) const PAGE_PADDING: Pixels = px(24.);

pub(crate) fn prepare(window: &mut Window) {
    // Kit sizes button labels and other inner elements in rem. Set the rem on this
    // window after the Kit root prepares the frame, without changing the app theme.
    window.set_rem_size(BODY);
}

pub(crate) fn button(id: impl Into<ElementId>) -> Button {
    Button::new(id).h(CONTROL_HEIGHT).rounded(CONTROL_RADIUS)
}

pub(crate) fn input(state: &Entity<InputState>) -> lesportal_ui::Input {
    style_input(lesportal_ui::Input::new(state))
}

pub(crate) fn style_input(input: lesportal_ui::Input) -> lesportal_ui::Input {
    input.frame(CONTROL_HEIGHT, CONTROL_RADIUS)
}

pub(crate) fn card(cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .gap_3()
        .p(CARD_PADDING)
        .rounded(CARD_RADIUS)
        .bg(cx.theme().popover)
        .border_1()
        .border_color(cx.theme().border)
}
