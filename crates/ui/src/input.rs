//! Kit text input with a shared, pixel-coverage frame.
mod frame;
#[cfg(windows)]
pub(crate) use frame::Scanline;

use crate::{
    CompactControlSize,
    design::{
        self, control_tokens,
        runtime::{HeightArea, StableHeight},
    },
};
use gpui_kit::{
    App, Div, Entity, IntoElement, MouseButton, RenderOnce, SharedString, Window, canvas,
    component::{
        ActiveTheme, Colorize, Icon, IconName, Sizable, Size,
        button::ButtonVariants,
        input::{self, InputState},
    },
    div,
    prelude::*,
};

/// A single-line Kit input. The editor keeps ownership of focus, text and accessibility.
#[derive(IntoElement)]
pub struct Input {
    state: Entity<InputState>,
    editor: input::Input,
    background: Option<design::ColorToken>,
    frame_height: Option<design::SizeToken>,
    radius: Option<design::RadiusToken>,
    compact: Option<CompactControlSize>,
    search_scale: Option<f32>,
    cleanable: bool,
    disabled: bool,
}

impl Input {
    pub fn new(state: &Entity<InputState>) -> Self {
        Self {
            state: state.clone(),
            editor: input::Input::new(state).appearance(false),
            background: None,
            frame_height: None,
            radius: None,
            compact: None,
            search_scale: None,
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

    /// Place an icon or other leading content inside the Kit editor's layout.
    pub fn prefix(mut self, prefix: impl IntoElement) -> Self {
        self.editor = self.editor.prefix(prefix);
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

    pub fn bg(mut self, color: design::ColorToken) -> Self {
        self.background = Some(color);
        self
    }

    /// Adjust the editor and its focus frame together for a window-specific control size.
    pub fn frame(mut self, height: design::SizeToken, radius: design::RadiusToken) -> Self {
        self.frame_height = Some(height);
        self.radius = Some(radius);
        self.compact = None;
        self.search_scale = None;
        self
    }

    /// The command bar owns the background and draws the focus rule below the editor.
    /// Small uses the same eight-DIP text inset as the multiline search editor.
    pub fn command_search(mut self, scale: f32) -> Self {
        self.search_scale = Some(scale);
        self
    }

    /// Keep the editor and IME native; presses in the extra margin focus the same editor.
    pub fn compact_frame(mut self, size: CompactControlSize, radius: design::RadiusToken) -> Self {
        self.frame_height = None;
        self.radius = Some(radius);
        self.compact = Some(size);
        self.search_scale = None;
        self
    }
}

impl RenderOnce for Input {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        design::runtime::check_window_rem(window, cx);
        if let Some(scale) = self.search_scale {
            let scale = design::runtime::text_scale(scale);
            let editor = design::query_text(
                self.editor.with_size(Size::Small).cleanable(self.cleanable),
                scale,
            );
            return div().w_full().child(
                Styled::h(
                    editor,
                    control_tokens::QUERY_MIN_HEIGHT.max(
                        design::TYPE_DIALOG_TITLE.line_height() * scale
                            + design::FIELD_GAP.pixels(),
                    ),
                )
                .px(Size::Small.input_px())
                .py_0(),
            );
        }
        let frame_state = window.use_keyed_state(
            ("input-corner-focus", self.state.entity_id()),
            cx,
            |_, cx| (cx.focus_handle().tab_stop(false), StableHeight::default()),
        );
        let scope = frame_state.read(cx).0.clone();
        let focused = !self.disabled
            && (self.state.read(cx).has_selection_focus(window, cx)
                || scope.contains_focused(window, cx));
        let theme = cx.theme();
        let fill = self
            .background
            .map(design::ColorToken::color)
            .unwrap_or_else(|| {
                if self.disabled {
                    theme
                        .input
                        .mix_oklab(theme.transparent, design::DISABLED_INPUT_FADE.value())
                        .opacity(design::DISABLED_OPACITY.value())
                } else {
                    theme.input_background()
                }
            });
        let stroke = if focused { theme.ring } else { theme.input };
        let radius = self.radius.unwrap_or(design::CONTROL_RADIUS);

        let state = self.state.read(cx);
        let multiline = state.is_multi_line();
        let compact = self.compact.filter(|_| !multiline);
        let height = self
            .compact
            .map(CompactControlSize::face_height)
            .or_else(|| self.frame_height.map(design::SizeToken::pixels));
        // Track the painted face, not the changing editor width or the clear button.
        // Switching layouts or requesting a different height starts a new baseline.
        let variant = (u64::from(compact.is_some()) << 32)
            | height.map_or(0, |h| u64::from(h.as_f32().to_bits()));
        let editor = self.editor.with_size(Size::Medium);
        let frame = div().relative().w_full().track_focus(&scope).child(
            canvas(
                move |bounds, window, cx| {
                    frame_state.read(cx).1.observe(
                        HeightArea::Input,
                        (!multiline && height.is_some()).then_some(bounds.size),
                        variant,
                        window,
                        cx,
                    );
                },
                move |bounds, (), window, _| {
                    frame::paint(bounds, radius, fill, stroke, focused, window);
                },
            )
            .absolute()
            .inset_0()
            .when(compact.is_some(), CompactControlSize::inset_face),
        );
        let Some(size) = compact else {
            let editor = match height {
                Some(height) if multiline => editor.h(height),
                // Kit's inherent h() applies only to multiline editors. Center
                // a full text line within the single-line control height.
                Some(height) => design::auxiliary(Styled::h(editor, height), 1.).py_0(),
                None => editor,
            };
            return frame.child(
                editor
                    .cleanable(self.cleanable)
                    .border(design::HAIRLINE.pixels())
                    .border_color(theme.transparent),
            );
        };

        // The editor and clear button each own their full-height target. Only the
        // horizontal padding needs a focus handler; it never overlays text or the icon.
        let editor = size.text(Styled::h(editor, size.target_height())).p_0();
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
                design::window_button(("clear-input", self.state.entity_id()))
                    .icon(Icon::new(IconName::Close))
                    .text()
                    .xsmall()
                    .tab_stop(false)
                    .w(design::TARGET_HEIGHT)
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
