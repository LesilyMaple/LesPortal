//! Single-layer selection and hover for an animated command list.
use super::{tokens::palette, *};
use gpui_kit::{
    IntoElement, RenderOnce, Window,
    base::motion::{Transition, transition},
};

fn short_panel(window: &Window) -> bool {
    window.viewport_size().height < palette::SHORT_HEIGHT
}

pub fn panel_divider(cx: &App) -> Div {
    div()
        .w_full()
        .h(HAIRLINE)
        .flex_shrink_0()
        .bg(cx.theme().border.opacity(palette::DIVIDER_OPACITY.value()))
}

/// Measurement and rendering must reserve the same space for the query editor.
pub fn panel_header_padding(window: &Window) -> SpacingToken {
    if short_panel(window) {
        space::XXS
    } else {
        palette::QUERY_INSET
    }
}

pub fn panel_error_height(window: &Window) -> Pixels {
    if short_panel(window) {
        palette::SHORT_ERROR_HEIGHT
    } else {
        palette::ERROR_HEIGHT
    }
}

pub fn panel_content(
    height: PanelRowHeight,
    selected: bool,
    lift: Option<Pixels>,
    cx: &App,
) -> Div {
    inline_row()
        .relative()
        .w_full()
        .h(height.pixels())
        .px(ROW_PADDING_X)
        .gap(GROUP_GAP)
        // During a move, each row paints its own slice of the same
        // surface, clipped before any stationary text or icons are drawn.
        .when_some(lift, |row, lift| {
            row.child(
                div().absolute().inset_0().overflow_hidden().child(
                    div()
                        .absolute()
                        .left_0()
                        .top(lift)
                        .w_full()
                        .h(height.pixels())
                        .rounded(PANEL_RADIUS)
                        .bg(RowColors::new(cx).selected),
                ),
            )
        })
        .when(selected, |row| {
            row.child(selection_marker(
                palette::MARKER_HEIGHT,
                height.pixels(),
                COMPACT_INSET,
                cx,
            ))
        })
}

pub fn panel_face(content: Div, highlighted: bool) -> impl IntoElement {
    RowFace {
        content,
        highlighted,
    }
}

pub fn panel_action(id: impl Into<ElementId>, label: &'static str, cx: &App) -> Button {
    window_button(id)
        .ghost()
        .rounded(PANEL_RADIUS)
        .text_color(cx.theme().muted_foreground)
        .h(COMPACT_HEIGHT)
        .px(ROW_PADDING_X)
        .accessibility_label(label)
        .child(key_text(div(), 1.).child(label))
}

pub fn option_button(id: impl Into<ElementId>, selected: bool, cx: &App) -> Button {
    filter_control(window_button(id).rounded(ROW_RADIUS), selected, cx)
}

/// Opaque menu within the command panel. Its content scrolls independently.
pub fn panel_menu(cx: &App) -> Div {
    inset_list(card(ColorToken::dialog(cx), ColorToken::outline(cx)))
        .flex_row()
        .flex_wrap()
        .gap(COMPACT_INSET)
}

/// The ListItem supplies the stable identity. Only mounted rows retain hover
/// state, even when the catalog contains thousands of commands.
#[derive(IntoElement)]
struct RowFace {
    content: Div,
    highlighted: bool,
}

impl RenderOnce for RowFace {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let hovered = window.use_keyed_state("row-hover", cx, |_, _| false);
        let target = if *hovered.read(cx) && !self.highlighted {
            1_f32
        } else {
            0.
        };
        let amount = transition(
            "hover-fill",
            target,
            Transition::new(HOVER_DURATION),
            window,
            cx,
        );
        div()
            .id("command-face")
            .w_full()
            .rounded(PANEL_RADIUS)
            .when(!self.highlighted && amount > 0., |row| {
                row.bg(RowColors::new(cx).hover.color().opacity(amount))
            })
            .on_hover(move |inside, _, cx| {
                hovered.update(cx, |state, cx| {
                    if *state != *inside {
                        *state = *inside;
                        cx.notify();
                    }
                });
            })
            .child(self.content)
    }
}
