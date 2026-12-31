//! Measurements specific to compound controls. The base scale and shared roles
//! live in the parent module.
use super::COMPACT_INSET;
use gpui_kit::{Pixels, px};

pub(crate) const QUERY_MIN_HEIGHT: Pixels = px(40.);
pub(super) const KEY_BASE_WIDTH: Pixels = px(2.);

/// Reserve room for the largest ordinal so selecting an item never moves the text.
pub(super) fn order_badge_width(total: usize, scale: f32) -> Pixels {
    const DIGIT_WIDTH: Pixels = px(9.);
    const MIN_WIDTH: Pixels = px(22.);
    let digits = (total.max(1).ilog10() + 1) as f32;
    (DIGIT_WIDTH * digits + COMPACT_INSET * 2.).max(MIN_WIDTH) * scale
}
