//! Slot geometry and pointer interactions for the configuration wheel.
mod scene;
mod slots;

use crate::catalog::wheel::WheelLayout;
use gpui_kit::{Div, FocusHandle, Pixels, Point, div, point, prelude::*, px};
use std::sync::Arc;

pub(super) use scene::render_scene_board;
pub(super) use slots::{
    DIRECTIONS, RINGS, SlotInfo, describe_slot, describe_slots, entry_title, position,
    unavailable_title,
};

pub(super) enum BoardEvent {
    Select(u8, FocusHandle, Point<Pixels>),
    Drop {
        base: Arc<WheelLayout>,
        scope: String,
        from: u8,
        to: u8,
        at: Point<Pixels>,
    },
}

// Keep the snapshot shown at pointer-down: both ends of a drop must still
// match when the user chooses how to place the action.
struct Press {
    base: Arc<WheelLayout>,
    scope: String,
    slot: u8,
    at: Point<Pixels>,
    dragged: bool,
}

impl Press {
    fn update(&mut self, at: Point<Pixels>) {
        self.dragged |= (at - self.at).magnitude() > 4.;
    }
}

fn point_at(center: Point<Pixels>, radius: f32, angle: f32) -> Point<Pixels> {
    center + point(px(radius * angle.sin()), px(-radius * angle.cos()))
}

fn at_center(x: f32, y: f32, width: f32, height: f32) -> Div {
    div()
        .absolute()
        .left(px(x - width / 2.))
        .top(px(y - height / 2.))
        .w(px(width))
        .h(px(height))
        .flex()
        .flex_col()
        .justify_center()
        .text_center()
        .overflow_hidden()
}
