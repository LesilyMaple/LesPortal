//! Opaque RGB for image data, RGBA for overlays. These are independent of the
//! window theme so the captured pixels and recorded status remain recognizable.
use gpui_kit::{Hsla, Pixels, px};

pub const CANVAS_BACKGROUND: Hsla = Hsla::black();
pub(super) const HANDLE_FILL: Hsla = Hsla::white();
pub const RECORDING_DOT_SIZE: Pixels = px(10.);
pub(super) const CLIPBOARD_PREVIEW_HEIGHT: Pixels = px(300.);
pub(super) const LOUPE_SIDE: Pixels = px(81.);
pub(super) const RECORDING: u32 = 0xe53935;
pub(super) const PAUSED: u32 = 0xf9a825;
pub(super) const PIN_BORDER: u32 = 0xffffff88;
pub(super) const SELECTION_MASK: u32 = 0x00000096;
pub(super) const SELECTION: u32 = 0x3b9eff;
pub(super) const SELECTION_HOVER: u32 = 0xff9800;
pub(super) const HANDLE_EDGE: u32 = 0x222222;
pub(super) const RECOGNITION: u32 = 0x32cd3240;
pub(super) const RECOGNITION_HOVER: u32 = 0x32cd3299;
pub(super) const SCROLL_CAPTURE: u32 = 0x43a047;

/// Retain the original order and 24-bit values for persisted annotation choices.
pub const ANNOTATION_COLORS: [u32; 6] = [
    RECORDING,
    0xfdd835,
    0x1e88e5,
    SCROLL_CAPTURE,
    0x212121,
    0xfafafa,
];

#[cfg(windows)]
pub(super) const COUNTDOWN_FONT: windows_sys::core::PCWSTR = windows_sys::w!("Segoe UI");
#[cfg(windows)]
pub(super) const WHEEL_FONT: windows_sys::core::PCWSTR = windows_sys::w!("Microsoft YaHei UI");
pub(super) const COUNTDOWN_SIDE: f32 = 152.;
pub(super) const COUNTDOWN_HEIGHT: f32 = 120.;
pub(super) const COUNTDOWN_FIT: f32 = 0.85;
pub(super) const COUNTDOWN_BLUR: f32 = 5.;
pub const WHEEL_CAPTION_DIP: i32 = 14;
pub const WHEEL_CAPTION_MIN: i32 = 8;
pub(super) const CAPTURE_EDGE_DIP: f32 = 2.;
