//! LesPortal layout and interaction tokens. All metrics are logical pixels.
//! Theme colors come from the window's Kit theme, including in plugin processes.
mod tokens;
pub use tokens::*;
pub(crate) mod control_tokens;
mod controls;
#[cfg(windows)]
mod dialog_composition;
#[cfg(windows)]
pub(crate) mod icon_tokens;
mod layout;
pub mod media;
mod media_tokens;
mod motion;
mod navigation;
mod panel;
mod row;
pub(crate) mod runtime;
mod typography;
mod widgets;
pub(crate) mod window_tokens;

pub use controls::*;
#[cfg(windows)]
pub use dialog_composition::DialogComposition;
pub use layout::*;
pub use motion::*;
pub use navigation::*;
pub use panel::*;
pub use row::*;
pub use runtime::{
    DialogLayout, ListSegment, SplitContent, install_ui_diagnostics, split_list,
    split_list_segment, take_ui_diagnostic,
};
pub use typography::*;
pub use widgets::*;

use gpui_kit::{
    App, BoxShadow, Div, ElementId, Hsla, Pixels, StatefulInteractiveElement, Styled,
    component::{
        ActiveTheme, FocusableExt, Selectable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        checkbox::Checkbox,
        list::ListItem,
    },
    div,
    prelude::*,
    px,
};

/// Give the *parent* of the targets a uniform inset. Virtual lists keep their
/// own row stride and may apply LIST_INSET to their outer viewport instead.
pub fn inset_list<E: Styled>(container: E) -> E {
    let mut frame = container.p(LIST_INSET).gap(ROW_GAP).rounded(CARD_RADIUS);
    if !runtime::list_frame(&mut frame, ListSegment::SINGLE) {
        return frame.p(LIST_INSET).gap(ROW_GAP).rounded(CARD_RADIUS);
    }
    frame
}

pub fn inset_focus(color: ColorToken) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(Pixels::ZERO, Pixels::ZERO, color.color())
            .spread_radius(FOCUS_WIDTH.pixels())
            .inset(),
    ]
}

fn selection_surface<E: Styled>(row: E, selected: bool, colors: RowColors) -> E {
    let row = row.rounded(ROW_RADIUS);
    if selected {
        row.bg(colors.selected)
    } else {
        row
    }
}

fn pressed_and_focus<E: StatefulInteractiveElement>(row: E, colors: RowColors) -> E {
    row.active(|s| s.bg(colors.pressed))
        .focus_visible(|s| s.shadow(inset_focus(colors.focus)))
}

/// Enabled primary action. Kit owns hover and selection. The caller supplies
/// the accessible name, role, focus handling and action for its particular row.
pub fn inset_row(id: impl Into<ElementId>, cx: &App) -> ListRow {
    list_row(id, false, false, cx)
}

/// Disabled ListItems do not draw Kit's selected fill. Retain the current
/// item without installing a press listener, hover, or pointer cursor.
pub fn list_row(id: impl Into<ElementId>, selected: bool, disabled: bool, _cx: &App) -> ListRow {
    ListRow::new(
        ListItem::new(id),
        runtime::contract::row_state(selected, disabled),
    )
}

/// Enabled custom target. Keep selected fill on hover and paint keyboard
/// focus inside the bounds so clipping and focus never change the layout.
fn row_states<E: Styled + StatefulInteractiveElement>(row: E, selected: bool, cx: &App) -> E {
    let colors = RowColors::new(cx);
    let state = runtime::contract::row_state(selected, false);
    let row = selection_surface(row, state.selected, colors);
    let row = row.hover(|s| if state.hover { s.bg(colors.hover) } else { s });
    pressed_and_focus(row, colors)
}

/// A full-row check target. Keep Kit's semantics and key bindings, with a
/// single inset outline. Inline checkboxes retain the stock indicator.
pub fn check_surface(
    id: impl Into<ElementId>,
    selected: bool,
    disabled: bool,
    layout: CheckLayout,
    cx: &App,
) -> CheckSurface {
    let state = runtime::contract::row_state(selected, disabled);
    let control = checkbox(id)
        .checked(state.selected)
        .disabled(!state.interactive)
        .tab_stop(state.interactive)
        .items_center();
    let control = if state.interactive {
        row_states(control.focus_ring(false), state.selected, cx)
    } else {
        selection_surface(control, state.selected, RowColors::new(cx))
    };
    CheckSurface::new(control, layout, state.interactive)
}

/// Standalone and floating tools retain Kit's focus ring even without a WindowFrame.
pub fn window_button(id: impl Into<ElementId>) -> Button {
    Button::new(id).rounded(CONTROL_RADIUS).cursor_pointer()
}

/// Opaque controls on top of user content. Keep any drag or capture handlers
/// already installed on the panel and leave the underlying canvas untouched.
pub fn floating_toolbar(panel: Div, cx: &App) -> Div {
    let theme = cx.theme();
    panel
        .flex()
        .items_center()
        .p(COMPACT_INSET)
        .rounded(TOOLBAR_RADIUS)
        .border(HAIRLINE.pixels())
        .border_color(theme.border)
        .bg(dialog_background(cx))
        .text_color(theme.popover_foreground)
}

/// Use the same selection, hover and press surfaces on Kit buttons and rows.
/// The native button still owns disabled/loading suppression and accessibility.
pub fn filter_control(button: Button, selected: bool, cx: &App) -> Button {
    let colors = RowColors::new(cx);
    let state = runtime::contract::row_state(selected, false);
    let variant = ButtonCustomVariant::new(cx)
        .hover(if state.hover {
            colors.hover.color()
        } else {
            colors.selected.color()
        })
        .active(if selected {
            colors.selected.color()
        } else {
            colors.pressed.color()
        });
    button
        .custom(variant)
        .selected(selected)
        .toggled(selected)
        .when(selected, |b| b.bg(colors.selected))
}

pub fn filter_button(id: impl Into<ElementId>, selected: bool, cx: &App) -> Button {
    filter_control(
        crate::main_window_button(id).h(CONTROL_HEIGHT),
        selected,
        cx,
    )
}

/// Both navigation and result rows use an inset, centered current-item marker.
fn selection_marker(height: Pixels, parent: Pixels, left: SpacingToken, cx: &App) -> Div {
    div()
        .absolute()
        .left(left)
        .top((parent - height) * 0.5)
        .w(MARKER_WIDTH)
        .h(height)
        .rounded_full()
        .bg(cx.theme().ring)
}

/// Non-interactive label/control pair. Only its actual controls have state layers.
pub fn form_row() -> Div {
    div()
        .flex()
        .min_w_0()
        .items_center()
        .justify_between()
        .gap(GROUP_GAP)
}

pub fn field() -> Div {
    div().flex().flex_col().min_w_0().gap(FIELD_GAP)
}

/// One reading surface per group. Nested controls supply their own feedback.
pub fn card(fill: ColorToken, stroke: ColorToken) -> Div {
    group()
        .p(CARD_PADDING)
        .rounded(CARD_RADIUS)
        .bg(fill)
        .border(HAIRLINE.pixels())
        .border_color(stroke.color())
}

#[cfg(windows)]
mod drawing;
#[cfg(windows)]
pub use drawing::*;

#[cfg(windows)]
mod native;
#[cfg(windows)]
pub use native::*;
