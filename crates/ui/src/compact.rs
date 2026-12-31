use crate::design::{self, Disableable};
use std::cell::Cell;

use gpui_kit::{
    App, BoxShadow, Div, ElementId, IntoElement, Pixels, SharedString, Window, WindowId,
    component::{
        ActiveTheme, FocusableExt,
        button::{Button, ButtonCustomVariant, ButtonVariants},
    },
    div,
    prelude::*,
};

pub use crate::design::{
    CONTROL_RADIUS as MAIN_CONTROL_RADIUS, PANEL_RADIUS as PANEL_CONTROL_RADIUS,
};

// The Host has one main window. A retained frame can render just a row or
// dialog without visiting WindowFrame. Keep its tokens across those draws.
thread_local! {
    static MAIN_WINDOW: Cell<Option<WindowId>> = const { Cell::new(None) };
    static BUTTON_FOCUS: Cell<Option<(design::ColorToken, design::ColorToken)>> = const { Cell::new(None) };
}

pub(super) fn mark_main_window(window: &Window) {
    let id = Some(window.window_handle().window_id());
    if MAIN_WINDOW.replace(id) != id {
        BUTTON_FOCUS.set(None);
    }
}

pub(super) fn is_main_window(window: &Window) -> bool {
    MAIN_WINDOW.get() == Some(window.window_handle().window_id())
}

pub(super) fn prepare_button_focus(window: &Window, cx: &mut App) {
    if !is_main_window(window) {
        return;
    }
    // Activation and theme changes force full redraws. GPUI evaluates the
    // keyboard/pointer condition itself when applying focus_visible.
    BUTTON_FOCUS.set(window.is_window_active().then(|| {
        (
            design::ColorToken::focus_color(cx),
            design::ColorToken::contrast_color(cx),
        )
    }));
}

pub fn main_window_button(id: impl Into<ElementId>) -> Button {
    design::window_button(id).focus_ring(false).when_some(
        BUTTON_FOCUS.get(),
        |button, (ring, contrast)| {
            // Keep Kit's Tab stops and restored focus. GPUI hides focus-visible
            // on pointer input. Both strokes stay inside even a clipped row;
            // the inner one contrasts with primary fills that match the ring.
            button.focus_visible(|s| {
                let mut strokes = design::inset_focus(contrast);
                strokes.push(
                    BoxShadow::new(Pixels::ZERO, Pixels::ZERO, ring.color())
                        .spread_radius(design::HAIRLINE.pixels())
                        .inset(),
                );
                s.border_color(design::TRANSPARENT).shadow(strokes)
            })
        },
    )
}

/// Desktop controls keep a four-DIP pointer margin above and below their visible face.
#[derive(Clone, Copy)]
pub struct CompactControlSize {
    text_scale: f32,
}

impl CompactControlSize {
    pub fn new(text_scale: f32) -> Self {
        Self {
            text_scale: design::runtime::text_scale(text_scale),
        }
    }

    pub fn text_size(self) -> Pixels {
        design::TYPE_AUXILIARY.size() * self.text_scale
    }

    pub fn line_height(self) -> Pixels {
        design::TYPE_AUXILIARY.line_height() * self.text_scale
    }

    fn line_height_growth(self) -> Pixels {
        self.line_height() - design::TYPE_AUXILIARY.line_height()
    }

    pub fn face_height(self) -> Pixels {
        design::CONTROL_HEIGHT.pixels() + self.line_height_growth()
    }

    pub fn target_height(self) -> Pixels {
        design::TARGET_HEIGHT.pixels() + self.line_height_growth()
    }

    pub(crate) fn text<T: Styled>(self, value: T) -> T {
        design::auxiliary(value, self.text_scale)
    }

    /// Insets apply to the painted face only, never to the Kit event target.
    pub(crate) fn inset_face<T: Styled>(face: T) -> T {
        face.top(design::COMPACT_INSET)
            .bottom(design::COMPACT_INSET)
    }
}

#[derive(Clone, Copy)]
pub enum CompactButtonStyle {
    Primary,
    Outline,
}

/// The Kit button owns the full target, navigation, name and clicks. Only its paint
/// is inset, so a dropdown can use the same trigger as a regular button.
pub fn compact_button<E: IntoElement>(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    style: CompactButtonStyle,
    disabled: bool,
    size: CompactControlSize,
    cx: &App,
    configure: impl FnOnce(Button) -> E,
) -> Div {
    const GROUP: &str = "compact-button-target";
    let id = id.into();
    let label = label.into();
    let theme = cx.theme();
    let (fill, hover, pressed, stroke, foreground) = match style {
        CompactButtonStyle::Primary => (
            theme.button_primary,
            theme.button_primary_hover,
            theme.button_primary_active,
            theme.button_primary,
            theme.button_primary_foreground,
        ),
        CompactButtonStyle::Outline => (
            theme.input_background(),
            theme.secondary_hover,
            theme.secondary_active,
            theme.input,
            theme.foreground,
        ),
    };
    let surface = div()
        .id((id.clone(), "face"))
        .absolute()
        .inset_0()
        .map(CompactControlSize::inset_face)
        .rounded(MAIN_CONTROL_RADIUS)
        .border(design::HAIRLINE.pixels())
        .border_color(stroke)
        .bg(fill)
        .when(disabled, |face| {
            face.opacity(design::DISABLED_OPACITY.value())
        })
        .when(!disabled, |face| {
            face.group_hover(GROUP, |s| s.bg(hover))
                .group_active(GROUP, |s| s.bg(pressed))
        });
    let button = main_window_button(id)
        .custom(ButtonCustomVariant::new(cx).foreground(foreground))
        .h(size.target_height())
        .min_w(design::TARGET_HEIGHT)
        .border(design::FOCUS_WIDTH.pixels())
        .border_color(theme.transparent)
        .shadow_none()
        .disabled(disabled)
        .accessibility_label(label.clone())
        .child(size.text(div()).whitespace_nowrap().child(label));
    div()
        .relative()
        .group(GROUP)
        .flex()
        .flex_col()
        .min_w(design::TARGET_HEIGHT)
        .when(disabled, |target| {
            // Kit popovers listen for a press on a wrapper outside their trigger.
            target.capture_any_mouse_down(|_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
        })
        .child(surface)
        .child(configure(button))
}
