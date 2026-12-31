//! Fixed canvas colors identify pixels and capture states across themes.
//! Controls surrounding the canvas still follow the window theme.
use super::{
    BADGE_RADIUS, COMPACT_INSET, HAIRLINE, MONO_FONT, SizeToken, SpacingToken, TOOL_HEIGHT,
    TRANSPARENT, UI_FONT, badge, inline_row, media_tokens as paint, micro, space, tool_button,
};
use gpui_kit::{
    App, Div, ElementId, Entity, Hsla, Pixels,
    component::{
        ActiveTheme,
        button::{Button, ButtonVariants},
        input::{Input, InputState},
    },
    div,
    prelude::*,
    rgb, rgba,
};

pub use paint::{
    ANNOTATION_COLORS, CANVAS_BACKGROUND, RECORDING_DOT_SIZE, WHEEL_CAPTION_DIP, WHEEL_CAPTION_MIN,
};

/// Floating capture panes must not paint the normal window backdrop.
pub fn overlay_root(mut root: gpui_kit::base::Root) -> gpui_kit::base::Root {
    root.style().background = Some(TRANSPARENT.into());
    root
}

pub fn pinned_border() -> Hsla {
    rgba(paint::PIN_BORDER).into()
}

pub fn selection_mask() -> Hsla {
    rgba(paint::SELECTION_MASK).into()
}

pub fn selection_border(hovering: bool) -> Hsla {
    rgb(if hovering {
        paint::SELECTION_HOVER
    } else {
        paint::SELECTION
    })
    .into()
}

pub fn resize_handle(handle: Div) -> Div {
    handle
        .bg(paint::HANDLE_FILL)
        .border(HAIRLINE.pixels())
        .border_color(rgb(paint::HANDLE_EDGE))
}

pub fn recognition_mask(hovering: bool) -> Hsla {
    rgba(if hovering {
        paint::RECOGNITION_HOVER
    } else {
        paint::RECOGNITION
    })
    .into()
}

pub fn scroll_capture_border() -> Hsla {
    rgb(paint::SCROLL_CAPTURE).into()
}

/// The native capture boundary and the toolbar indicator share these colors.
pub fn recording_color(paused: bool) -> Hsla {
    rgb(if paused {
        paint::PAUSED
    } else {
        paint::RECORDING
    })
    .into()
}

pub fn recording_dot(paused: bool) -> Div {
    div()
        .flex_none()
        .size(RECORDING_DOT_SIZE)
        .rounded_full()
        .bg(recording_color(paused))
}

/// Native capture bounds must reserve the width of the displayed clock.
pub fn recording_font() -> gpui_kit::Font {
    let mut font = gpui_kit::font(MONO_FONT);
    font.weight = crate::design::WEIGHT_RECORDING;
    font
}

pub fn recording_time(clock: impl IntoElement) -> Div {
    super::auxiliary(div(), 1.)
        .font_family(MONO_FONT)
        .font_weight(crate::design::WEIGHT_RECORDING)
        .whitespace_nowrap()
        .child(clock)
}

pub fn toolbar_button(id: impl Into<ElementId>, width: SizeToken, label: &'static str) -> Button {
    tool_button(id)
        .ghost()
        .w(width)
        .h(TOOL_HEIGHT)
        .px_0()
        .accessibility_label(label)
}

pub fn divider(margin: SpacingToken, cx: &App) -> Div {
    div()
        .w(HAIRLINE)
        .h(space::XL)
        .mx(margin)
        .bg(cx.theme().border)
}

pub fn swatch(color: u32, cx: &App) -> Div {
    div()
        .size(space::LG)
        .rounded(BADGE_RADIUS)
        .bg(rgb(color))
        .border(HAIRLINE.pixels())
        .border_color(cx.theme().input)
}

pub fn color_sample([r, g, b]: [u8; 3], label: String, cx: &App) -> Div {
    badge(inline_row(), cx)
        .mt(COMPACT_INSET)
        .text_color(cx.theme().foreground)
        .child(
            div()
                .size(space::MD)
                .bg(rgb(u32::from_be_bytes([0, r, g, b]))),
        )
        .child(micro(div(), 1.).font_family(MONO_FONT).child(label))
}

/// In-place text must use the font and pixel color of the exported annotation.
pub fn annotation_input(editor: &Entity<InputState>, font: Pixels, color: u32) -> Input {
    Input::new(editor)
        .aria_label("标注文字")
        .appearance(false)
        .bordered(false)
        .p_0()
        .size_full()
        .font_family(UI_FONT)
        .text_size(font)
        .text_color(rgb(color))
}
