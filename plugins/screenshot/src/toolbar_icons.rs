//! Original LesTool toolbar artwork, alongside the Kit's default component assets.
use gpui_kit::{AssetSource, Result, SharedString, assets::Assets, component::Icon};
use lesportal_ui::design;
use std::borrow::Cow;

macro_rules! toolbar_icons {
    ($($name:ident => $file:literal),+ $(,)?) => {
        #[derive(Clone, Copy, PartialEq, Eq)]
        pub(crate) enum ToolbarIcon { $($name),+ }

        impl ToolbarIcon {
            fn path(self) -> &'static str {
                match self {
                    $(Self::$name => concat!("screenshot/toolbar/", $file, ".svg")),+
                }
            }
        }

        const ARTWORK: &[(&str, &[u8])] = &[
            $((
                concat!("screenshot/toolbar/", $file, ".svg"),
                include_bytes!(concat!("../assets/toolbar/", $file, ".svg")),
            )),+
        ];
    };
}

toolbar_icons! {
    Shapes => "shapes",
    Arrow => "arrow",
    Pen => "pen",
    Text => "text",
    Badge => "badge",
    Mosaic => "mosaic",
    Undo => "undo",
    Redo => "redo",
    Record => "record",
    Long => "long",
    Ocr => "ocr",
    Pin => "pin",
    Save => "save",
    Cancel => "cancel",
    Check => "check",
    Square => "square",
    Circle => "circle",
    Pause => "pause",
    Stop => "stop",
}

impl ToolbarIcon {
    pub(crate) fn icon(self) -> Icon {
        let size = if self == Self::Cancel {
            design::INDICATOR_ICON_SIZE
        } else {
            design::TOOL_ICON_SIZE
        };
        design::sized_icon(Icon::default().path(self.path()), size)
    }
}

pub(crate) struct ScreenshotAssets;

impl AssetSource for ScreenshotAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(&(_, bytes)) = ARTWORK.iter().find(|&&(key, _)| key == path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        Assets.load(path)
    }

    fn list(&self, prefix: &str) -> Result<Vec<SharedString>> {
        let mut paths = Assets.list(prefix)?;
        paths.extend(
            ARTWORK
                .iter()
                .filter_map(|&(key, _)| key.starts_with(prefix).then(|| key.into())),
        );
        Ok(paths)
    }
}
