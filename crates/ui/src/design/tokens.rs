//! Semantic tokens shared across window types.
use super::runtime::{self, contract};
use gpui_kit::{
    AbsoluteLength, App, DefiniteLength, FontWeight, Hsla, Length, Pixels, component::ActiveTheme,
    px,
};

pub(crate) const WEIGHT_MEDIUM: FontWeight = FontWeight::MEDIUM;
pub(crate) const WEIGHT_STRONG: FontWeight = FontWeight::SEMIBOLD;
pub(crate) const WEIGHT_RECORDING: FontWeight = FontWeight::BOLD;

// Constructors stay private to this module. Only outward conversions needed
// by Kit are provided. Native drawing and measurements explicitly read pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SizeToken(Pixels);

impl SizeToken {
    pub const fn pixels(self) -> Pixels {
        self.0
    }
}

impl From<SizeToken> for Length {
    fn from(value: SizeToken) -> Self {
        value.0.into()
    }
}

impl std::ops::Mul<f32> for SizeToken {
    type Output = Pixels;
    fn mul(self, scale: f32) -> Pixels {
        self.0 * scale
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpacingToken(Pixels);

impl SpacingToken {
    pub const fn pixels(self) -> Pixels {
        self.0
    }

    pub(super) fn dialog(role: Self, zoom: super::DialogZoom) -> Self {
        Self(role.0 * zoom.factor())
    }
}

impl From<SpacingToken> for DefiniteLength {
    fn from(value: SpacingToken) -> Self {
        value.0.into()
    }
}

impl From<SpacingToken> for Length {
    fn from(value: SpacingToken) -> Self {
        value.0.into()
    }
}

impl std::ops::Mul<f32> for SpacingToken {
    type Output = Pixels;
    fn mul(self, scale: f32) -> Pixels {
        self.0 * scale
    }
}

impl std::ops::Neg for SpacingToken {
    type Output = Pixels;
    fn neg(self) -> Pixels {
        -self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RadiusToken(Pixels);

pub fn window_radius(cx: &App) -> RadiusToken {
    RadiusToken(runtime::window_corner(
        cx.theme().window_radius,
        px(THEME_WINDOW_RADIUS),
    ))
}

impl RadiusToken {
    pub const fn pixels(self) -> Pixels {
        self.0
    }
}

impl From<RadiusToken> for AbsoluteLength {
    fn from(value: RadiusToken) -> Self {
        value.0.into()
    }
}

impl From<RadiusToken> for gpui_kit::component::button::ButtonRounded {
    fn from(value: RadiusToken) -> Self {
        value.0.into()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OpacityToken(f32);

impl OpacityToken {
    pub(super) fn panel(progress: f32) -> Self {
        Self(runtime::progress(progress))
    }

    pub(super) fn dialog(progress: f32) -> Self {
        let visible = ((runtime::progress(progress) - 0.45) / 0.55).clamp(0., 1.);
        Self(visible * visible * (3. - 2. * visible))
    }

    pub const fn value(self) -> f32 {
        self.0
    }
}

/// A text role chooses both glyph size and leading. Raw sizes remain available
/// for native text measurement and content with a user-selected font size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TypographyToken {
    size: Pixels,
    line_height: Pixels,
}

impl TypographyToken {
    const fn pair(size: Pixels, line_height: Pixels) -> Self {
        Self { size, line_height }
    }
    pub(super) fn dialog(self, zoom: super::DialogZoom) -> Self {
        Self::pair(self.size * zoom.factor(), self.line_height * zoom.factor())
    }
    pub const fn size(self) -> Pixels {
        self.size
    }
    pub const fn line_height(self) -> Pixels {
        self.line_height
    }
}

/// A resolved, frame-local theme color. User paint and captured pixels stay
/// in the media and icon APIs rather than becoming reusable UI colors.
#[derive(Clone, Copy)]
pub struct ColorToken(Hsla);

impl ColorToken {
    pub fn clear(cx: &App) -> Self {
        Self(cx.theme().transparent)
    }
    pub fn surface(cx: &App) -> Self {
        Self(cx.theme().background)
    }
    pub fn popup(cx: &App) -> Self {
        Self(cx.theme().popover)
    }
    pub fn outline(cx: &App) -> Self {
        Self(cx.theme().border)
    }
    pub fn ink(cx: &App) -> Self {
        Self(cx.theme().foreground)
    }
    pub fn reading(surface: crate::ReadingSurface, window: &gpui_kit::Window, cx: &App) -> Self {
        Self(surface.color(window, cx))
    }
    pub(super) fn card_stroke(glass: bool, cx: &App) -> Self {
        if glass {
            Self(cx.theme().foreground.alpha(SUBTLE_STROKE_ALPHA.value()))
        } else {
            Self::outline(cx)
        }
    }
    pub(super) fn dialog(cx: &App) -> Self {
        Self(cx.theme().popover.alpha(1.))
    }
    pub(super) fn dialog_overlay(cx: &App, progress: f32) -> Self {
        Self(cx.theme().overlay.opacity(runtime::progress(progress)))
    }
    pub(crate) fn focus_color(cx: &App) -> Self {
        Self(cx.theme().ring)
    }
    pub(crate) fn contrast_color(cx: &App) -> Self {
        Self(cx.theme().button_primary_foreground)
    }
    pub fn color(self) -> Hsla {
        runtime::theme_color(self.0)
    }
}

impl From<ColorToken> for gpui_kit::Fill {
    fn from(value: ColorToken) -> Self {
        value.color().into()
    }
}

::core::include!(::core::concat!(::core::env!("OUT_DIR"), "/theme_tokens.rs"));

pub const AUXILIARY: Pixels = px(THEME_AUXILIARY);
pub const MICRO: Pixels = px(THEME_MICRO);
pub const PANEL_RADIUS: RadiusToken = RadiusToken(px(THEME_PANEL_RADIUS));
pub const CARD_RADIUS: RadiusToken = RadiusToken(px(THEME_CARD_RADIUS));

const BORDER_DIP: f32 = contract::STROKE;
const CONTROL_DIP: f32 = contract::CONTROL;
const INSET_DIP: f32 = contract::SPACE[1];
const SMALL_RADIUS: RadiusToken = RadiusToken(px(contract::ROW_RADIUS));

// Base scale. Do not derive geometry from rem: detached windows use a different rem.
pub mod space {
    use super::{SpacingToken, contract, px};
    pub const ZERO: SpacingToken = SpacingToken(px(0.));
    pub const XXS: SpacingToken = SpacingToken(px(contract::SPACE[0]));
    pub const XS: SpacingToken = SpacingToken(px(super::INSET_DIP));
    pub const SM: SpacingToken = SpacingToken(px(contract::SPACE[2]));
    pub const MD: SpacingToken = SpacingToken(px(contract::SPACE[3]));
    pub const LG: SpacingToken = SpacingToken(px(contract::SPACE[4]));
    pub const XL: SpacingToken = SpacingToken(px(contract::SPACE[5]));
    pub const XXL: SpacingToken = SpacingToken(px(contract::SPACE[6]));
}

// Text roles at 100% Windows text scale.
pub const MICRO_LINE_HEIGHT: Pixels = px(16.);
pub const KEY_LINE_HEIGHT: Pixels = MICRO_LINE_HEIGHT;
pub const NAV_TEXT: Pixels = px(15.);
pub const NAV_LINE_HEIGHT: Pixels = px(22.);
pub const PARAGRAPH_LINE_HEIGHT: Pixels = px(22.);
pub const PAGE_TITLE: Pixels = px(24.);
pub const DIALOG_TITLE: Pixels = px(20.);
pub const CARD_TITLE: Pixels = px(18.);
pub const BODY: Pixels = px(16.);
pub const CAPTION: Pixels = px(13.);
pub const PAGE_TITLE_LINE_HEIGHT: Pixels = px(32.);
pub const CAPTION_LINE_HEIGHT: Pixels = px(19.);
pub const ACTION_LINE_HEIGHT: Pixels = px(23.);
pub const BODY_LINE_HEIGHT: Pixels = px(24.);
pub const AUXILIARY_LINE_HEIGHT: Pixels = px(20.);
pub const CARD_TITLE_LINE_HEIGHT: Pixels = px(26.);
pub const DIALOG_TITLE_LINE_HEIGHT: Pixels = px(28.);

pub const TYPE_BODY: TypographyToken = TypographyToken::pair(BODY, BODY_LINE_HEIGHT);
pub const TYPE_AUXILIARY: TypographyToken = TypographyToken::pair(AUXILIARY, AUXILIARY_LINE_HEIGHT);
pub const TYPE_CAPTION: TypographyToken = TypographyToken::pair(CAPTION, CAPTION_LINE_HEIGHT);
pub const TYPE_MICRO: TypographyToken = TypographyToken::pair(MICRO, MICRO_LINE_HEIGHT);
pub const TYPE_KEY: TypographyToken = TypographyToken::pair(CAPTION, KEY_LINE_HEIGHT);
pub const TYPE_NAV: TypographyToken = TypographyToken::pair(NAV_TEXT, NAV_LINE_HEIGHT);
/// A result's source shares the title baseline, and a property label aligns with its value.
pub const TYPE_RESULT_HINT: TypographyToken = TypographyToken::pair(CAPTION, NAV_LINE_HEIGHT);
pub const TYPE_PROPERTY_LABEL: TypographyToken = TypographyToken::pair(AUXILIARY, BODY_LINE_HEIGHT);
pub const TYPE_CARD_TITLE: TypographyToken =
    TypographyToken::pair(CARD_TITLE, CARD_TITLE_LINE_HEIGHT);
pub const TYPE_PAGE_TITLE: TypographyToken =
    TypographyToken::pair(PAGE_TITLE, PAGE_TITLE_LINE_HEIGHT);
pub const TYPE_DIALOG_TITLE: TypographyToken =
    TypographyToken::pair(DIALOG_TITLE, DIALOG_TITLE_LINE_HEIGHT);
// Match Kit's default underline tab (text-sm at a 16 DIP rem, 1.25 leading).
pub(super) const TYPE_DIALOG_TAB: TypographyToken = TypographyToken::pair(px(14.), px(17.5));
pub const TYPE_PARAGRAPH: TypographyToken = TypographyToken::pair(AUXILIARY, PARAGRAPH_LINE_HEIGHT);
/// Multi-line body text in a dedicated reading area.
pub const TYPE_READING: TypographyToken = TypographyToken::pair(px(18.), px(30.));
pub const TYPE_ACTION: TypographyToken = TypographyToken::pair(BODY, ACTION_LINE_HEIGHT);

// Layout roles. The gutter includes the scrollbar's independent pointer target.
pub const PAGE_PADDING: SpacingToken = space::XXL;
pub const COMPACT_PADDING: SpacingToken = space::MD;
pub const CARD_GAP: SpacingToken = space::XL;
pub const GROUP_GAP: SpacingToken = space::MD;
pub const FIELD_GAP: SpacingToken = space::SM;
pub const COMPACT_INSET: SpacingToken = space::XS;
pub const SCROLL_GUTTER: SpacingToken = space::XL;
pub const FOCUS_WIDTH: SizeToken = SizeToken(px(contract::FOCUS));
pub const HAIRLINE: SizeToken = SizeToken(px(BORDER_DIP));
/// Preserve the layout of an invisible stroke or a clear overlay root.
pub(crate) const TRANSPARENT: Hsla = Hsla::transparent_black();
pub(super) const OPAQUE: OpacityToken = OpacityToken(1.);
// Light mode has less contrast to spare for repeated metadata.
pub(super) const METADATA_BLEND_LIGHT: OpacityToken = OpacityToken(0.06);
pub(super) const METADATA_BLEND_DARK: OpacityToken = OpacityToken(0.14);
pub const SUBTLE_STROKE_ALPHA: OpacityToken = OpacityToken(0.15);
pub const DISABLED_OPACITY: OpacityToken = OpacityToken(0.5);
pub(super) const PRESSED_ALPHA: OpacityToken = OpacityToken(contract::PRESSED_ALPHA);
/// Disabled editor fade follows the Kit editor fill.
pub(crate) const DISABLED_INPUT_FADE: OpacityToken = OpacityToken(0.8);
pub(super) const FOOTER_KEY_ALPHA: OpacityToken = OpacityToken(0.55);
pub(super) const HOVER_DURATION: std::time::Duration = std::time::Duration::from_millis(100);

// Component geometry. Only edges adjacent to the frame share the inset;
// a switch or menu alongside the primary action is a different target.
pub(super) const EXPORT_TARGET_MIN_WIDTH: SizeToken = SizeToken(px(128.));
pub const CODE_OUTPUT_HEIGHT: SizeToken = SizeToken(px(180.));
pub const CODE_PREVIEW_HEIGHT: SizeToken = SizeToken(px(220.));
pub const ANNOTATION_BUTTON_WIDTH: SizeToken = SizeToken(px(38.));
pub const CARD_PADDING: SpacingToken = space::LG;
pub const CONTROL_HEIGHT: SizeToken = SizeToken(px(CONTROL_DIP));
pub const COMPACT_HEIGHT: SizeToken = SizeToken(px(32.));
pub const TOOL_HEIGHT: SizeToken = SizeToken(px(28.));
pub const TOOLBAR_LABEL_HEIGHT: SizeToken = SizeToken(px(24.));
pub const TARGET_HEIGHT: SizeToken = SizeToken(px(CONTROL_DIP + 2. * INSET_DIP));
/// Unrounded windows keep the root, reading surface and title bar square.
pub const SQUARE_RADIUS: RadiusToken = RadiusToken(px(0.));
pub const BADGE_RADIUS: RadiusToken = SMALL_RADIUS;
pub const MARKER_WIDTH: SizeToken = SizeToken(px(3.));
/// Native radial marker before scaling to the physical wheel radius.
pub const WHEEL_MARKER_INSET: f32 = 3.;
pub const WHEEL_MARKER_HALF_WIDTH: f32 = 1.25;

const CONTROL_RADIUS_DIP: f32 = 6.;
pub const CONTROL_RADIUS: RadiusToken = RadiusToken(px(CONTROL_RADIUS_DIP));
/// Keep the outer frame concentric with the inset close-button highlight.
#[cfg(windows)]
pub(crate) const CAPTION_FRAME_RADIUS: RadiusToken =
    RadiusToken(px(CONTROL_RADIUS_DIP + INSET_DIP));
pub const TOOLBAR_RADIUS: RadiusToken = RadiusToken(px(8.));
/// Per side, including the 1 DIP border, for positioning a floating toolbar.
pub const TOOLBAR_EDGE: SpacingToken = SpacingToken(px(INSET_DIP + BORDER_DIP));
pub const TOOL_BUTTON_RADIUS: RadiusToken = SMALL_RADIUS;
/// Pointer bridge between a panel and its side preview.
pub const PREVIEW_GAP: SpacingToken = SpacingToken(px(6.));
pub const LIST_INSET: SpacingToken = SpacingToken(px(contract::LIST_INSET));
pub const ROW_GAP: SpacingToken = SpacingToken(px(contract::ROW_GAP));
pub const ROW_RADIUS: RadiusToken = SMALL_RADIUS;
pub const ROW_PADDING_X: SpacingToken = SpacingToken(px(contract::ROW_X));
pub const ROW_PADDING_Y: SpacingToken = SpacingToken(px(contract::ROW_Y));
pub const ROW_MIN_HEIGHT: SizeToken = SizeToken(px(contract::ROW_MIN));
pub(super) const CATALOG_HEIGHT: SizeToken = SizeToken(px(contract::CATALOG));

pub const ACTION_ICON_SIZE: SizeToken = SizeToken(space::XL.pixels());
pub const HEADER_ICON_SIZE: SizeToken = SizeToken(space::XXL.pixels());
pub const DISCLOSURE_ICON_SIZE: SizeToken = SizeToken(space::LG.pixels());
pub const WHEEL_PREVIEW_SIZE: SizeToken = ROW_MIN_HEIGHT;
pub const TOOL_ICON_SIZE: SizeToken = SizeToken(px(18.));
pub const NAV_ICON_SIZE: SizeToken = TOOL_ICON_SIZE;
pub const INDICATOR_ICON_SIZE: SizeToken = SizeToken(px(14.));
pub const PANEL_RESULT_HEIGHT: SizeToken = SizeToken(px(contract::PANEL_MIN));
pub const COMPACT_RECORD_MIN_HEIGHT: SizeToken = SizeToken(px(44.));

/// Painting and the virtual list share the same scaled row stride.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelRowHeight(Pixels);

impl PanelRowHeight {
    pub const fn pixels(self) -> Pixels {
        self.0
    }
}

pub fn panel_row_height(scale: f32) -> PanelRowHeight {
    let scale = super::runtime::text_scale(scale);
    PanelRowHeight(
        PANEL_RESULT_HEIGHT
            .pixels()
            .max(BODY_LINE_HEIGHT * scale + ROW_PADDING_Y * 2.),
    )
}

pub(super) mod sidebar {
    use super::*;
    pub const RADIUS: RadiusToken = PANEL_RADIUS;
    pub const MIN_HEIGHT: Pixels = px(38.);
    pub const GAP: SpacingToken = SpacingToken(px(10.));
    pub const INSET: SpacingToken = SpacingToken(px(6.));
    pub const MARKER_HEIGHT: Pixels = px(16.);
    pub const UPDATE_DOT: Pixels = px(7.);
    pub const ALERT: Pixels = px(15.);
    pub const COMPACT_ALERT: Pixels = px(11.);
    pub const INACTIVE_ICON_OPACITY: OpacityToken = OpacityToken(0.65);
}

pub(super) mod palette {
    use super::*;
    pub const SHORT_HEIGHT: Pixels = px(320.);
    pub const QUERY_INSET: SpacingToken = SpacingToken(px(10.));
    pub const ERROR_HEIGHT: Pixels = px(44.);
    pub const SHORT_ERROR_HEIGHT: Pixels = BODY_LINE_HEIGHT;
    pub const MARKER_HEIGHT: Pixels = px(18.);
    pub const DIVIDER_OPACITY: OpacityToken = OpacityToken(0.75);
}

/// Snapshot shared by all sections rendered in one frame of the same window.
#[derive(Clone, Copy)]
pub struct Surfaces {
    pub glass: bool,
    pub(super) card_fill: ColorToken,
    pub list: ColorToken,
}

impl Surfaces {
    pub fn for_window(window: &gpui_kit::Window, cx: &App) -> Self {
        let tint = crate::window_backdrop_tint(window, cx);
        Self {
            glass: tint.is_some(),
            card_fill: ColorToken(crate::ReadingSurface::Group.resolve(tint, cx)),
            list: ColorToken(crate::ReadingSurface::List.resolve(tint, cx)),
        }
    }
}

/// Opaque paper and ink pairs for long-form reading. The window's Kit mode
/// still supplies control states, focus rings and selection colors.
#[derive(Clone, Copy)]
pub struct ReadingColors {
    pub surface: ColorToken,
    pub body: ColorToken,
    pub heading: ColorToken,
    pub subdued: ColorToken,
    pub source: ColorToken,
}

impl ReadingColors {
    /// `#222326`, `#B4B6BE`, `#CED0D8`, `#90929C`, `#A4A6AF`.
    pub const SOFT_DARK: Self = Self {
        surface: ColorToken(gpui_kit::hsla(15. / 24., 4. / 72., 72. / 510., 1.)),
        body: ColorToken(gpui_kit::hsla(38. / 60., 10. / 140., 370. / 510., 1.)),
        heading: ColorToken(gpui_kit::hsla(38. / 60., 10. / 88., 422. / 510., 1.)),
        subdued: ColorToken(gpui_kit::hsla(46. / 72., 12. / 210., 300. / 510., 1.)),
        source: ColorToken(gpui_kit::hsla(42. / 66., 11. / 171., 339. / 510., 1.)),
    };

    /// `#161619`, `#DDDEE3`, `#DDDEE3`, `#AEB0B9`, `#AEB0B9`.
    pub const STANDARD_DARK: Self = Self {
        surface: ColorToken(gpui_kit::hsla(12. / 18., 3. / 47., 47. / 510., 1.)),
        body: ColorToken(gpui_kit::hsla(23. / 36., 6. / 62., 448. / 510., 1.)),
        heading: ColorToken(gpui_kit::hsla(23. / 36., 6. / 62., 448. / 510., 1.)),
        subdued: ColorToken(gpui_kit::hsla(42. / 66., 11. / 151., 359. / 510., 1.)),
        source: ColorToken(gpui_kit::hsla(42. / 66., 11. / 151., 359. / 510., 1.)),
    };

    /// `#E9E9E6`, `#353638`, `#252629`, `#606268`, `#62626C`.
    pub const SOFT_LIGHT: Self = Self {
        surface: ColorToken(gpui_kit::hsla(3. / 18., 3. / 47., 463. / 510., 1.)),
        body: ColorToken(gpui_kit::hsla(11. / 18., 3. / 109., 109. / 510., 1.)),
        heading: ColorToken(gpui_kit::hsla(15. / 24., 4. / 78., 78. / 510., 1.)),
        subdued: ColorToken(gpui_kit::hsla(30. / 48., 8. / 200., 200. / 510., 1.)),
        source: ColorToken(gpui_kit::hsla(40. / 60., 10. / 206., 206. / 510., 1.)),
    };
}

/// State colors for custom or virtualized rows that cannot use a Kit ListItem.
#[derive(Clone, Copy)]
pub struct RowColors {
    pub hover: ColorToken,
    pub pressed: ColorToken,
    pub selected: ColorToken,
    pub focus: ColorToken,
}

impl RowColors {
    pub fn new(cx: &App) -> Self {
        let theme = cx.theme();
        Self {
            hover: ColorToken(theme.list_hover),
            // Preserve the underlying surface. The opaque secondary button
            // fill does not give muted labels enough contrast on light rows.
            pressed: ColorToken(theme.list_hover.alpha(PRESSED_ALPHA.value())),
            selected: ColorToken(if theme.list.active_highlight {
                theme.list_active
            } else {
                theme.accent
            }),
            focus: ColorToken(theme.ring),
        }
    }
}

/// Fixed gradients for the bundled plugin tiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginBrand {
    Screenshot,
    WindowTopmost,
    Translation,
    Clipboard,
    Volume,
    ScriptActions,
    Generic,
}

/// Theme-derived fills and outlines for the native wheel and its settings preview.
#[derive(Clone, Copy)]
pub struct WheelColors {
    pub background: ColorToken,
    pub active: ColorToken,
    pub empty: ColorToken,
    pub divider: ColorToken,
    pub center: ColorToken,
    pub selection_outline: ColorToken,
}

impl WheelColors {
    pub fn from_theme(theme: &gpui_kit::component::Theme) -> Self {
        Self {
            background: ColorToken(theme.background.alpha(1.)),
            active: ColorToken(theme.primary.alpha(0.20)),
            empty: ColorToken(theme.list_hover.alpha(0.06)),
            divider: ColorToken(theme.foreground.opacity(0.36)),
            center: ColorToken(theme.foreground.opacity(0.08)),
            selection_outline: ColorToken(theme.ring.opacity(0.5)),
        }
    }
}

/// Opaque diagram surfaces. Directory branches stay quieter than the
/// directed references even when no diagram node is selected.
#[derive(Clone, Copy)]
pub struct RelationColors {
    pub panel: ColorToken,
    pub canvas: ColorToken,
    pub node: ColorToken,
    pub outline: ColorToken,
    pub near: ColorToken,
    pub selected: ColorToken,
    pub active: ColorToken,
    pub wire: ColorToken,
    pub tint: ColorToken,
    pub accent: ColorToken,
    pub(super) dot: ColorToken,
    pub(super) branch: ColorToken,
    pub(super) idle: ColorToken,
}

impl RelationColors {
    const DARK: Self = Self {
        panel: ColorToken(gpui_kit::hsla(16. / 24., 4. / 68., 68. / 510., 1.)),
        canvas: ColorToken(gpui_kit::hsla(38. / 60., 10. / 70., 70. / 510., 1.)),
        node: ColorToken(gpui_kit::hsla(49. / 78., 13. / 93., 93. / 510., 1.)),
        outline: ColorToken(gpui_kit::hsla(71. / 114., 19. / 191., 191. / 510., 1.)),
        near: ColorToken(gpui_kit::hsla(97. / 156., 26. / 112., 112. / 510., 1.)),
        selected: ColorToken(gpui_kit::hsla(156. / 252., 42. / 138., 138. / 510., 1.)),
        active: ColorToken(gpui_kit::hsla(372. / 600., 100. / 100., 410. / 510., 1.)),
        wire: ColorToken(gpui_kit::hsla(287. / 468., 78. / 174., 336. / 510., 1.)),
        tint: ColorToken(gpui_kit::hsla(107. / 174., 29. / 103., 103. / 510., 1.)),
        accent: ColorToken(gpui_kit::hsla(292. / 468., 78. / 78., 432. / 510., 1.)),
        dot: ColorToken(gpui_kit::hsla(68. / 108., 18. / 120., 120. / 510., 1.)),
        branch: ColorToken(gpui_kit::hsla(121. / 198., 33. / 239., 271. / 510., 1.)),
        idle: ColorToken(gpui_kit::hsla(165. / 270., 45. / 207., 303. / 510., 1.)),
    };

    const LIGHT: Self = Self {
        panel: ColorToken(gpui_kit::hsla(0., 0., 510. / 510., 1.)),
        canvas: ColorToken(gpui_kit::hsla(22. / 36., 6. / 12., 498. / 510., 1.)),
        node: ColorToken(gpui_kit::hsla(0., 0., 510. / 510., 1.)),
        outline: ColorToken(gpui_kit::hsla(63. / 102., 17. / 141., 369. / 510., 1.)),
        near: ColorToken(gpui_kit::hsla(48. / 78., 13. / 13., 497. / 510., 1.)),
        selected: ColorToken(gpui_kit::hsla(92. / 150., 25. / 25., 485. / 510., 1.)),
        active: ColorToken(gpui_kit::hsla(549. / 882., 147. / 219., 291. / 510., 1.)),
        wire: ColorToken(gpui_kit::hsla(424. / 678., 113. / 221., 289. / 510., 1.)),
        tint: ColorToken(gpui_kit::hsla(63. / 102., 17. / 17., 493. / 510., 1.)),
        accent: ColorToken(gpui_kit::hsla(354. / 564., 94. / 216., 216. / 510., 1.)),
        dot: ColorToken(gpui_kit::hsla(62. / 102., 17. / 51., 459. / 510., 1.)),
        branch: ColorToken(gpui_kit::hsla(121. / 198., 33. / 239., 271. / 510., 1.)),
        idle: ColorToken(gpui_kit::hsla(268. / 438., 73. / 209., 301. / 510., 1.)),
    };

    pub fn new(cx: &App) -> Self {
        if cx.theme().mode.is_dark() {
            Self::DARK
        } else {
            Self::LIGHT
        }
    }
}

pub(super) const RELATION_PITCH: Pixels = px(18.);
pub(super) const RELATION_DOT: Pixels = px(0.85);
pub(super) const RELATION_PORT: Pixels = px(3.);
pub(super) const RELATION_STROKE: Pixels = px(1.7);
pub(super) const RELATION_FOCUS: Pixels = px(2.8);
pub(super) const RELATION_SAMPLE: Pixels = px(28.);
