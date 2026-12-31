//! Navigation and segmented choices. Host routes and events stay with the caller.
use super::{tokens::sidebar, *};
use gpui_kit::{
    Axis,
    component::{Icon, button::ButtonGroup},
};

/// Fixed and scrolling sections of the sidebar use the same entry spacing.
pub fn navigation_group() -> Div {
    field().gap(space::XXS)
}

pub struct NavigationItem {
    pub glyph: Icon,
    pub label: String,
    pub description: String,
    pub selected: bool,
    /// Plugin runtime state. Its settings remain reachable even when stopped.
    pub enabled: bool,
    pub attention: bool,
    pub update: bool,
}

impl NavigationItem {
    pub fn button(self, id: impl Into<ElementId>, compact: bool, scale: f32, cx: &App) -> Button {
        let Self {
            glyph,
            label,
            description,
            selected,
            enabled,
            attention,
            update,
        } = self;
        let scale = super::runtime::text_scale(scale);
        let line = NAV_LINE_HEIGHT * if compact { 1. } else { scale };
        let child = inline_row()
            .relative()
            .w_full()
            .h(line)
            .gap(sidebar::GAP)
            .when(selected, |v| {
                v.child(selection_marker(
                    sidebar::MARKER_HEIGHT,
                    line,
                    space::ZERO,
                    cx,
                ))
            })
            .when(!compact, |v| v.pl(sidebar::INSET))
            .when(compact, |v| v.justify_center())
            .child(glyph.size(NAV_ICON_SIZE).text_color(if !enabled {
                cx.theme()
                    .muted_foreground
                    .opacity(sidebar::INACTIVE_ICON_OPACITY.value())
            } else if selected {
                cx.theme().sidebar_accent_foreground
            } else {
                cx.theme().muted_foreground
            }))
            .when(!compact, |v| {
                v.child(
                    navigation_text(div(), scale)
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .when(!enabled, |t| t.text_color(cx.theme().muted_foreground))
                        .when(selected, |t| t.font_weight(crate::design::WEIGHT_STRONG))
                        .child(label),
                )
            })
            .when(update && compact, |v| {
                v.child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .size(sidebar::UPDATE_DOT)
                        .rounded_full()
                        .bg(cx.theme().ring),
                )
            })
            .when(attention, |v| {
                v.child(
                    div()
                        .flex()
                        .items_center()
                        .when(compact, |d| d.absolute().right_0().top_0())
                        .child(
                            Icon::new(gpui_kit::assets::IconName::CircleAlert)
                                .size(if compact {
                                    sidebar::COMPACT_ALERT
                                } else {
                                    sidebar::ALERT
                                })
                                .text_color(cx.theme().danger),
                        ),
                )
            });
        crate::main_window_button(id)
            .rounded(sidebar::RADIUS)
            .ghost()
            .h(sidebar::MIN_HEIGHT.max(line + COMPACT_INSET * 2. + HAIRLINE * 2.))
            .w_full()
            .flex_shrink_0()
            .px(if compact { space::XXS } else { sidebar::INSET })
            .when(selected, |v| {
                v.bg(cx.theme().sidebar_accent)
                    .text_color(cx.theme().sidebar_accent_foreground)
            })
            .selected(selected)
            .toggled(selected)
            .accessibility_label(description.clone())
            .tooltip(description)
            .child(child)
    }
}
pub fn segmented(id: &'static str, width: Pixels, vertical: bool, cx: &App) -> ButtonGroup {
    // A group-level variant would override the row state colors of every segment.
    ButtonGroup::new(id)
        .w(width)
        .when(vertical, |group| group.layout(Axis::Vertical))
        .rounded(CONTROL_RADIUS)
        .bg(RowColors::new(cx).hover)
}
pub fn segment(
    id: impl Into<ElementId>,
    title: &str,
    label: &'static str,
    selected: bool,
    vertical: bool,
    size: crate::CompactControlSize,
    cx: &App,
) -> Button {
    filter_control(crate::main_window_button(id), selected, cx)
        .h(size.face_height())
        .px(COMPACT_INSET)
        .when(vertical, |b| b.w_full())
        .when(!vertical, |b| b.flex_1().min_w_0())
        .accessibility_label(format!("{title} · {label}"))
        .child(
            size.text(div())
                .when(selected, |t| t.font_weight(crate::design::WEIGHT_STRONG))
                .child(label),
        )
}
