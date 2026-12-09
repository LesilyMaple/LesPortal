//! Main-window metrics and reading surfaces. Detached windows keep their Kit theme.
use gpui_kit::{
    App, Div, ElementId, Entity, Hsla, Pixels, Window,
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
pub(crate) use lesportal_ui::MAIN_CONTROL_RADIUS as CONTROL_RADIUS;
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
    lesportal_ui::main_window_button(id).h(CONTROL_HEIGHT)
}

pub(crate) fn input(state: &Entity<InputState>) -> lesportal_ui::Input {
    style_input(lesportal_ui::Input::new(state))
}

pub(crate) fn style_input(input: lesportal_ui::Input) -> lesportal_ui::Input {
    input.frame(CONTROL_HEIGHT, CONTROL_RADIUS)
}

#[derive(Clone, Copy)]
pub(crate) struct Surfaces {
    pub(crate) glass: bool,
    card_fill: Hsla,
    pub(crate) list: Hsla,
    pub(crate) badge: Hsla,
}

impl Surfaces {
    pub(crate) fn for_window(window: &Window, cx: &App) -> Self {
        let theme = cx.theme();
        let Some(backdrop_tint) = lesportal_ui::window_backdrop_tint(window, cx) else {
            return Self {
                glass: false,
                card_fill: theme.popover,
                list: theme.colors.list,
                badge: theme.muted,
            };
        };

        // Composite over the tint already painted by WindowFrame. A thinner system
        // frost needs more backing beneath secondary text than the default frost.
        let outer_tint = backdrop_tint.a;
        let coverage = if theme.is_dark() { 0.81 } else { 0.90 };
        let card_alpha = ((coverage - outer_tint) / (1. - outer_tint)).clamp(0.28, 0.84);
        Self {
            glass: true,
            card_fill: theme.background.alpha(card_alpha),
            list: theme.colors.list.alpha(0.28),
            badge: theme.foreground.alpha(0.08),
        }
    }

    pub(crate) fn card(self, cx: &App) -> Div {
        let theme = cx.theme();
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .gap_3()
            .p(CARD_PADDING)
            .rounded(CARD_RADIUS)
            .bg(self.card_fill)
            .border_1()
            .border_color(if self.glass {
                theme.foreground.alpha(0.15)
            } else {
                theme.border
            })
    }
}
