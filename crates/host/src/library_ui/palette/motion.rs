//! Move just the painted surface, never the target of Enter or a mouse hit.
use super::result_row_height;
use gpui_kit::{
    App, Bounds, Pixels, UniformListScrollHandle, Window,
    base::motion::{Transition, TransitionState},
    px,
};
use std::time::Duration;

#[derive(Default)]
pub(in crate::library_ui) struct SelectionMotion {
    clock: TransitionState<f32>,
    origin: Option<usize>,
    target: Option<usize>,
    viewport: Option<(Bounds<Pixels>, Pixels, Pixels)>,
}

#[derive(Clone, Copy, Default)]
pub(in crate::library_ui) struct Highlight(Option<(f32, Pixels)>);

impl Highlight {
    /// Each intersecting row paints only its slice, underneath its own text.
    pub(in crate::library_ui) fn lift(self, row: usize, selected: bool) -> Option<Pixels> {
        let Some((position, height)) = self.0 else {
            return selected.then_some(px(0.));
        };
        let delta = position - row as f32;
        (delta.abs() < 1.).then_some(height * delta)
    }
}

impl SelectionMotion {
    pub(in crate::library_ui) fn step(&mut self, from: Option<usize>, to: usize) {
        if from == Some(to) {
            return;
        }
        if self.target.is_none() || self.target != from {
            *self = Self {
                origin: from,
                ..Self::default()
            };
        }
        self.target = Some(to);
    }

    pub(in crate::library_ui) fn sample(
        &mut self,
        scroll: &UniformListScrollHandle,
        scale: f32,
        window: &mut Window,
        cx: &mut App,
    ) -> Highlight {
        let Some(target) = self.target else {
            return Highlight::default();
        };
        let row = result_row_height(scale);
        let handle = &scroll.0.borrow().base_handle;
        let bounds = handle.bounds();
        let offset = handle.offset().y;
        let viewport = (bounds, offset, row);
        let top = row * target as f32 + offset;
        // A viewport change invalidates previous row coordinates. The scroll
        // container, not this animation, moves content into view.
        if self
            .viewport
            .replace(viewport)
            .is_some_and(|v| v != viewport)
            || top < px(0.)
            || top + row > bounds.size.height
        {
            *self = Self::default();
            return Highlight::default();
        }
        let timing = Transition::new(Duration::from_millis(140));
        if let Some(origin) = self.origin.take() {
            self.clock.sample(origin as f32, timing.clone(), window, cx);
        }
        let position = self.clock.sample(target as f32, timing, window, cx).value;
        if position == target as f32 {
            *self = Self::default();
            return Highlight::default();
        }
        Highlight(Some((position, row)))
    }
}
