use gpui_kit::{App, Hsla, Window, component::ActiveTheme};

/// A reading area painted directly over the window material.
#[derive(Clone, Copy)]
pub enum ReadingSurface {
    Group,
    List,
    Text,
}

impl ReadingSurface {
    /// Includes the opaque theme fallback when this window has no active backdrop.
    pub fn color(self, window: &Window, cx: &App) -> Hsla {
        self.glass_color(window, cx).unwrap_or_else(|| {
            let theme = cx.theme();
            match self {
                Self::List => theme.colors.list,
                Self::Group | Self::Text => theme.popover,
            }
        })
    }

    /// Returns the local fill for callers that also style borders and nested rows for glass.
    pub fn glass_color(self, window: &Window, cx: &App) -> Option<Hsla> {
        let tint = crate::window_backdrop_tint(window, cx)?;
        let theme = cx.theme();
        let (base, light, dark) = match self {
            Self::Group => (theme.background, 0.90, 0.81),
            Self::List => (theme.colors.list, 0.90, 0.84),
            Self::Text => (theme.background, 0.95, 0.90),
        };
        // Target the combined coverage. A thinner window tint needs more local fill.
        let coverage = if theme.is_dark() { dark } else { light };
        let alpha = ((coverage - tint.a) / (1. - tint.a)).clamp(0.28, 0.94);
        Some(base.alpha(alpha))
    }
}
