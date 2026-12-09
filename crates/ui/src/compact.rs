use gpui_kit::{
    App, Div, ElementId, IntoElement, Pixels, SharedString,
    component::{
        ActiveTheme, Disableable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
    },
    div,
    prelude::*,
    px,
};

/// Main-window controls have a tighter radius than standalone plugin windows.
pub const MAIN_CONTROL_RADIUS: Pixels = px(6.);

pub fn main_window_button(id: impl Into<ElementId>) -> Button {
    Button::new(id).rounded(MAIN_CONTROL_RADIUS)
}

/// Desktop controls keep a four-DIP pointer margin above and below their visible face.
#[derive(Clone, Copy)]
pub struct CompactControlSize {
    text_scale: f32,
}

impl CompactControlSize {
    pub fn new(text_scale: f32) -> Self {
        Self {
            text_scale: text_scale.max(1.),
        }
    }

    pub fn text_size(self) -> Pixels {
        px(14. * self.text_scale)
    }

    pub fn line_height(self) -> Pixels {
        px(20. * self.text_scale)
    }

    pub fn face_height(self) -> Pixels {
        px(16.) + self.line_height()
    }

    pub fn target_height(self) -> Pixels {
        self.face_height() + Self::MARGIN * 2.
    }

    pub(crate) const MARGIN: Pixels = px(4.);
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
        .top(CompactControlSize::MARGIN)
        .bottom(CompactControlSize::MARGIN)
        .rounded(MAIN_CONTROL_RADIUS)
        .border_1()
        .border_color(stroke)
        .bg(fill)
        .when(disabled, |face| face.opacity(0.5))
        .when(!disabled, |face| {
            face.group_hover(GROUP, |s| s.bg(hover))
                .group_active(GROUP, |s| s.bg(pressed))
        });
    let button = main_window_button(id)
        .custom(ButtonCustomVariant::new(cx).foreground(foreground))
        .h(size.target_height())
        .min_w(px(44.))
        .border_2()
        .border_color(theme.transparent)
        .shadow_none()
        .disabled(disabled)
        .accessibility_label(label.clone())
        .child(
            div()
                .text_size(size.text_size())
                .line_height(size.line_height())
                .whitespace_nowrap()
                .child(label),
        );
    div()
        .relative()
        .group(GROUP)
        .flex()
        .flex_col()
        .min_w(px(44.))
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
