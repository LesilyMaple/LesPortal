//! Inline colour controls for the appearance-aware picker. Keep a single Kit
//! HSL editor mounted for the active paint. Alpha isn't part of the RGB
//! contract: transparent is an explicit choice for the background only.
use super::*;
use crate::design::icon_tokens as tokens;
use crate::{IconAppearance, IconPaint, IconPreset, IconRgb, IconStyle, IconSurface};
use gpui_kit::component::{
    Icon, IconName,
    color_picker::{ColorPickerEvent, ColorPickerState},
};

#[derive(Clone, Copy, PartialEq)]
enum Field {
    Foreground,
    Background,
}

impl Field {
    fn name(self) -> &'static str {
        match self {
            Self::Foreground => zh!("icons.foreground"),
            Self::Background => zh!("icons.background"),
        }
    }

    fn paint(self, style: &mut IconStyle) -> &mut IconPaint {
        match self {
            Self::Foreground => &mut style.foreground,
            Self::Background => &mut style.background,
        }
    }

    fn current(self, style: IconStyle) -> IconPaint {
        match self {
            Self::Foreground => style.foreground,
            Self::Background => style.background,
        }
    }

    fn raw(self, appearance: &IconAppearance, cx: &App) -> Option<u32> {
        let paint = self.current(appearance.style);
        let preset = match paint {
            IconPaint::Custom(color) => return Some(color.value()),
            IconPaint::Transparent => return None,
            IconPaint::Preset(preset) => preset,
            IconPaint::Auto | IconPaint::Inherit => match &appearance.choice {
                IconChoice::Builtin(id) => IconPreset::for_icon(id),
                _ => return None,
            },
        };
        let (ink, background) = preset.pair(cx.theme().is_dark());
        Some(match self {
            Self::Foreground => ink,
            Self::Background => background,
        })
    }
}

pub(super) struct ColorPanel {
    pub(super) style: IconStyle,
    inherited: IconStyle,
    field: Field,
    expanded: bool,
    invalid: bool,
    // An empty HEX field can stand for transparent, inherited or automatic
    // paint. Remember the local choice across edits to this field only.
    empty_paint: Option<IconPaint>,
    sync: bool,
    dark: bool,
    kit: Entity<ColorPickerState>,
    hex: Entity<InputState>,
}

fn parse_rgb(text: &str) -> Option<IconRgb> {
    let text = text.trim();
    let digits = text.strip_prefix('#').unwrap_or(text);
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok().map(IconRgb::new)
}

fn from_hsl(color: Hsla) -> u32 {
    let c = color.to_rgb();
    let byte = |v: f32| (v.clamp(0., 1.) * 255.).round() as u32;
    byte(c.r) << 16 | byte(c.g) << 8 | byte(c.b)
}

impl ColorPanel {
    fn new(
        style: IconStyle,
        inherited: IconStyle,
        w: &mut Window,
        cx: &mut Context<IconPicker>,
    ) -> Self {
        let kit = cx.new(|cx| ColorPickerState::new(w, cx));
        let hex = cx.new(|cx| InputState::new(w, cx).placeholder("#RRGGBB"));
        cx.subscribe_in(&kit, w, |view, _, event: &ColorPickerEvent, w, cx| {
            if let ColorPickerEvent::Change(Some(color)) = event
                && let Some(panel) = &mut view.colors
                && panel.expanded
            {
                let raw = from_hsl(*color);
                *panel.field.paint(&mut panel.style) = IconPaint::Custom(IconRgb::new(raw));
                panel.empty_paint = None;
                panel.invalid = false;
                // Don't reset the other sliders when dragging through grey or black.
                panel.write_hex(raw, w, cx);
                cx.notify();
            }
        })
        .detach();
        cx.subscribe_in(&hex, w, |view, input, event: &InputEvent, w, cx| {
            let Some(panel) = &mut view.colors else {
                return;
            };
            if !panel.expanded {
                return;
            }
            match event {
                InputEvent::Change => {
                    let text = input.read(cx).value();
                    if let Some(color) = parse_rgb(text.as_str()) {
                        panel.invalid = false;
                        *panel.field.paint(&mut panel.style) = IconPaint::Custom(color);
                        panel
                            .kit
                            .update(cx, |s, cx| s.set_value(rgb(color.value()), w, cx));
                    } else if text.is_empty()
                        && let Some(paint) = panel.empty_paint
                    {
                        *panel.field.paint(&mut panel.style) = paint;
                        panel.invalid = false;
                        panel.sync = true;
                    } else {
                        panel.invalid = true;
                    }
                    cx.notify();
                }
                InputEvent::Blur | InputEvent::PressEnter { .. } if !panel.invalid => {
                    if let Some(color) = parse_rgb(input.read(cx).value().as_str()) {
                        panel.write_hex(color.value(), w, cx);
                    }
                }
                _ => {}
            }
        })
        .detach();
        Self {
            style,
            inherited,
            field: Field::Foreground,
            expanded: false,
            invalid: false,
            empty_paint: None,
            sync: true,
            dark: cx.theme().is_dark(),
            kit,
            hex,
        }
    }

    fn write_hex(&self, raw: u32, w: &mut Window, cx: &mut App) {
        self.hex
            .update(cx, |s, cx| s.set_value(format!("#{raw:06X}"), w, cx));
    }

    // Only resynchronise on explicit edits. Derived contrast corrections must
    // never enter the persisted style or overwrite what the user is typing.
    fn refresh(&mut self, appearance: &IconAppearance, w: &mut Window, cx: &mut App) {
        // A theme switch can change the raw preset while this editor is open.
        // Leave partial input and explicit HEX values alone.
        let dark = cx.theme().is_dark();
        if self.dark != dark {
            self.dark = dark;
            self.sync |= !self.invalid
                && !matches!(self.field.current(appearance.style), IconPaint::Custom(_));
        }
        if !self.expanded || !self.sync {
            return;
        }
        self.sync = false;
        let raw = self.field.raw(appearance, cx);
        self.empty_paint = raw.is_none().then(|| self.field.current(self.style));
        let base = raw.unwrap_or_else(|| from_hsl(cx.theme().colors.list));
        self.kit.update(cx, |s, cx| s.set_value(rgb(base), w, cx));
        if let Some(raw) = raw {
            self.write_hex(raw, w, cx);
        } else if !self.hex.read(cx).value().is_empty() {
            self.hex.update(cx, |s, cx| s.set_value("", w, cx));
        }
    }

    pub(super) fn selection_changed(&mut self, image: bool) {
        if image && self.field == Field::Foreground {
            self.field = Field::Background;
            self.invalid = false;
        }
        self.sync = !self.invalid;
    }

    pub(super) fn reset(&mut self) {
        self.style = IconStyle::default();
        self.expanded = false;
        self.invalid = false;
    }
}

impl IconPicker {
    /// Edit an appearance override without flattening inherited values.
    /// On IconEvent::Apply read appearance() to commit both the glyph and style.
    pub fn new_styled(
        current: IconAppearance,
        inherited: IconAppearance,
        reset_label: &'static str,
        history: IconHistory,
        main: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut picker = Self::new(
            current.choice,
            inherited.choice,
            reset_label,
            history,
            main,
            w,
            cx,
        );
        let mut panel = ColorPanel::new(current.style, inherited.style, w, cx);
        panel.selection_changed(picker.is_image());
        picker.colors = Some(panel);
        picker
    }

    pub fn appearance(&self) -> IconAppearance {
        IconAppearance {
            choice: self.chosen.clone(),
            style: self
                .colors
                .as_ref()
                .map(|panel| panel.style)
                .unwrap_or_default(),
        }
    }

    fn resolved(&self) -> IconAppearance {
        self.appearance().resolved(&IconAppearance {
            choice: self.inherited.clone(),
            style: self
                .colors
                .as_ref()
                .map(|panel| panel.inherited)
                .unwrap_or_default(),
        })
    }

    pub(super) fn invalid_color(&self) -> bool {
        self.colors.as_ref().is_some_and(|panel| panel.invalid)
    }

    pub(super) fn composing_hex(&self, w: &mut Window, cx: &mut App) -> bool {
        self.colors.as_ref().is_some_and(|panel| {
            panel.expanded
                && panel.hex.read(cx).focus_handle(cx).is_focused(w)
                && panel
                    .hex
                    .update(cx, |s, cx| s.marked_text_range(w, cx).is_some())
        })
    }

    pub(super) fn is_image(&self) -> bool {
        matches!(self.preview(), IconChoice::Png(_))
    }

    pub(super) fn previews(&self, scale: f32, cx: &App) -> Div {
        let appearance = self.resolved();
        let mut previews = design::inline_row().gap(design::GROUP_GAP);
        for (surface, text) in [
            (IconSurface::List, zh!("icons.previewList")),
            (IconSurface::Wheel, zh!("icons.previewWheel")),
        ] {
            previews = previews.child(
                design::compact_field()
                    .items_center()
                    .child(IconView::styled(&appearance, surface, cx))
                    .child(
                        design::micro(Label::new(text), scale)
                            .text_color(cx.theme().muted_foreground),
                    ),
            );
        }
        previews
    }

    fn pick_style(&mut self, style: IconStyle, cx: &mut Context<Self>) {
        let image = self.is_image();
        let Some(panel) = &mut self.colors else {
            return;
        };
        if image {
            // A user may switch back to a vector. Preserve its previous colour.
            panel.style.background = style.background;
        } else {
            panel.style = style;
        }
        panel.expanded = false;
        panel.invalid = false;
        cx.notify();
    }

    fn swatches(&self, panel: &ColorPanel, scale: f32, cx: &mut Context<Self>) -> Div {
        let image = self.is_image();
        let matches = |style: IconStyle| {
            if image {
                style.background == panel.style.background
            } else {
                style == panel.style
            }
        };
        let auto = matches(IconStyle::auto());
        let mut row = design::filters().child(
            self.filter_chip("icon-colors-auto", zh!("icons.auto"), auto, scale, cx)
                .tooltip(zh!("icons.autoHint"))
                .on_click(cx.listener(|v, _, _, cx| v.pick_style(IconStyle::auto(), cx))),
        );
        let mut matched = auto;
        for (index, preset) in IconPreset::ALL.into_iter().enumerate() {
            let style = IconStyle::preset(preset);
            let appearance = IconAppearance {
                choice: self.preview().clone(),
                style,
            };
            let selected = matches(style);
            matched |= selected;
            let sample = div()
                .relative()
                .size(tokens::PRESET_ICON)
                .child(IconView::sized(
                    &appearance,
                    IconSurface::List,
                    tokens::PRESET_ICON,
                    cx,
                ))
                // A check marks the applied paint without consuming the focus outline.
                .when(selected, |d| d.child(preset_mark(cx)));
            row = row.child(
                design::filter_control(self.button(("icon-preset", index)), selected, cx)
                    .size(design::CONTROL_HEIGHT)
                    .p_0()
                    .flex_shrink_0()
                    .accessibility_label(preset.label())
                    .tooltip(preset.label())
                    .disabled(self.busy())
                    .child(sample)
                    .on_click(cx.listener(move |v, _, _, cx| v.pick_style(style, cx))),
            );
        }
        let custom = !matched && !matches(IconStyle::default());
        row.child(
            self.filter_chip(
                "icon-colors-custom",
                zh!("icons.custom"),
                panel.expanded || custom,
                scale,
                cx,
            )
            .toggled(panel.expanded)
            .disabled(self.busy() || panel.invalid)
            .on_click(cx.listener(|v, _, _, cx| {
                if let Some(p) = &mut v.colors {
                    p.expanded = !p.expanded;
                    p.sync = true;
                    cx.notify();
                }
            })),
        )
    }

    fn set_paint(&mut self, value: IconPaint, cx: &mut Context<Self>) {
        if let Some(panel) = &mut self.colors {
            *panel.field.paint(&mut panel.style) = value;
            panel.sync = true;
            panel.invalid = false;
            cx.notify();
        }
    }

    fn custom_fields(
        &self,
        panel: &ColorPanel,
        resolved: &IconAppearance,
        scale: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut row = design::filters();
        let scale = design::runtime::text_scale(scale);
        let size = CompactControlSize::new(scale);
        for (id, field) in [
            ("icon-ink", Field::Foreground),
            ("icon-paper", Field::Background),
        ] {
            if self.is_image() && field == Field::Foreground {
                continue;
            }
            let selected = panel.field == field;
            let chip = div()
                .flex_none()
                .size(tokens::PAINT_CHIP)
                .rounded(design::BADGE_RADIUS)
                .border(design::HAIRLINE.pixels())
                .border_color(cx.theme().input)
                .when_some(field.raw(resolved, cx), |d, color| d.bg(rgb(color)));
            row = row.child(
                design::filter_control(self.button(id).small(), selected, cx)
                    .h(size.face_height())
                    .disabled(self.busy() || panel.invalid)
                    .accessibility_label(field.name())
                    .when(selected, |b| b.font_weight(crate::design::WEIGHT_STRONG))
                    .child(chip)
                    .child(size.text(div()).child(field.name()))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if let Some(panel) = &mut v.colors {
                            panel.field = field;
                            panel.sync = true;
                            cx.notify();
                        }
                    })),
            );
        }
        let value = panel.field.current(panel.style);
        let follow = value == IconPaint::Inherit;
        let transparent = value == IconPaint::Transparent;
        let follow_name = match panel.field {
            Field::Foreground => zh!("icons.followForeground"),
            Field::Background => zh!("icons.followBackground"),
        };
        row.child(
            div()
                .flex_none()
                .w(tokens::HEX_WIDTH * scale)
                .max_w_full()
                .child(
                    design::compact_input(&panel.hex, size)
                        .disabled(self.busy())
                        .aria_label(format!("{} · {}", panel.field.name(), zh!("icons.hex"))),
                ),
        )
        .child(
            self.filter_chip("icon-paint-follow", zh!("icons.follow"), follow, scale, cx)
                .tooltip(follow_name)
                .accessibility_label(follow_name)
                .on_click(cx.listener(|v, _, _, cx| v.set_paint(IconPaint::Inherit, cx))),
        )
        .when(panel.field == Field::Background, |d| {
            d.child(
                self.filter_chip(
                    "icon-paint-transparent",
                    zh!("icons.transparent"),
                    transparent,
                    scale,
                    cx,
                )
                .on_click(cx.listener(|v, _, _, cx| v.set_paint(IconPaint::Transparent, cx))),
            )
        })
    }

    pub(super) fn color_panel(
        &mut self,
        scale: f32,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let resolved = self.resolved();
        if let Some(panel) = &mut self.colors {
            panel.refresh(&resolved, w, cx);
        }
        let Some(panel) = &self.colors else {
            return div();
        };
        let mut body = design::compact_field()
            .flex_none()
            .w_full()
            .child(self.swatches(panel, scale, cx));
        if panel.expanded {
            body = body
                .child(self.custom_fields(panel, &resolved, scale, cx))
                .child(panel.sliders(self.busy(), scale, cx));
        }
        let hint = if panel.invalid {
            Some(design::error(zh!("icons.hexInvalid"), scale, cx))
        } else if self.is_image() {
            Some(design::muted(zh!("icons.imageOnly"), scale, cx))
        } else if resolved.theme_colors(cx).adjusted {
            Some(design::muted(zh!("icons.adjusted"), scale, cx))
        } else {
            None
        };
        body.children(hint)
    }
}

impl ColorPanel {
    fn sliders(&self, loading: bool, scale: f32, cx: &App) -> Div {
        let scale = design::runtime::text_scale(scale);
        let state = self.kit.read(cx);
        let current = state.value().unwrap_or(tokens::EMPTY_HSL);
        let sliders = state.sliders();
        let mut rows = design::compact_field().w_full();
        for (label, slider, value, steps) in [
            (
                zh!("icons.hue"),
                sliders.hue(),
                format!("{:.0}°", current.h * 360.),
                6,
            ),
            (
                zh!("icons.saturation"),
                sliders.saturation(),
                format!("{:.0}%", current.s * 100.),
                1,
            ),
            (
                zh!("icons.lightness"),
                sliders.lightness(),
                format!("{:.0}%", current.l * 100.),
                2,
            ),
        ] {
            let track = div()
                .absolute()
                .left_0()
                .right_0()
                .h(tokens::HSL_TRACK)
                .rounded_full()
                .overflow_hidden()
                .flex()
                .children((0..steps).map(|i| {
                    div()
                        .flex_1()
                        .h_full()
                        .bg(tokens::channel_segment(current, steps, i))
                }));
            rows = rows.child(
                design::caption(design::inline_row(), scale)
                    .w_full()
                    .child(
                        div()
                            .flex_none()
                            .w(tokens::HSL_LABEL_WIDTH * scale)
                            .child(label),
                    )
                    .child(
                        div()
                            .relative()
                            .flex()
                            .items_center()
                            .min_w_0()
                            .flex_1()
                            .child(track)
                            .child(
                                design::slider_with_disabled(
                                    slider,
                                    format!("{} · {label}", self.field.name()),
                                    loading,
                                )
                                .bg(cx.theme().transparent),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(tokens::HSL_VALUE_WIDTH * scale)
                            .text_align(TextAlign::Right)
                            .child(value),
                    ),
            );
        }
        rows
    }
}

fn preset_mark(cx: &App) -> Div {
    IconView::corner_badge(
        Icon::new(IconName::Check).text_color(cx.theme().primary_foreground),
        tokens::BADGE_GLYPH + design::HAIRLINE * 2.,
        design::COMPACT_INSET,
    )
    .border_color(cx.theme().popover)
    .bg(cx.theme().primary)
}
