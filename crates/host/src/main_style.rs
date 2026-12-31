//! Main-window adapters. Shared controls and reading surfaces live in lesportal-ui.
use gpui_kit::{
    App, Context, ElementId, Empty, Global, Window, WindowId,
    base::{Root, RootPlugin},
    component::button::Button,
    prelude::*,
};
use lesportal_ui::design;
pub(crate) use lesportal_ui::design::{
    CARD_PADDING, CONTROL_HEIGHT, CONTROL_RADIUS, PAGE_PADDING, ROW_MIN_HEIGHT, Surfaces, input,
};

struct MainWindowId(WindowId);
impl Global for MainWindowId {}

struct MainTypography {
    is_main: bool,
}

/// Kit builds the application view before constructing its Root. Identify the
/// main window here, so later palette and result windows keep the Kit theme.
pub(crate) fn install(window: &Window, cx: &mut App) {
    cx.set_global(MainWindowId(window.window_handle().window_id()));
    Root::register_plugin(cx, |window, cx| MainTypography {
        is_main: window.window_handle().window_id() == cx.global::<MainWindowId>().0,
    });
}

impl RootPlugin for MainTypography {
    fn prepare(&mut self, window: &mut Window, _: &mut Context<Self>) {
        // Run after Kit resets rem, before Fast records any subtree's layout.
        // Rendering just the dialog can skip the main content view entirely.
        if self.is_main {
            design::prepare_main_window(window);
        }
    }

    fn has_open_layers(&self, _: &App) -> bool {
        false
    }
}

impl Render for MainTypography {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

pub(crate) fn button(id: impl Into<ElementId>) -> Button {
    lesportal_ui::main_window_button(id).h(CONTROL_HEIGHT)
}

pub(crate) fn back_button(id: impl Into<ElementId>, destination: &'static str) -> Button {
    design::back_button(button(id), destination)
}
