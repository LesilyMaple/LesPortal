//! The stored style is a set of overrides. A resolved colour is specific to a
//! theme and surface and must never be persisted or exported as a preference.
use super::{IconCatalog, IconChoice, IconView};
use crate::design::{self, icon_tokens as tokens};
use gpui_kit::{
    AnyElement, App, Div, FocusHandle, Pixels, Stateful, Window,
    assets::IconName,
    component::{ActiveTheme, Icon},
    div,
    prelude::*,
    px, rgb,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct IconRgb(u32);

impl IconRgb {
    pub const fn new(rgb: u32) -> Self {
        Self(rgb & 0xff_ffff)
    }

    pub const fn value(self) -> u32 {
        self.0
    }
}

impl Serialize for IconRgb {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("#{:06X}", self.0))
    }
}

impl<'de> Deserialize<'de> for IconRgb {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = String::deserialize(d)?;
        let digits = value
            .strip_prefix('#')
            .filter(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| D::Error::custom("图标颜色须为 #RRGGBB"))?;
        u32::from_str_radix(digits, 16)
            .map(Self)
            .map_err(D::Error::custom)
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum IconPreset {
    Blue,
    Indigo,
    Amber,
    Teal,
    Green,
    Violet,
    Rose,
    Graphite,
}

impl IconPreset {
    pub const ALL: [Self; 8] = [
        Self::Blue,
        Self::Indigo,
        Self::Amber,
        Self::Teal,
        Self::Green,
        Self::Violet,
        Self::Rose,
        Self::Graphite,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Blue => "雾蓝",
            Self::Indigo => "靛蓝",
            Self::Amber => "琥珀",
            Self::Teal => "松青",
            Self::Green => "竹绿",
            Self::Violet => "藤紫",
            Self::Rose => "玫红",
            Self::Graphite => "石墨",
        }
    }

    pub fn for_icon(id: &str) -> Self {
        if id == "keyboard" {
            return Self::Teal;
        }
        match IconCatalog::global().find(id).map(|item| item.category) {
            Some("系统" | "导航" | "出行") => Self::Blue,
            Some("开发") => Self::Indigo,
            Some("文件") => Self::Amber,
            Some("通讯") => Self::Teal,
            Some("自然" | "生活") => Self::Green,
            Some("编辑" | "办公") => Self::Violet,
            Some("影音") => Self::Rose,
            _ => Self::Graphite,
        }
    }

    /// Opaque sRGB (foreground, background).
    pub fn pair(self, dark: bool) -> (u32, u32) {
        tokens::preset_palette(self, dark)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum IconPaint {
    #[default]
    Inherit,
    Auto,
    Preset(IconPreset),
    Custom(IconRgb),
    Transparent,
}

impl IconPaint {
    fn over(self, parent: Self) -> Self {
        if self == Self::Inherit { parent } else { self }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct IconStyle {
    pub foreground: IconPaint,
    pub background: IconPaint,
}

impl IconStyle {
    pub const fn preset(preset: IconPreset) -> Self {
        Self {
            foreground: IconPaint::Preset(preset),
            background: IconPaint::Preset(preset),
        }
    }

    pub const fn auto() -> Self {
        Self {
            foreground: IconPaint::Auto,
            background: IconPaint::Auto,
        }
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.foreground == IconPaint::Transparent {
            return Err("图标前景不能设为透明。".into());
        }
        Ok(())
    }

    pub fn over(self, parent: Self) -> Self {
        Self {
            foreground: self.foreground.over(parent.foreground),
            background: self.background.over(parent.background),
        }
    }
}

#[derive(Clone, Debug, Default, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct IconAppearance {
    pub choice: IconChoice,
    pub style: IconStyle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IconColors {
    pub foreground: u32,
    pub background: Option<u32>,
    pub adjusted: bool,
}

impl IconAppearance {
    pub fn is_default(&self) -> bool {
        self.choice == IconChoice::Default && self.style.is_default()
    }

    pub fn resolved(&self, inherited: &Self) -> Self {
        let source = if self.choice == IconChoice::Default {
            inherited
        } else {
            self
        };
        Self {
            choice: source.choice.clone(),
            style: self.style.over(inherited.style),
        }
    }

    pub fn theme_colors(&self, cx: &App) -> IconColors {
        self.colors(
            cx.theme().is_dark(),
            u32::from(cx.theme().colors.list.to_rgb()) >> 8,
        )
    }

    /// Both GPUI and the native layered wheel use the same colour resolution.
    /// `substrate` is the RGB surface visible through a transparent background.
    pub fn colors(&self, dark: bool, substrate: u32) -> IconColors {
        let automatic = match &self.choice {
            IconChoice::Builtin(id) => Some(IconPreset::for_icon(id).pair(dark)),
            _ => None,
        };
        let background = match self.style.background {
            IconPaint::Custom(rgb) => Some(rgb.value()),
            IconPaint::Preset(preset) => Some(preset.pair(dark).1),
            IconPaint::Transparent => None,
            _ => automatic.map(|c| c.1),
        };
        let Some((base, _)) = automatic else {
            return IconColors {
                foreground: 0,
                background: if self.choice == IconChoice::Default {
                    None
                } else {
                    background
                },
                adjusted: false,
            };
        };
        let requested = match self.style.foreground {
            IconPaint::Custom(rgb) => rgb.value(),
            IconPaint::Preset(preset) => preset.pair(dark).0,
            _ => base,
        };
        let foreground = readable(requested, background.unwrap_or(substrate));
        IconColors {
            foreground,
            background,
            adjusted: foreground != requested,
        }
    }
}

fn luminance(rgb: u32) -> f64 {
    fn linear(v: u32) -> f64 {
        let x = (v & 255) as f64 / 255.;
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * linear(rgb >> 16) + 0.7152 * linear(rgb >> 8) + 0.0722 * linear(rgb)
}

// Search towards black and white, retaining the smallest blend that still
// passes the threshold after 8-bit quantisation. Never change the stored RGB.
fn readable(ink: u32, paper: u32) -> u32 {
    let surface = luminance(paper) + 0.05;
    let enough = |rgb| {
        let y = luminance(rgb) + 0.05;
        y.max(surface) >= 4.5 * y.min(surface)
    };
    if enough(ink) {
        return ink;
    }
    [0u32, 255]
        .into_iter()
        .filter_map(|end| {
            let blend = |n: u32| {
                let channel =
                    |shift: u32| (((ink >> shift) & 255) * (255 - n) + end * n + 127) / 255;
                channel(16) << 16 | channel(8) << 8 | channel(0)
            };
            let (mut lo, mut hi) = (0, 255);
            if !enough(blend(hi)) {
                return None;
            }
            while hi - lo > 1 {
                let mid = (lo + hi) / 2;
                if enough(blend(mid)) {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            Some((hi, blend(hi)))
        })
        .min()
        .map_or(ink, |(_, rgb)| rgb)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconSurface {
    List,
    Detail,
    Wheel,
}

impl IconSurface {
    const fn metrics(self) -> tokens::Frame {
        match self {
            Self::List => tokens::LIST,
            Self::Detail => tokens::DETAIL,
            Self::Wheel => tokens::WHEEL,
        }
    }

    pub const fn side(self) -> f32 {
        self.metrics().side
    }

    fn frame(self, side: Pixels) -> Div {
        let metrics = self.metrics();
        div()
            .size(side)
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(metrics.radius_for(side))
    }

    pub fn glyph_size(self, appearance: &IconAppearance, colors: &IconColors) -> f32 {
        if matches!(appearance.choice, IconChoice::Png(_)) && colors.background.is_none() {
            return self.side() - tokens::IMAGE_INSET * 2.;
        }
        self.metrics().glyph
    }
}

impl IconView {
    pub(super) fn corner_badge(icon: Icon, side: Pixels, offset: design::SpacingToken) -> Div {
        div()
            .absolute()
            .right(-offset)
            .bottom(-offset)
            .size(side)
            .rounded_full()
            .border(design::HAIRLINE.pixels())
            .flex()
            .items_center()
            .justify_center()
            .child(icon.size(tokens::BADGE_GLYPH))
    }

    /// Overlay a pencil on hover and while the editing button has keyboard focus.
    pub fn editable(
        icon: AnyElement,
        handle: &FocusHandle,
        window: &Window,
        cx: &App,
    ) -> AnyElement {
        const GROUP: &str = "lp-edit-icon";
        let pencil = Self::corner_badge(
            crate::kit_icon(IconName::Pencil).text_color(cx.theme().popover_foreground),
            tokens::EDIT_BADGE,
            design::space::XXS,
        )
        .bg(cx.theme().popover)
        .border_color(cx.theme().border)
        .when(
            !(handle.is_focused(window)
                && window.last_input_was_keyboard()
                && window.is_window_active()),
            |badge| badge.opacity(0.).group_hover(GROUP, |s| s.opacity(1.)),
        );
        div()
            .relative()
            .group(GROUP)
            .child(icon)
            .child(pencil)
            .into_any_element()
    }

    /// The Windows symbol font must match the private-use code points supplied by the caller.
    pub fn windows_symbol(glyph: &'static str) -> Div {
        div()
            .font_family(tokens::WINDOWS_SYMBOL_FONT)
            .text_size(tokens::WINDOWS_SYMBOL)
            .line_height(tokens::WINDOWS_SYMBOL)
            .child(glyph)
    }

    /// Branded list icons use the same frame as action icons.
    pub fn plugin_tile(icon: Icon, brand: design::PluginBrand, cx: &App) -> Div {
        let (fill, ink) = tokens::brand_palette(brand, cx.theme().is_dark());
        IconSurface::List
            .frame(px(tokens::LIST.side))
            .bg(fill)
            .child(icon.size(px(tokens::LIST.glyph)).text_color(ink))
    }

    pub fn styled(icon: &IconAppearance, surface: IconSurface, cx: &App) -> AnyElement {
        Self::sized(icon, surface, px(surface.side()), cx)
    }

    /// Fit the wheel artwork into the sector after reserving room for the title.
    pub fn wheel_preview(
        target: Stateful<Div>,
        icon: &IconAppearance,
        width: Pixels,
        available_height: Pixels,
        scale: f32,
        cx: &App,
    ) -> (Stateful<Div>, Pixels) {
        let scale = design::runtime::text_scale(scale);
        let gap = design::space::XXS * scale;
        let side = (tokens::WHEEL_SIDE * scale)
            .min(width)
            .min(available_height - gap);
        if side <= Pixels::ZERO {
            return (target, Pixels::ZERO);
        }
        let artwork = Self::sized(icon, IconSurface::Wheel, side, cx);
        (target.gap(gap).child(artwork), side + gap)
    }

    pub(super) fn sized(
        icon: &IconAppearance,
        surface: IconSurface,
        side: Pixels,
        cx: &App,
    ) -> AnyElement {
        let colors = icon.theme_colors(cx);
        let glyph = side * (surface.glyph_size(icon, &colors) / surface.side());
        surface
            .frame(side)
            .when_some(colors.background, |d, bg| d.bg(rgb(bg)))
            .child(Self::render_content(
                &icon.choice,
                glyph,
                rgb(colors.foreground).into(),
            ))
            .into_any_element()
    }
}
