//! Common group, form and action layouts. Derive glass only from the host window.
use super::*;
use crate::ReadingSurface;
use gpui_kit::Window;

/// Shared inner padding for primary actions and read-only result rows.
pub(super) fn row_padding<T: Styled>(control: T) -> T {
    control.px(ROW_PADDING_X).py(ROW_PADDING_Y)
}

pub(super) fn badge(container: Div, cx: &App) -> Div {
    container
        .rounded(BADGE_RADIUS)
        .px(COMPACT_INSET)
        .py(space::XXS)
        .bg(cx.theme().muted)
}

pub fn inline_row() -> Div {
    div().flex().items_center().min_w_0().gap(FIELD_GAP)
}

pub fn actions() -> Div {
    inline_row().flex_wrap()
}

pub fn filters() -> Div {
    actions().gap(COMPACT_INSET)
}

pub fn compact_field() -> Div {
    field().gap(COMPACT_INSET)
}

pub fn group() -> Div {
    field().gap(GROUP_GAP)
}

/// Vertical page sections with space between independent reading surfaces.
pub fn card_stack() -> Div {
    field().gap(CARD_GAP)
}

pub fn compact_page() -> Div {
    field().size_full().min_h_0().p(COMPACT_PADDING)
}

pub fn divided_group(cx: &App) -> Div {
    group()
        .pt(GROUP_GAP)
        .border_t(HAIRLINE.pixels())
        .border_color(cx.theme().border)
}

impl Surfaces {
    pub fn card(self, cx: &App) -> Div {
        card(self.card_fill, ColorToken::card_stroke(self.glass, cx))
    }
}

pub fn group_card(window: &Window, cx: &App) -> Div {
    Surfaces::for_window(window, cx).card(cx)
}

/// In-window dialogs must cover page text even when the root uses glass.
pub fn dialog_background(cx: &App) -> Hsla {
    ColorToken::dialog(cx).color()
}

pub fn list_surface(window: &Window, cx: &App) -> Div {
    inset_list(card(
        ColorToken::reading(ReadingSurface::List, window, cx),
        ColorToken::outline(cx),
    ))
}

/// Continuous, unframed list. The caller owns the row stride and its inset.
pub fn list_background(window: &Window, cx: &App) -> Div {
    div()
        .min_w_0()
        .min_h_0()
        .w_full()
        .bg(ReadingSurface::List.color(window, cx))
        .rounded(CARD_RADIUS)
}

pub fn result_surface(window: &Window, cx: &App) -> Div {
    row_padding(div())
        .rounded(CONTROL_RADIUS)
        .bg(ReadingSurface::Group.color(window, cx))
}
