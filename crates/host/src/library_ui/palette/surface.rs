//! Search and results share a single floating reading surface.
use super::*;
use gpui_kit::{
    Div, Pixels, Role,
    component::{Icon, IconName, button::Button},
};
use lesportal_ui::design;

pub(super) const HEADER_HEIGHT: Pixels = px(60.);

/// Keep room for a result even on small screens or with enlarged text.
/// The operations popover floats over the viewport and never consumes a row.
pub(super) struct Layout {
    pub query_rows: usize,
    pub selection: Option<String>,
    pub error: Option<String>,
    pub error_height: Pixels,
    pub extra_height: Pixels,
}

impl Layout {
    pub fn for_window(window: &Window, panel: &Palette) -> Self {
        // A refresh can invalidate the selection without setting a command error.
        // Reserve the same space for the message in every part of this frame.
        let error = panel.error.clone().or_else(|| {
            (panel.selected.is_some() && panel.current().is_none())
                .then(|| lesportal_ui::zh!("palette.selectAgain").to_owned())
        });
        let error_height = if error.is_some() {
            design::panel_error_height(window)
        } else {
            px(0.)
        };
        let scale = panel.text_scale;
        let selection = selection_label(&panel.context);
        let extra_height = error_height
            + selection
                .as_ref()
                .map_or(px(0.), |_| selection_height(scale));
        let room = window.viewport_size().height
            - result_row_height(scale)
            - design::HAIRLINE.pixels()
            - design::LIST_INSET * 2.
            - extra_height;
        let padding = design::panel_header_padding(window) * 2. + design::COMPACT_INSET.pixels();
        let query_rows = if panel.query.is_expanded() {
            ((room - padding) / (design::DIALOG_TITLE_LINE_HEIGHT * scale))
                .floor()
                .clamp(1., 3.) as usize
        } else {
            1
        };
        Self {
            query_rows,
            selection,
            error,
            error_height,
            extra_height,
        }
    }
}

fn selection_height(scale: f32) -> Pixels {
    let badge = design::CAPTION_LINE_HEIGHT * scale + design::space::XXS * 2.;
    badge.max(design::COMPACT_HEIGHT.pixels()) + design::COMPACT_INSET * 2.
}

fn selection_label(context: &PanelContext) -> Option<String> {
    let files = context.windows.panel_files();
    if let Some(path) = files.first() {
        let Some(name) = std::path::Path::new(path)
            .file_name()
            .and_then(|v| v.to_str())
        else {
            // A drive or share can be selected without a leaf name.
            return Some(format!("已选 {} 项", files.len()));
        };
        return Some(if files.len() == 1 {
            name.to_owned()
        } else {
            format!("×{} · {name}", files.len())
        });
    }
    let text = context.selection.as_deref()?.trim();
    if text.is_empty() {
        return Some("“␣”".into());
    }
    // Only the single-line label is abbreviated. Preserve the original input.
    let mut chars = text.chars();
    let preview: String = chars
        .by_ref()
        .take(80)
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect();
    let more = if chars.next().is_some() { "…" } else { "" };
    Some(format!("“{preview}{more}”"))
}

pub(super) struct Header {
    pub(super) busy: bool,
}

fn close_button(busy: bool, cx: &mut Context<Palette>) -> Button {
    let label = lesportal_ui::zh!("desktop.blurClose");
    design::icon_button("palette-close")
        .icon(lesportal_ui::kit_icon(gpui_kit::assets::IconName::Close))
        .accessibility_label(label)
        .tooltip(label)
        .tab_stop(true)
        .disabled(busy)
        .on_click(cx.listener(|panel, _, window, _| {
            if !panel.busy() {
                // Dropping the panel dismisses any outstanding confirmation.
                window.remove_window();
            }
        }))
}

pub(super) fn heading(
    content: impl IntoElement,
    busy: bool,
    window: &Window,
    cx: &mut Context<Palette>,
) -> Div {
    design::inline_row()
        .flex_none()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(lesportal_ui::floating_header(content, window, cx)),
        )
        .child(close_button(busy, cx))
}

impl Header {
    pub(super) fn render(
        self,
        query: &TextEntry,
        selection: Option<String>,
        allow_paragraphs: bool,
        scale: f32,
        window: &Window,
        cx: &mut Context<Palette>,
    ) -> Div {
        let busy = self.busy;
        let focused = !busy && query.focus_handle(cx).is_focused(window);
        let editor = query.search(allow_paragraphs, busy, scale);
        let empty = query.value(cx).is_empty();
        // The glyph centres on the result icons at x=36. Both editors inset
        // their text by 8 DIP, so the query and titles start at x=64.
        // Keep window drags on the search glyph, outside the editor and clear button.
        let drag_focus = query.focus_handle(cx);
        let search = design::inline_row()
            .flex_1()
            .pl(design::space::XL)
            .gap(design::COMPACT_INSET)
            .child(
                div()
                    .id("palette-drag")
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(design::COMPACT_HEIGHT)
                    .min_h(design::COMPACT_HEIGHT)
                    .flex_shrink_0()
                    .cursor(gpui_kit::CursorStyle::OpenHand)
                    .tooltip(|w, cx| design::tooltip("拖动可移动面板", w, cx))
                    .capture_any_mouse_down(move |event, window, cx| {
                        lesportal_ui::begin_floating_drag(event, window);
                        if !busy && event.button == MouseButton::Left {
                            drag_focus.focus(window, cx);
                        }
                    })
                    .child(
                        Icon::new(IconName::Search)
                            .size(design::ACTION_ICON_SIZE)
                            .text_color(cx.theme().muted_foreground),
                    ),
            )
            .child(div().flex_1().min_w_0().child(editor));
        let input = design::inline_row()
            .relative()
            .flex_1()
            .gap(design::COMPACT_INSET)
            .child(
                search
                    .min_h(HEADER_HEIGHT)
                    .py(design::panel_header_padding(window)),
            )
            .when(!busy && !empty, |bar| bar.child(clear_button(false, cx)))
            .when(focused, |row| {
                row.child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left(px(64.))
                        .right_0()
                        .h(design::HAIRLINE)
                        .rounded_full()
                        .bg(cx.theme().ring),
                )
            });
        let bar = design::inline_row()
            .w_full()
            .gap(design::COMPACT_INSET)
            .pr(design::CARD_PADDING)
            .child(input)
            .child(design::media::divider(design::space::ZERO, cx).flex_none())
            .child(close_button(busy, cx));
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .child(bar)
            .when_some(selection, |header, label| {
                // Mirror the drag slot and align the badge text with the query.
                // Reserve the clear button's width even while it moves to the query.
                header.child(
                    design::inline_row()
                        .h(selection_height(scale))
                        .pl(design::space::XL)
                        .pr(design::CARD_PADDING)
                        .child(div().w(design::COMPACT_HEIGHT).flex_none())
                        .child(
                            design::count_badge(label, scale, cx)
                                .flex_initial()
                                .min_w_0()
                                .truncate(),
                        )
                        .child(
                            div()
                                .w(design::COMPACT_HEIGHT)
                                .flex_none()
                                .when(!busy && empty, |slot| slot.child(clear_button(true, cx))),
                        ),
                )
            })
            .child(design::panel_divider(cx))
    }
}

fn clear_button(clear_selection: bool, cx: &mut Context<Palette>) -> Button {
    let (id, label) = if clear_selection {
        ("palette-clear-selection", "移除本次选区")
    } else {
        ("palette-clear", lesportal_ui::zh!("input.clear"))
    };
    design::icon_button(id)
        .tab_stop(false)
        .accessibility_label(label)
        .tooltip(label)
        .child(
            design::sized_icon(
                lesportal_ui::kit_icon(gpui_kit::assets::IconName::CircleX),
                design::TOOL_ICON_SIZE,
            )
            .text_color(cx.theme().muted_foreground),
        )
        .on_click(cx.listener(move |panel, _, window, cx| {
            if panel.busy() || panel.query.value(cx).is_empty() != clear_selection {
                return;
            }
            if clear_selection {
                panel.context.windows.clear_files();
                panel.context.selection = None;
                panel.context.unavailable = None;
                panel.error = None;
                panel.pressed = None;
                panel.filter(false, None);
                cx.notify();
            } else {
                panel.query.clear(window, cx);
            }
            panel.query.focus_handle(cx).focus(window, cx);
        }))
}

pub(in crate::library_ui) fn list(content: impl IntoElement) -> impl IntoElement {
    div()
        .id("command-options")
        .role(Role::ListBox)
        .aria_label(lesportal_ui::zh!("palette.title"))
        .size_full()
        .child(content)
}
