//! Apply type and leading to the actual Label; Kit sets its own line height.
use super::*;
use gpui_kit::{SharedString, Window, WindowTextSystem, component::label::Label};

/// Set Kit's rem after it prepares the main window, leaving detached windows
/// and the global theme unchanged.
pub fn prepare_main_window(window: &mut Window) {
    crate::compact::mark_main_window(window);
    window.set_rem_size(BODY);
}

// Do not expose mutable font, underline or color fields to measuring callers.
fn window_text_run(text: &str, cx: &App) -> [gpui_kit::TextRun; 1] {
    [gpui_kit::TextRun {
        len: text.len(),
        font: gpui_kit::font(cx.theme().font_family.clone()),
        ..Default::default()
    }]
}

/// Width of a single line in the active window font.
pub fn window_text_width(
    text: &str,
    role: TypographyToken,
    metrics: &WindowTextSystem,
    cx: &App,
) -> Pixels {
    metrics
        .layout_line(text, role.size(), &window_text_run(text, cx), None)
        .width
}

/// Measure wrapped and explicit line breaks using the same typography role.
pub fn wrapped_text_height(
    text: &SharedString,
    width: Pixels,
    role: TypographyToken,
    metrics: &WindowTextSystem,
    cx: &App,
) -> Pixels {
    let lines = metrics
        .shape_text(
            text.clone(),
            role.size(),
            &window_text_run(text, cx),
            Some(width),
            None,
        )
        .map(|lines| {
            lines
                .iter()
                .map(|line| 1 + line.wrap_boundaries().len())
                .sum::<usize>()
                .max(1)
        })
        .unwrap_or(1);
    role.line_height() * lines as f32
}

/// Window roots, toolbars and keycaps retain their surrounding line height.
pub fn window_font<T: Styled>(value: T, cx: &App) -> T {
    value.font_family(cx.theme().font_family.clone())
}

pub fn shell_text<T: Styled>(value: T, cx: &App) -> T {
    window_font(value, cx)
        .text_size(BODY)
        .text_color(cx.theme().foreground)
}

pub fn toolbar_text<T: Styled>(value: T) -> T {
    value.text_size(MICRO)
}

pub fn monospaced<T: Styled>(value: T) -> T {
    value.font_family(MONO_FONT)
}

pub fn key_fallback<T: Styled>(value: T) -> T {
    value.text_size(CAPTION)
}

/// Apply a complete text role at the window's text scale.
pub fn text<T: Styled>(value: T, type_style: TypographyToken, scale: f32) -> T {
    let scale = super::runtime::text_scale(scale);
    let mut value = value
        .text_size(type_style.size() * scale)
        .line_height(type_style.line_height() * scale);
    if !runtime::typography(&mut value, type_style, scale) {
        return value
            .text_size(BODY * scale)
            .line_height(BODY_LINE_HEIGHT * scale);
    }
    value
}

pub fn body<T: Styled>(value: T, scale: f32) -> T {
    text(value, TYPE_BODY, scale)
}

pub fn auxiliary<T: Styled>(value: T, scale: f32) -> T {
    text(value, TYPE_AUXILIARY, scale)
}

pub fn emphasized_auxiliary<T: Styled>(value: T, scale: f32) -> T {
    auxiliary(value, scale).font_weight(crate::design::WEIGHT_STRONG)
}

pub fn medium_body<T: Styled>(value: T, scale: f32) -> T {
    body(value, scale).font_weight(crate::design::WEIGHT_MEDIUM)
}

pub fn caption<T: Styled>(value: T, scale: f32) -> T {
    text(value, TYPE_CAPTION, scale)
}

/// Repeated list timestamps and similar metadata. Keep text opaque on glass.
pub fn metadata_caption<T: Styled>(value: T, scale: f32, highlighted: bool, cx: &App) -> T {
    use gpui_kit::component::Colorize;
    let theme = cx.theme();
    let amount = if theme.is_dark() {
        METADATA_BLEND_DARK
    } else {
        METADATA_BLEND_LIGHT
    };
    let ink = if highlighted {
        theme.muted_foreground
    } else {
        theme
            .muted_foreground
            .mix(theme.background.alpha(OPAQUE.value()), amount.value())
    };
    caption(value, scale).text_color(ink)
}

pub fn micro<T: Styled>(value: T, scale: f32) -> T {
    text(value, TYPE_MICRO, scale)
}

pub(super) fn key_text<T: Styled>(value: T, scale: f32) -> T {
    text(value, TYPE_KEY, scale)
}

pub(super) fn navigation_text<T: Styled>(value: T, scale: f32) -> T {
    text(value, TYPE_NAV, scale)
}

pub fn card_title<T: Styled>(value: T, scale: f32) -> T {
    text(value, TYPE_CARD_TITLE, scale).font_weight(crate::design::WEIGHT_STRONG)
}

pub fn page_title<T: Styled>(value: T, scale: f32) -> T {
    text(value, TYPE_PAGE_TITLE, scale).font_weight(crate::design::WEIGHT_STRONG)
}

pub fn dialog_title<T: Styled>(value: T, scale: f32) -> T {
    text(value, TYPE_DIALOG_TITLE, scale).font_weight(crate::design::WEIGHT_STRONG)
}

/// Keep search text aligned when a multiline paste changes the editor.
pub fn query_text<T: Styled>(value: T, scale: f32) -> T {
    text(value, TYPE_DIALOG_TITLE, scale)
}

#[track_caller]
pub fn field_label(value: impl Into<SharedString>) -> Label {
    auxiliary(Label::new(value), 1.).font_weight(crate::design::WEIGHT_MEDIUM)
}

#[track_caller]
pub fn hint(value: impl Into<SharedString>, cx: &App) -> Label {
    caption(Label::new(value), 1.).text_color(cx.theme().muted_foreground)
}

#[track_caller]
pub fn muted(value: impl Into<SharedString>, scale: f32, cx: &App) -> Label {
    auxiliary(Label::new(value), scale)
        .whitespace_normal()
        .text_color(cx.theme().muted_foreground)
}

#[track_caller]
pub fn error(value: impl Into<SharedString>, scale: f32, cx: &App) -> Label {
    auxiliary(Label::new(value), scale)
        .whitespace_normal()
        .text_color(cx.theme().danger)
}

/// Compact window section title, below the main-window card title in hierarchy.
#[track_caller]
pub fn section_title(value: impl Into<SharedString>, scale: f32) -> Label {
    body(Label::new(value), scale).font_weight(crate::design::WEIGHT_STRONG)
}

#[track_caller]
pub fn paragraph_title(value: impl Into<SharedString>) -> Label {
    paragraph(value).font_weight(crate::design::WEIGHT_STRONG)
}

/// Long-form plugin content has extra leading compared with control labels.
#[track_caller]
pub fn paragraph(value: impl Into<SharedString>) -> Label {
    text(Label::new(value), TYPE_PARAGRAPH, 1.)
}
