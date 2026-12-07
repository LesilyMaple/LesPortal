//! Kit text input with a shared, pixel-coverage frame.
mod frame;

use gpui_kit::{
    App, Entity, Hsla, IntoElement, Pixels, RenderOnce, SharedString, Window, canvas,
    component::{
        ActiveTheme, Colorize, Sizable, Size,
        input::{Input as KitInput, InputState},
    },
    div,
    prelude::*,
};

/// A single-line Kit input. The editor keeps ownership of focus, text and accessibility.
#[derive(IntoElement)]
pub struct Input {
    state: Entity<InputState>,
    editor: KitInput,
    background: Option<Hsla>,
    radius: Option<Pixels>,
    disabled: bool,
}

impl Input {
    pub fn new(state: &Entity<InputState>) -> Self {
        Self {
            state: state.clone(),
            editor: KitInput::new(state).appearance(false),
            background: None,
            radius: None,
            disabled: false,
        }
    }

    pub fn aria_label(mut self, label: impl Into<SharedString>) -> Self {
        self.editor = self.editor.aria_label(label);
        self
    }

    pub fn on_paste(
        mut self,
        handler: impl Fn(&gpui_kit::ClipboardItem, &mut Window, &mut App) -> bool + 'static,
    ) -> Self {
        self.editor = self.editor.on_paste(handler);
        self
    }

    pub fn cleanable(mut self, cleanable: bool) -> Self {
        self.editor = self.editor.cleanable(cleanable);
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self.editor = self.editor.disabled(disabled);
        self
    }

    pub fn bg(mut self, color: Hsla) -> Self {
        self.background = Some(color);
        self
    }

    /// Adjust the editor and its focus frame together for a window-specific control size.
    pub fn frame(mut self, height: Pixels, radius: Pixels) -> Self {
        self.editor = self.editor.h(height);
        self.radius = Some(radius);
        self
    }
}

impl Sizable for Input {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.editor = self.editor.with_size(size);
        self
    }
}

impl RenderOnce for Input {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scope = window
            .use_keyed_state(
                ("input-corner-focus", self.state.entity_id()),
                cx,
                |_, cx| cx.focus_handle().tab_stop(false),
            )
            .read(cx)
            .clone();
        let focused = !self.disabled
            && (self.state.read(cx).has_selection_focus(window, cx)
                || scope.contains_focused(window, cx));
        let theme = cx.theme();
        let fill = self.background.unwrap_or_else(|| {
            if self.disabled {
                theme.input.mix_oklab(theme.transparent, 0.8).opacity(0.5)
            } else {
                theme.input_background()
            }
        });
        let stroke = if focused { theme.ring } else { theme.input };
        let radius = self.radius.unwrap_or(theme.radius);

        div()
            .relative()
            .w_full()
            .track_focus(&scope)
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        frame::paint(bounds, radius, fill, stroke, focused, window);
                    },
                )
                .absolute()
                .inset_0(),
            )
            // Reserve the same border space as the Kit input so text and click targets stay put.
            .child(self.editor.border_1().border_color(theme.transparent))
    }
}
