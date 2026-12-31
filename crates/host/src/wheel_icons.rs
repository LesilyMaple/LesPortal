//! Resolve slot artwork once per catalogue snapshot, before the native input hook sees it.
use crate::{
    catalog::{
        TargetId,
        wheel::{WheelAppearance, WheelIcon},
    },
    library::LibraryState,
};
use image::{ImageFormat as Format, ImageReader, Limits, RgbaImage};
use lesportal_ui::{IconAppearance, IconCatalog, IconChoice, IconSurface};
use std::io::Cursor;

pub(crate) const SLOT_ICON_DIP: i32 = IconSurface::Wheel.side() as i32;
const SIDE: u32 = 96;

impl WheelIcon {
    pub(crate) fn choice(&self) -> IconChoice {
        match self {
            Self::Builtin(id) if IconCatalog::contains(id) => IconChoice::Builtin(id.clone()),
            Self::Uploaded(bytes) => IconChoice::Png(bytes.clone()),
            _ => IconChoice::Default,
        }
    }

    pub(crate) fn from_choice(choice: &IconChoice) -> Option<Self> {
        match choice {
            IconChoice::Default => None,
            IconChoice::Builtin(id) => Some(Self::Builtin(id.clone())),
            IconChoice::Png(bytes) => Some(Self::Uploaded(bytes.clone())),
        }
    }
}

impl WheelAppearance {
    pub(crate) fn manual_icon(&self) -> IconAppearance {
        IconAppearance {
            choice: self
                .icon
                .as_ref()
                .map(WheelIcon::choice)
                .unwrap_or_default(),
            style: self.style,
        }
    }
}

pub(crate) fn inherited(
    state: &LibraryState,
    target: &TargetId,
    unavailable: bool,
) -> IconAppearance {
    if unavailable {
        return IconAppearance {
            choice: IconChoice::Builtin("triangle-alert".into()),
            ..Default::default()
        };
    }
    state.target_icon(target)
}

/// No fallback play/gear on the actual wheel: a missing glyph leaves the title visible.
pub(crate) fn resolved(
    state: &LibraryState,
    appearance: &WheelAppearance,
    target: &TargetId,
    unavailable: bool,
) -> Option<IconAppearance> {
    let icon = appearance
        .manual_icon()
        .resolved(&inherited(state, target, unavailable));
    (icon.choice != IconChoice::Default).then_some(icon)
}

#[derive(PartialEq)]
pub(crate) struct NativeIcon {
    pub pixels: RgbaImage,
    pub template: bool,
}

impl NativeIcon {
    /// Decoded when the catalog changes, before publishing the input hook's snapshot.
    pub(crate) fn prepare(icon: &IconChoice) -> Option<Self> {
        match icon {
            IconChoice::Default => None,
            IconChoice::Builtin(id) => {
                let svg = IconCatalog::svg(id)?;
                let tree = resvg::usvg::Tree::from_data(&svg, &Default::default()).ok()?;
                let mut pixmap = resvg::tiny_skia::Pixmap::new(SIDE, SIDE)?;
                let transform = resvg::tiny_skia::Transform::from_scale(
                    SIDE as f32 / tree.size().width(),
                    SIDE as f32 / tree.size().height(),
                );
                resvg::render(&tree, transform, &mut pixmap.as_mut());
                Some(Self {
                    pixels: RgbaImage::from_raw(SIDE, SIDE, pixmap.take())?,
                    template: true,
                })
            }
            IconChoice::Png(bytes) => {
                let mut reader = ImageReader::with_format(Cursor::new(bytes.as_ref()), Format::Png);
                let mut limits = Limits::default();
                limits.max_image_width = Some(SIDE);
                limits.max_image_height = Some(SIDE);
                reader.limits(limits);
                let pixels = reader.decode().ok()?.into_rgba8();
                Some(Self {
                    pixels,
                    template: false,
                })
            }
        }
    }
}
