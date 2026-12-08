//! Kit text input with a shared, pixel-coverage frame.
mod frame;

use crate::CompactControlSize;
use gpui_kit::{
    App, Div, Entity, Hsla, IntoElement, MouseButton, Pixels, RenderOnce, SharedString, Window,
    canvas,
    component::{
        ActiveTheme, Colorize, Icon, IconName, Sizable, Size,
        button::{Button, ButtonVariants},
        input::{Input as KitInput, InputState},
    },
    div,
    prelude::*,
    px,
};

/// A single-line Kit input. The editor keeps ownership of focus, text and accessibility.
#[derive(IntoElement)]
pub struct Input {
    state: Entity<InputState>,
    editor: KitInput,
    background: Option<Hsla>,
    frame_height: Option<Pixels>,
    radius: Option<Pixels>,
    compact: Option<CompactControlSize>,
    cleanable: bool,
    disabled: bool,
}

impl Input {
    pub fn new(state: &Entity<InputState>) -> Self {
        Self {
            state: state.clone(),
            editor: KitInput::new(state).appearance(false),
            background: None,
            frame_height: None,
            radius: None,
            compact: None,
            cleanable: false,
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
        self.cleanable = cleanable;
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
        self.frame_height = Some(height);
        self.radius = Some(radius);
        self.compact = None;
        self
    }

    /// Keep the editor and IME native; presses in the extra margin focus the same editor.
    pub fn compact_frame(self, size: CompactControlSize, radius: Pixels) -> Self {
        let mut input = self.frame(size.face_height(), radius);
        input.compact = Some(size);
        input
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

        let state = self.state.read(cx);
        let multiline = state.is_multi_line();
        let compact = self.compact.filter(|_| !multiline);
        let frame = div().relative().w_full().track_focus(&scope).child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    frame::paint(bounds, radius, fill, stroke, focused, window);
                },
            )
            .absolute()
            .inset_0()
            .when(compact.is_some(), |canvas| {
                canvas
                    .top(CompactControlSize::MARGIN)
                    .bottom(CompactControlSize::MARGIN)
            }),
        );
        let Some(size) = compact else {
            let editor = match self.frame_height {
                Some(height) if multiline => self.editor.h(height),
                // Kit's inherent h() applies only to multiline editors.
                Some(height) => Styled::h(self.editor, height),
                None => self.editor,
            };
            return frame.child(
                editor
                    .cleanable(self.cleanable)
                    .border_1()
                    .border_color(theme.transparent),
            );
        };

        // The editor and clear button each own their full-height target. Only the
        // horizontal padding needs a focus handler; it never overlays text or the icon.
        let editor = Styled::h(self.editor, size.target_height())
            .text_size(size.text_size())
            .line_height(size.line_height())
            .p_0();
        let presentation = state.presentation();
        let show_clear = self.cleanable
            && !self.disabled
            && !presentation.is_loading()
            && presentation.is_editable()
            && state.text().len() > 0;
        let mut target = frame
            .flex()
            .items_center()
            .h(size.target_height())
            .child(input_margin(&self.state, self.disabled))
            .child(div().flex_1().min_w_0().child(editor));
        if show_clear {
            target = target.child(
                Button::new(("clear-input", self.state.entity_id()))
                    .icon(Icon::new(IconName::Close))
                    .text()
                    .xsmall()
                    .tab_stop(false)
                    .w(px(44.))
                    .h(size.target_height())
                    .accessibility_label(zh!("input.clear"))
                    .on_click(move |_, window, cx| {
                        self.state.update(cx, |state, cx| {
                            state.clean(window, cx);
                            state.focus(window, cx);
                        })
                    }),
            );
        } else {
            target = target.child(input_margin(&self.state, self.disabled));
        }
        target
    }
}

fn input_margin(state: &Entity<InputState>, disabled: bool) -> Div {
    let state = state.clone();
    div()
        .flex_shrink_0()
        .w(Size::Medium.input_px())
        .h_full()
        .when(!disabled, |margin| {
            margin
                .cursor_text()
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    state.update(cx, |state, cx| state.focus(window, cx));
                    if window.last_input_was_touch() {
                        window.request_virtual_keyboard();
                    }
                    window.prevent_default();
                })
        })
}
