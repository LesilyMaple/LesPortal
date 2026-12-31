//! Icon frames also feed the native wheel rasterizer, which consumes DIP as f32.
use super::{COMPACT_INSET, MICRO_LINE_HEIGHT, ROW_PADDING_Y};
use crate::IconPreset;
use gpui_kit::{Background, Hsla, Pixels, Rgba, hsla, linear_color_stop, linear_gradient, px, rgb};

#[derive(Clone, Copy)]
pub struct Frame {
    pub side: f32,
    pub radius: f32,
    pub glyph: f32,
}

impl Frame {
    pub fn radius_for(self, side: Pixels) -> Pixels {
        side * (self.radius / self.side)
    }
}

pub const LIST: Frame = Frame {
    side: 32.,
    radius: 9.,
    glyph: 18.,
};
pub const DETAIL: Frame = Frame {
    side: 38.,
    radius: 10.,
    glyph: 22.,
};
pub const WHEEL: Frame = Frame {
    side: 32.,
    radius: 16.,
    glyph: 20.,
};
pub const LIST_SIDE: Pixels = px(LIST.side);
pub const WHEEL_SIDE: Pixels = px(WHEEL.side);
pub const IMAGE_INSET: f32 = 2.;
pub const EDIT_BADGE: Pixels = px(18.);
pub const BADGE_GLYPH: Pixels = px(12.);
pub const WINDOWS_SYMBOL_FONT: &str = "Segoe MDL2 Assets";
pub const WINDOWS_SYMBOL: Pixels = px(16.);

pub const GRID_GLYPH: Pixels = px(DETAIL.glyph);
pub const PREVIEW_GLYPH: Pixels = px(LIST.side - IMAGE_INSET * 2.);

/// Keep the modal's existing width breakpoints and allow room for scaled labels.
pub fn grid_columns(viewport: Pixels, scale: f32) -> usize {
    let scale = super::runtime::text_scale(scale);
    let room = (viewport - px(84.)).min(px(470.));
    ((room.as_f32() / (74. * scale)) as usize).clamp(2, 6)
}

/// One inner gap from glyph to name, and one gap between adjacent virtual rows.
pub fn grid_stride(scale: f32) -> Pixels {
    let scale = super::runtime::text_scale(scale);
    GRID_GLYPH
        + COMPACT_INSET.pixels()
        + MICRO_LINE_HEIGHT * scale
        + ROW_PADDING_Y * 2.
        + COMPACT_INSET.pixels()
}

pub const PRESET_ICON: Pixels = px(24.);
pub const PAINT_CHIP: Pixels = px(14.);
pub const EMPTY_HSL: Hsla = Hsla::black();

/// HSL channel preview. Six segments cover hue, one covers saturation and two lightness.
pub fn channel_segment(current: Hsla, steps: usize, i: usize) -> Background {
    let stop = |index| {
        let t = index as f32 / steps as f32;
        match steps {
            6 => hsla(t, 1., 0.5, 1.),
            1 => hsla(current.h, t, current.l, 1.),
            _ => hsla(current.h, current.s, t, 1.),
        }
    };
    linear_gradient(
        90.,
        linear_color_stop(stop(i), 0.),
        linear_color_stop(stop(i + 1), 1.),
    )
}

pub const HSL_TRACK: Pixels = px(8.);
// Fixed columns fit the longest translated channel name, 100%, and #RRGGBB.
pub const HSL_LABEL_WIDTH: Pixels = px(44.);
pub const HSL_VALUE_WIDTH: Pixels = px(42.);
pub const HEX_WIDTH: Pixels = px(110.);

/// Branded tiles retain white ink on the plugin's own gradient in both themes.
pub fn brand_palette(brand: super::PluginBrand, dark: bool) -> (Background, Rgba) {
    use super::PluginBrand;
    let (from, to) = match brand {
        PluginBrand::Screenshot => (0x9860de, 0x7845c0),
        PluginBrand::WindowTopmost => (0xc77a32, 0xae5729),
        PluginBrand::Translation => (0x5189df, 0x3668c2),
        PluginBrand::Clipboard => (0x319b83, 0x187c6c),
        PluginBrand::Volume => (0x747edf, 0x5457b8),
        PluginBrand::ScriptActions => (0x677282, 0x444f61),
        PluginBrand::Generic => (0x7d879c, 0x5c697e),
    };
    let opacity = if dark { 0.84 } else { 1. };
    // Each endpoint moves a quarter of the way towards the original midpoint.
    let (from, to) = (rgb(from), rgb(to));
    let midpoint = from.blend(to.opacity(0.5)).opacity(0.25);
    let fill = linear_gradient(
        145.,
        linear_color_stop(from.blend(midpoint).opacity(opacity), 0.),
        linear_color_stop(to.blend(midpoint).opacity(opacity), 1.),
    );
    (fill, rgb(0xffffff))
}

/// Opaque sRGB (foreground, background) pairs. User overrides are resolved separately.
pub fn preset_palette(preset: IconPreset, dark: bool) -> (u32, u32) {
    use IconPreset::*;
    let (light, night) = match preset {
        Blue => ((0x315fa8, 0xdfebff), (0xaacbff, 0x243857)),
        Indigo => ((0x4f51b1, 0xe9e9ff), (0xbdc0ff, 0x303059)),
        Amber => ((0x93500c, 0xffeac8), (0xffcb84, 0x49351f)),
        Teal => ((0x0b706b, 0xd5f2ed), (0x77dccc, 0x143f3e)),
        Green => ((0x3e7133, 0xe4f3dc), (0xa5db94, 0x2b4228)),
        Violet => ((0x7946ac, 0xf1e5fd), (0xd7b3ff, 0x422f58)),
        Rose => ((0xa63c64, 0xffe4ee), (0xffb1ce, 0x532a3f)),
        Graphite => ((0x4f5c70, 0xe7ecf2), (0xc4cedf, 0x353d4a)),
    };
    if dark { night } else { light }
}

/// Fixed vector artwork for the shared resource glyphs, rasterized at 4×.
/// No path, MIME type or bytes come from the inspected object.
pub(super) const FOLDER_SVG:&[u8]= br##"<svg xmlns="http://www.w3.org/2000/svg" width="192" height="192" viewBox="0 0 48 48">
<path fill="#dd9435" d="M3 12a5 5 0 0 1 5-5h11l5 5h16a5 5 0 0 1 5 5v19a5 5 0 0 1-5 5H8a5 5 0 0 1-5-5Z"/>
<path fill="#ffd87f" d="M3 11a5 5 0 0 1 5-5h10a4 4 0 0 1 3 1.3L25 11H3Z"/>
<rect x="6" y="15" width="36" height="15" rx="2" fill="#fff4cf"/>
<path fill="#f6bb50" d="M3 19h42v17a5 5 0 0 1-5 5H8a5 5 0 0 1-5-5Z"/>
<path fill="#ffd273" d="M3 20a3 3 0 0 1 3-3h35a4 4 0 0 1 4 4v3H3Z"/>
</svg>"##;

pub(super) const VIDEO_SVG:&[u8]= br##"<svg xmlns="http://www.w3.org/2000/svg" width="192" height="192" viewBox="0 0 48 48">
<path fill="#9e83f3" d="M10 3h17l11 11v26a5 5 0 0 1-5 5H10a5 5 0 0 1-5-5V8a5 5 0 0 1 5-5Z"/>
<path fill="#dad0ff" d="M27 3v8a3 3 0 0 0 3 3h8Z"/>
<rect x="12" y="20" width="32" height="21" rx="5" fill="#684ec2"/>
<path d="M25 25.7V35l8-4.7Z" fill="white" stroke="white" stroke-linejoin="round" stroke-width="1.5"/>
</svg>"##;

pub(super) const PS_SVG:&[u8]= br##"<svg xmlns="http://www.w3.org/2000/svg" width="192" height="192" viewBox="0 0 48 48">
<path fill="#3779d9" d="M8 8h35q3 0 2.5 3L40 38q-.4 2-3 2H4q-3 0-2.4-3L7 10Z"/>
<path fill="#519bfc" d="M10 7h32q3.5 0 3 3L43 20 4 30l4-20q.5-3 2-3Z"/>
<path fill="none" stroke="#fff" stroke-linecap="round" stroke-linejoin="round" stroke-width="3.3" d="m16 15 9 8-12 8.5m11 0h9"/>
</svg>"##;

pub(super) const EXPLORER_SVG: &[u8] =
    br##"<svg xmlns="http://www.w3.org/2000/svg" width="192" height="192" viewBox="0 0 48 48">
<path fill="#e7a03e" d="M3 11a4 4 0 0 1 4-4h12l5 5h17a4 4 0 0 1 4 4v20H3Z"/>
<rect x="6" y="15" width="36" height="16" fill="#fff4cf" rx="3"/>
<path fill="#ffcd67" d="M3 20h42v17a4 4 0 0 1-4 4H7a4 4 0 0 1-4-4Z"/>
<path fill="#408ae2" d="M3 28h42v9a4 4 0 0 1-4 4H7a4 4 0 0 1-4-4Z"/>
<rect x="16" y="27" width="16" height="6" rx="2" fill="#2b61ac"/>
</svg>"##;
