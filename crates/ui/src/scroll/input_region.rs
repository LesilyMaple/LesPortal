use std::panic::Location;

use gpui_kit::{
    Along, AnyElement, App, Axis, Bounds, DispatchPhase, Element, ElementId, Entity,
    GlobalElementId, HitboxBehavior, HitboxId, InspectorElementId, IntoElement, LayoutId,
    MouseDownEvent, Pixels, ScrollEvent, Window,
};

use super::{
    WheelState,
    container::{MountedViewport, ThumbStyle},
};

pub(super) struct InputRegion {
    id: ElementId,
    axis: Axis,
    map_vertical: bool,
    scrollbar: Option<ThumbStyle>,
    viewport: Entity<MountedViewport>,
    child: AnyElement,
}

impl InputRegion {
    pub(super) fn new(
        id: ElementId,
        axis: Axis,
        map_vertical: bool,
        scrollbar: Option<ThumbStyle>,
        viewport: Entity<MountedViewport>,
        child: AnyElement,
    ) -> Self {
        Self {
            id,
            axis,
            map_vertical,
            scrollbar,
            viewport,
            child,
        }
    }
}

impl Element for InputRegion {
    type RequestLayoutState = ();
    type PrepaintState = (HitboxId, Option<AnyElement>);

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        crate::design::runtime::check_window_rem(window, cx);
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        self.child.prepaint(window, cx);
        self.viewport.read(cx).observe_uniform_height(window, cx);
        // Single-axis lists reserve the rail inside their own padding.
        // Canvases reserve both rails outside. Extend only across the
        // scrolling direction so the two tracks never share a hit target.
        let scrollbar = self.scrollbar.map(|style| {
            let mut bounds = bounds;
            if matches!(style, ThumbStyle::Canvas) {
                let gutter = crate::design::SCROLL_GUTTER.pixels();
                match self.axis {
                    Axis::Vertical => bounds.size.width += gutter,
                    Axis::Horizontal => bounds.size.height += gutter,
                }
            }
            let mut bar = self
                .viewport
                .read(cx)
                .scrollbar(self.axis, bounds.size.along(self.axis), style, window, cx)
                .id(ElementId::View(self.viewport.entity_id()))
                .viewport_bounds(bounds)
                .into_any_element();
            bar.prepaint_as_root(bounds.origin, bounds.size.into(), window, cx);
            bar
        });
        (hitbox.id, scrollbar)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        (hitbox, scrollbar): &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        // Register before the child so even a press on a blocking descendant cancels motion.
        window.on_mouse_event(|_: &MouseDownEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture {
                WheelState::cancel_window(window, cx);
            }
        });
        self.child.paint(window, cx);
        if let Some(scrollbar) = scrollbar {
            scrollbar.paint(window, cx);
        }
        // Capture runs in registration order. The deepest scrollable child gets the first chance.
        let hitbox = *hitbox;
        let viewport = self.viewport.downgrade();
        let wheel = self.viewport.read(cx).wheel.clone();
        let axis = self.axis;
        let map_vertical = self.map_vertical;
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if hitbox.should_handle_scroll(window) {
                wheel.update(cx, |state, cx| match phase {
                    DispatchPhase::Capture => {
                        state.route(&viewport, axis, map_vertical, event, window, cx)
                    }
                    DispatchPhase::Bubble => state.unclaimed(axis, map_vertical, event, window, cx),
                });
            } else if phase == DispatchPhase::Capture && event.delta.precise() {
                // A touchpad gesture can start over a sibling or a blocking popup.
                WheelState::cancel_window(window, cx);
            }
        });
    }
}
