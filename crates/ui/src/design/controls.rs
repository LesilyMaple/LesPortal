//! Compound controls built from Kit. Callers own IDs, actions and disabled state.
use super::*;
use gpui_kit::{
    Entity, Focusable, Keystroke, SharedString, Stateful, Window,
    component::{
        Icon, Sizable, Size,
        accordion::{Accordion, AccordionItem},
        input::{self, InputState, Textarea, TextareaState},
        kbd::Kbd,
        label::Label,
        slider::{Slider, SliderState},
        switch::Switch,
    },
};

pub fn input(state: &Entity<InputState>) -> crate::Input {
    style_input(crate::Input::new(state))
}

/// Semantics of a message attached to the control or group that owns it.
#[derive(Clone, Copy)]
pub enum FeedbackTone {
    Information,
    Success,
    Warning,
    Error,
}

/// Start after the operation has been accepted. Disable conflicting controls
/// immediately, then recheck the owner and request before showing progress.
pub fn feedback_delay(cx: &App) -> impl Future<Output = ()> + 'static {
    cx.background_executor()
        .timer(std::time::Duration::from_millis(400))
}

/// A stable line for a scope hint, an operation result or an independent warning.
/// Append actions as siblings so they stay reachable when the message wraps.
pub fn feedback_row(
    tone: FeedbackTone,
    message: impl Into<SharedString>,
    scale: f32,
    cx: &App,
) -> Div {
    use gpui_kit::assets::IconName;
    let scale = super::runtime::text_scale(scale);
    let message = message.into();
    let (icon, label) = match tone {
        FeedbackTone::Information => (IconName::Info, muted(message, scale, cx)),
        FeedbackTone::Success => (
            IconName::Check,
            emphasized_auxiliary(Label::new(message), scale).whitespace_normal(),
        ),
        FeedbackTone::Warning => (
            IconName::CircleAlert,
            emphasized_auxiliary(Label::new(message), scale)
                .whitespace_normal()
                .text_color(cx.theme().foreground),
        ),
        FeedbackTone::Error => (IconName::CircleAlert, error(message, scale, cx)),
    };
    let alert = matches!(tone, FeedbackTone::Warning | FeedbackTone::Error);
    let content = inline_row()
        .max_w_full()
        .child(Icon::new(icon).flex_shrink_0().text_color(if alert {
            cx.theme().danger
        } else {
            cx.theme().foreground
        }))
        .child(label.min_w_0());
    actions()
        .w_full()
        .min_h(CONTROL_HEIGHT * scale)
        .when(matches!(tone, FeedbackTone::Warning), |row| {
            row_padding(row)
                .border(HAIRLINE.pixels())
                .border_color(cx.theme().border)
                .rounded(CONTROL_RADIUS)
                .bg(cx.theme().muted)
        })
        .child(content)
}

/// Render only the status of this editor or field. A new write supersedes its
/// old error. Pending and failure never occupy two rows for the same request.
pub fn save_feedback(pending: bool, error: Option<&str>, scale: f32, cx: &App) -> Option<Div> {
    if pending {
        Some(feedback_row(
            FeedbackTone::Information,
            zh!("feedback.saving"),
            scale,
            cx,
        ))
    } else {
        error
            .filter(|text| !text.is_empty())
            .map(|text| feedback_row(FeedbackTone::Error, text.to_owned(), scale, cx))
    }
}

pub fn style_input(input: crate::Input) -> crate::Input {
    input.frame(CONTROL_HEIGHT, CONTROL_RADIUS)
}

/// Search and value fields aligned with adjacent compact buttons.
pub fn compact_input(state: &Entity<InputState>, size: crate::CompactControlSize) -> crate::Input {
    crate::Input::new(state).compact_frame(size, CONTROL_RADIUS)
}

pub fn textarea(state: &Entity<TextareaState>) -> Textarea {
    auxiliary(Textarea::new(state), 1.).rounded(CONTROL_RADIUS)
}

/// A multiline query uses the same outer search frame as its single-line peer.
pub fn query_textarea(state: &Entity<TextareaState>, scale: f32) -> Textarea {
    query_text(
        textarea(state).with_size(Size::Small).appearance(false),
        scale,
    )
}

/// Selectable output inside a reading surface that already owns its padding.
pub fn readonly_textarea(state: &Entity<TextareaState>) -> Textarea {
    textarea(state)
        .readonly(true)
        .appearance(false)
        .bordered(false)
        .w_full()
        .p_0()
}

use gpui_kit::component::input::{
    FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter, Rope,
};
use std::{ops::Range, rc::Rc};

use gpui_kit::{Context, HighlightStyle, StyledText};

type SourceTokens = Vec<(Range<usize>, &'static str)>;

struct SourceSyntax(Rc<SourceTokens>);

impl InputHighlighter for SourceSyntax {
    fn language(&self) -> SharedString {
        "source".into()
    }
    // A read-only editor receives a new highlighter on each segment load.
    fn update(
        &mut self,
        _: Option<InputEdit>,
        _: &Rope,
        _: bool,
        _: &mut Window,
        _: &mut Context<input::EditorState>,
    ) {
    }
    fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
        Vec::new()
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let mut spans = Vec::new();
        let mut at = range.start;
        let first = self.0.partition_point(|(token, _)| token.end <= at);
        for (token, name) in &self.0[first..] {
            if token.start >= range.end {
                break;
            }
            if token.start > at {
                spans.push((at..token.start, HighlightStyle::default()));
            }
            let end = range.end.min(token.end);
            spans.push((
                at.max(token.start)..end,
                resolver.style(name).unwrap_or_default(),
            ));
            at = end;
        }
        if at < range.end {
            spans.push((at..range.end, HighlightStyle::default()));
        }
        spans
    }
}

/// Connect semantic UTF-8 byte ranges to a read-only Kit editor. Token
/// ranges must be ordered and non-overlapping. Kit resolves all theme colours.
pub fn readonly_source_state(
    window: &mut Window,
    source: impl Into<SharedString>,
    tokens: SourceTokens,
    wrap: bool,
    cx: &mut Context<input::EditorState>,
) -> input::EditorState {
    let mut state = input::EditorState::new(window, cx)
        .language("source")
        .line_number(true)
        .soft_wrap(wrap)
        .default_value(source);
    state.set_readonly(true, cx);
    if !tokens.is_empty() {
        let tokens = Rc::new(tokens);
        state.set_highlighter_factory(
            Rc::new(move |_| Some(Box::new(SourceSyntax(tokens.clone())))),
            cx,
        );
    }
    state
}

/// Inline read-only code with the same semantic highlighting as the editor.
pub fn source_excerpt(
    source: SharedString,
    tokens: &[(Range<usize>, &'static str)],
    scale: f32,
    cx: &App,
) -> Div {
    let theme = &cx.theme().highlight_theme;
    let runs = tokens
        .iter()
        .filter_map(|(range, name)| theme.style(name).map(|style| (range.clone(), style)));
    code_text(
        div().child(StyledText::new(source).with_highlights(runs)),
        scale,
    )
}

/// Keep Kit's native line gutter, find panel and selectable, read-only content.
pub fn readonly_source(
    state: &Entity<input::EditorState>,
    label: impl Into<SharedString>,
    scale: f32,
) -> impl IntoElement {
    code_text(
        input::Editor::new(state).readonly(true).aria_label(label),
        scale,
    )
    .size_full()
}

/// A nested section inherits the surrounding details panel's border.
pub fn detail_accordion(id: impl Into<ElementId>) -> Accordion {
    Accordion::new(id).bordered(false)
}

/// The disclosure owns the click. The expanded body and its children have
/// their own targets, so do not inherit the disclosure's pointer there.
pub fn accordion_section(item: AccordionItem, contents: Div) -> AccordionItem {
    item.cursor_pointer()
        // Kit adds padding around the contents. Paint its cursor first so
        // controls within the panel can still provide their own cursor.
        .child(div().absolute().inset_0().cursor_default())
        .child(contents)
}

/// A selectable line of read-only output. The surrounding row owns its frame.
pub fn readonly_line(state: &Entity<InputState>) -> input::Input {
    auxiliary(
        input::Input::new(state)
            .readonly(true)
            .appearance(false)
            .bordered(false)
            .focus_bordered(false),
        1.,
    )
    .min_h(TOOLBAR_LABEL_HEIGHT)
    .max_h(TOOLBAR_LABEL_HEIGHT)
    .w_full()
    .px(ROW_PADDING_X)
    .py(space::XXS)
}

/// The selectable field owns focus. Its row draws the indicator and can share
/// its hover state with a related item, such as a highlighted image region.
pub fn readonly_line_row(
    id: impl Into<ElementId>,
    state: &Entity<InputState>,
    label: impl Into<SharedString>,
    hovered: bool,
    window: &Window,
    cx: &App,
) -> Stateful<Div> {
    let colors = RowColors::new(cx);
    div()
        .id(id)
        .w_full()
        .min_h(TOOLBAR_LABEL_HEIGHT)
        .flex_shrink_0()
        .cursor_text()
        .rounded(ROW_RADIUS)
        .when(hovered, |row| row.bg(colors.hover))
        .when(
            window.is_window_active()
                && window.last_input_was_keyboard()
                && state.focus_handle(cx).is_focused(window),
            |row| row.shadow(inset_focus(colors.focus)),
        )
        .child(readonly_line(state).aria_label(label))
}

/// Use Kit's native icon sizing with the dimensions of its surrounding control.
pub fn sized_icon(icon: Icon, size: SizeToken) -> Icon {
    icon.with_size(size.pixels())
}

/// All slider tracks keep Kit's focus and keyboard interaction.
pub fn slider(state: &Entity<SliderState>, label: impl Into<SharedString>) -> Slider {
    Slider::new(state)
        .accessibility_label(label)
        .cursor_pointer()
}

pub fn slider_with_disabled(
    state: &Entity<SliderState>,
    label: impl Into<SharedString>,
    disabled: bool,
) -> Slider {
    action_cursor(slider(state, label).disabled(disabled), disabled)
}

/// An inactive level remains readable without suggesting the control is active.
pub fn level_slider(
    state: &Entity<SliderState>,
    label: impl Into<SharedString>,
    enabled: bool,
    muted: bool,
    cx: &App,
) -> Slider {
    slider_with_disabled(state, label, !enabled)
        .tab_stop(enabled)
        .bg(if muted || !enabled {
            cx.theme().muted_foreground
        } else {
            cx.theme().primary
        })
}

/// Compact standalone tool with a square hit target, e.g. a session mute control.
pub fn icon_button(id: impl Into<ElementId>) -> Button {
    tool_button(id).ghost().compact().size(COMPACT_HEIGHT).p_0()
}

/// A two-line action in a fixed-height list. Keep the icon and any trailing
/// indicators outside the shrinking text column.
pub fn action_summary(
    icon: impl IntoElement,
    title: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
    scale: f32,
    cx: &App,
) -> Div {
    inline_row().w_full().gap(GROUP_GAP).child(icon).child(
        field()
            .gap_0()
            .flex_1()
            .child(
                typography::text(Label::new(title), TYPE_ACTION, scale)
                    .min_w_0()
                    .truncate()
                    .text_ellipsis_middle(),
            )
            .child(
                caption(Label::new(subtitle), scale)
                    .min_w_0()
                    .truncate()
                    .text_color(cx.theme().muted_foreground),
            ),
    )
}

/// A status cue in a selectable row, independent from its hover/keyboard states.
pub fn current_item<E: Styled>(row: E, current: bool, cx: &App) -> E {
    row.border_l(MARKER_WIDTH.pixels())
        .border_color(if current {
            cx.theme().primary
        } else {
            cx.theme().transparent
        })
}

/// The same reserved width used by order_badge, for measuring wrapped rows.
pub fn order_badge_width(total: usize, scale: f32) -> Pixels {
    control_tokens::order_badge_width(total, super::runtime::text_scale(scale))
}

/// Keep the order column present for items that do not support multi-select.
pub fn order_badge(
    ordinal: Option<usize>,
    total: usize,
    enabled: bool,
    scale: f32,
    cx: &App,
) -> Div {
    let scale = super::runtime::text_scale(scale);
    let theme = cx.theme();
    div()
        .flex()
        .items_center()
        .justify_center()
        .w(control_tokens::order_badge_width(total, scale))
        .h(AUXILIARY_LINE_HEIGHT * scale)
        .flex_shrink_0()
        .when(enabled, |b| {
            b.rounded(BADGE_RADIUS)
                .border(HAIRLINE.pixels())
                .border_color(if ordinal.is_some() {
                    theme.primary
                } else {
                    theme.input
                })
        })
        .when_some(ordinal, |b, n| {
            b.child(
                caption(Label::new(n.to_string()), scale)
                    .id("order")
                    .text_color(theme.primary)
                    .font_weight(crate::design::WEIGHT_STRONG),
            )
        })
}

pub fn tool_button(id: impl Into<ElementId>) -> Button {
    window_button(id)
        .small()
        .rounded(TOOL_BUTTON_RADIUS)
        .h(COMPACT_HEIGHT)
}

/// Selectable virtual row using the Kit button's keyboard and toggle behavior.
pub fn list_button(button: Button, selected: bool, cx: &App) -> Button {
    filter_control(button, selected, cx)
        .rounded(ROW_RADIUS)
        .px(ROW_PADDING_X)
        .w_full()
        .justify_start()
        .tab_stop(true)
}

pub fn disclosure(button: Button, label: &'static str, expanded: bool) -> Button {
    button
        .ghost()
        .ml(-LIST_INSET)
        .pl(COMPACT_INSET)
        .icon(Icon::new(if expanded {
            gpui_kit::assets::IconName::ChevronDown
        } else {
            gpui_kit::assets::IconName::ChevronRight
        }))
        .label(label)
        .toggled(expanded)
        .tab_stop(true)
}

/// Script drafts, editable source and command output share a monospaced text role.
pub fn code_text<T: Styled>(value: T, scale: f32) -> T {
    monospaced(auxiliary(value, scale))
}

/// Supply the viewport to ScrollContainer::vertical so the caller may track its handle.
pub fn code_block(id: &'static str, text: String, height: SizeToken, cx: &App) -> Stateful<Div> {
    div()
        .id(id)
        .max_h(height)
        .min_w_0()
        .p(LIST_INSET)
        .rounded(CONTROL_RADIUS)
        .bg(cx.theme().muted)
        .child(code_text(Label::new(text), 1.))
}

/// The parent paints the row once. Keep the actual button's native focus and events.
pub fn row_button(button: Button, cx: &App) -> Button {
    row_padding(
        button
            .custom(ButtonCustomVariant::new(cx))
            .min_w_0()
            .h_auto()
            .rounded(ROW_RADIUS),
    )
}

pub fn back_button(button: Button, destination: &'static str) -> Button {
    button
        .text()
        .px(COMPACT_INSET)
        .icon(Icon::new(gpui_kit::assets::IconName::ArrowLeft))
        .label(zh!("form.back"))
        .accessibility_label(destination)
        .tab_stop(true)
}

pub fn switch_row(
    id: &'static str,
    title: &'static str,
    description: &'static str,
    switch: Switch,
    scale: f32,
    cx: &App,
) -> Div {
    let scale = super::runtime::text_scale(scale);
    form_row()
        .min_h(ROW_MIN_HEIGHT * scale)
        .child(
            compact_field()
                .flex_1()
                .child(
                    section_title(title, scale)
                        .id(format!("{id}-label"))
                        .whitespace_normal(),
                )
                .child(muted(description, scale, cx).id(format!("{id}-hint"))),
        )
        .child(switch.accessibility_label(title).tab_stop(true))
}

pub fn count_badge(text: impl Into<SharedString>, scale: f32, cx: &App) -> Div {
    let text: SharedString = text.into();
    badge(caption(div(), scale), cx)
        .flex_shrink_0()
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

/// A keycap may represent a single key or a whole Windows shortcut.
pub fn keycap(key: Keystroke, large: bool, scale: f32, cx: &App) -> Kbd {
    let scale = super::runtime::text_scale(scale);
    key_text(Kbd::new(key), scale)
        .whitespace_nowrap()
        .bg(cx.theme().secondary)
        .text_color(cx.theme().foreground)
        .rounded(BADGE_RADIUS)
        .px(COMPACT_INSET)
        .py(space::XXS * scale)
        .min_w(space::XXL)
        .when(large, |cap| {
            row_padding(dialog_title(cap, scale))
                .border(HAIRLINE.pixels())
                .border_b(control_tokens::KEY_BASE_WIDTH)
                .border_color(cx.theme().foreground.alpha(SUBTLE_STROKE_ALPHA.value()))
                .rounded(CONTROL_RADIUS)
                .min_w(TARGET_HEIGHT)
        })
}

/// A key hint in a footer has less emphasis than an editable binding.
pub fn footer_key(key: Keystroke, cx: &App) -> Kbd {
    keycap(key, false, 1., cx)
        .min_w_0()
        .bg(cx.theme().muted.alpha(FOOTER_KEY_ALPHA.value()))
        .text_color(cx.theme().muted_foreground)
}
