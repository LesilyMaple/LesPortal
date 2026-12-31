use crate::design::window_tokens;
use gpui_kit::{App, Hsla, Window, component::ActiveTheme};

/// A reading area painted directly over the window material.
#[derive(Clone, Copy)]
pub enum ReadingSurface {
    Group,
    List,
    /// Single continuous fill shared by the command window and its home preview.
    CommandPanel,
    Text,
}

impl ReadingSurface {
    /// Includes the opaque theme fallback when this window has no active backdrop.
    pub fn color(self, window: &Window, cx: &App) -> Hsla {
        self.resolve(crate::window_backdrop_tint(window, cx), cx)
    }

    /// Resolve several surfaces from one window material snapshot.
    pub(crate) fn resolve(self, tint: Option<Hsla>, cx: &App) -> Hsla {
        let theme = cx.theme();
        let Some(tint) = tint else {
            return match self {
                Self::List | Self::CommandPanel => theme.colors.list,
                Self::Group | Self::Text => theme.popover,
            };
        };
        let base = match self {
            Self::Group | Self::Text => theme.background,
            Self::List | Self::CommandPanel => theme.colors.list,
        };
        base.alpha(window_tokens::reading_alpha(self, theme.is_dark(), tint.a))
    }

    /// Returns the local fill for callers that also style borders and nested rows for glass.
    pub fn glass_color(self, window: &Window, cx: &App) -> Option<Hsla> {
        let tint = crate::window_backdrop_tint(window, cx)?;
        Some(self.resolve(Some(tint), cx))
    }
}
