//! Window chrome and overlay metrics shared by the Host and plugin windows.
use super::*;
use gpui_kit::component::{Colorize, TITLE_BAR_HEIGHT};

pub(crate) const MIN_GAUSSIAN_SIGMA_DIP: u8 = 1;
pub(crate) const DEFAULT_GAUSSIAN_SIGMA_DIP: u8 = 12;
pub(crate) const MAX_GAUSSIAN_SIGMA_DIP: u8 = 250;

pub(crate) const MIN_FROSTED_OPACITY_PERCENT: u8 = 40;
pub(crate) const DEFAULT_FROSTED_OPACITY_PERCENT: u8 = 64;
pub(crate) const MAX_FROSTED_OPACITY_PERCENT: u8 = 85;

#[cfg(windows)]
pub fn frosted_tint(dark: bool, opacity_percent: u8) -> Hsla {
    // The material's luminosity and tint colors pre-composed in sRGB.
    gpui_kit::rgb(if dark {
        DARK_BACKGROUND
    } else {
        LIGHT_BACKGROUND
    })
    .alpha(f32::from(opacity_percent) / 100.0)
    .into()
}

/// Keep the native drag strip at Kit's fixed height when text scaling is high.
pub(crate) fn caption_scale() -> f32 {
    crate::system_text_scale().min(caption_limit())
}

pub(super) fn caption_limit() -> f32 {
    (TITLE_BAR_HEIGHT - COMPACT_INSET * 2.) / CAPTION_LINE_HEIGHT
}

#[cfg(windows)]
pub(crate) const CAPTION_BUTTON_WIDTH: Pixels = px(44.);

#[cfg(windows)]
pub(crate) const HINT_MIN_WIDTH: Pixels = px(144.);

#[cfg(windows)]
pub(crate) const HINT_EDGE_GAP: Pixels = px(32.);

/// Native popup bounds before Windows text scaling and monitor DPI conversion.
#[cfg(windows)]
pub(crate) fn hint_size(text: &str) -> gpui_kit::Size<Pixels> {
    // Allow one extra DIP per full-width character for font fallback.
    let advance = BODY + px(1.);
    let width = space::XL * 2. + advance * text.chars().count() as f32;
    gpui_kit::size(width.max(HINT_MIN_WIDTH), BODY_LINE_HEIGHT + space::SM * 2.)
}

/// Use the same solid reading surface as the in-window popovers.
#[cfg(windows)]
pub(crate) fn hint_colors(cx: &App) -> [[f32; 4]; 3] {
    let theme = cx.theme();
    let fill = dialog_background(cx).to_rgb();
    [
        fill,
        fill.blend(theme.popover_foreground.to_rgb()),
        fill.blend(theme.border.to_rgb()),
    ]
    .map(|color| [color.b, color.g, color.r, 1.])
}

/// Kit's medium floating-surface elevation, in physical pixels.
#[cfg(windows)]
pub(crate) struct HintShadow {
    pub margin: i32,
    pub offset: [i32; 2],
    pub spread: f32,
    pub sigma: f32,
    pub tint: [f32; 4],
}

#[cfg(windows)]
pub(crate) fn hint_shadow(cx: &App, scale: f32) -> HintShadow {
    let Some(layer) = cx.theme().semantic_tokens().shadow.md.into_iter().next() else {
        return HintShadow {
            margin: 0,
            offset: [0; 2],
            spread: 0.,
            sigma: 0.,
            tint: [0.; 4],
        };
    };
    let color = layer.color.to_rgb();
    let offset = [layer.offset.x, layer.offset.y].map(|p| (p.as_f32() * scale).round() as i32);
    let spread = layer.spread_radius.as_f32() * scale;
    let sigma = layer.blur_radius.as_f32() * scale;
    // Include the blur tails without shifting the visible surface.
    let margin = offset[0].abs().max(offset[1].abs()) + (3. * sigma + spread.max(0.)).ceil() as i32;
    HintShadow {
        margin,
        offset,
        spread,
        sigma,
        tint: [
            color.b * color.a,
            color.g * color.a,
            color.r * color.a,
            color.a,
        ],
    }
}

/// Target the combined coverage. A thinner window tint needs more local fill.
pub(crate) fn reading_alpha(surface: crate::ReadingSurface, dark: bool, tint: f32) -> f32 {
    use crate::ReadingSurface::*;
    let (light, night) = match surface {
        Group => (0.90, 0.81),
        List => (0.90, 0.84),
        CommandPanel => (0.88, 0.80),
        Text => (0.95, 0.90),
    };
    let coverage = if dark { night } else { light };
    ((coverage - tint) / (1. - tint)).clamp(0.28, 0.94)
}

/// Gaussian window material, independent of the system frosted backdrop.
#[cfg(windows)]
pub(crate) mod material {
    use super::HAIRLINE;
    use windows::UI::Color;

    pub(crate) const STOPS: [f32; 4] = [0.0, 0.3, 0.7, 1.0];

    /// Centers of the two adjacent strokes inside the window bounds.
    pub(crate) fn edge_insets() -> (f32, f32) {
        let width = HAIRLINE.pixels().as_f32();
        (width * 0.5, width * 1.5)
    }

    fn rgba(r: u8, g: u8, b: u8, opacity: f32) -> Color {
        Color {
            R: r,
            G: g,
            B: b,
            A: (opacity * 255.0).round() as u8,
        }
    }

    pub(crate) fn layers(dark: bool) -> (Color, Color) {
        if dark {
            (rgba(28, 28, 32, 0.42), rgba(10, 10, 12, 0.38))
        } else {
            (rgba(246, 246, 248, 0.42), rgba(255, 255, 255, 0.38))
        }
    }

    pub(crate) fn edges(dark: bool) -> (Color, [Color; STOPS.len()]) {
        const HIGHLIGHT: f32 = 0.7;
        let (rim, stops) = if dark {
            (0.22, [1.0, 0.6, 0.45, 0.65])
        } else {
            (0.75, [1.0, 0.3, 0.1, 0.45])
        };
        let outline = rgba(0, 0, 0, if dark { 0.0 } else { 0.1 * HIGHLIGHT });
        let highlights = stops.map(|strength| rgba(255, 255, 255, rim * HIGHLIGHT * strength));
        (outline, highlights)
    }
}

pub(crate) const SUBTLE_THUMB_WIDTH: Pixels = space::XS.pixels();
pub(crate) const REGULAR_THUMB_WIDTH: Pixels = px(6.);
pub(crate) const DRAG_THUMB_WIDTH: Pixels = space::SM.pixels();

/// Blend towards the themed surface, keeping thumbs opaque even on glass.
pub(crate) struct ScrollbarTokens {
    pub(crate) track_width: Pixels,
    pub(crate) thumb_min_length: Pixels,
    pub(crate) track: Hsla,
    pub(crate) normal: Hsla,
    pub(crate) hover: Hsla,
    pub(crate) active: Hsla,
}

impl ScrollbarTokens {
    pub(crate) fn new(cx: &App, idle_fade: f32, track_length: Pixels) -> Self {
        let theme = cx.theme();
        let normal = theme.muted_foreground.alpha(1.);
        let active = theme.foreground.alpha(1.);
        Self {
            track_width: SCROLL_GUTTER.pixels() - COMPACT_INSET.pixels(),
            // Kit's default minimum can fill a short track, leaving no drag travel.
            thumb_min_length: px(48.).min(track_length * (2. / 3.)),
            track: theme.transparent,
            normal: normal.mix(
                theme.background.alpha(1.),
                idle_fade * if theme.is_dark() { 0.41 } else { 0.23 },
            ),
            hover: active.mix(normal, 0.5),
            active,
        }
    }
}
