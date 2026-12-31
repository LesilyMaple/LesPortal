use crate::design::{
    COMPACT_INSET, SCROLL_GUTTER,
    runtime::{HeightArea, StableHeight},
    window_tokens::{DRAG_THUMB_WIDTH, REGULAR_THUMB_WIDTH, SUBTLE_THUMB_WIDTH, ScrollbarTokens},
};
use gpui_kit::{
    Along, AnyElement, App, Axis, Div, Element, ElementId, Entity, IntoElement, Pixels, RenderOnce,
    ScrollHandle, Stateful, UniformList, UniformListScrollHandle, Window,
    component::{
        ActiveTheme,
        scroll::{Scrollbar, ScrollbarMode},
    },
    div,
    prelude::*,
};
use std::{cell::Cell, rc::Rc, time::Instant};

use super::{WheelPacket, WheelState, input_region::InputRegion, wheel_input};

/// A viewport using the project's wheel animation and native precise scrolling.
/// Give each viewport a stable ID and constrain its size in the scrolling direction.
#[derive(IntoElement)]
pub struct ScrollContainer {
    id: ElementId,
    axis: Axis,
    map_vertical: bool,
    scrollbar: Option<ThumbStyle>,
    source: Option<Handle>,
    content: Content,
}

#[derive(Clone, Copy)]
pub(super) enum ThumbStyle {
    Regular,
    Subtle,
    // Both axes surround the same clipped viewport, including the corner.
    Canvas,
}

enum Content {
    Div(Stateful<Div>),
    Uniform(UniformList),
    Tracked(AnyElement),
}

#[derive(Clone)]
enum Handle {
    Managed(ScrollHandle),
    Uniform(UniformListScrollHandle),
    Custom(Entity<ScrollHandle>),
}

impl Handle {
    fn key(&self) -> ElementId {
        match self {
            Self::Managed(_) => "managed-scroll".into(),
            // MountedViewport retains this Rc for the lifetime of the key.
            Self::Uniform(list) => (Rc::as_ptr(&list.0) as usize).into(),
            Self::Custom(entity) => ElementId::View(entity.entity_id()),
        }
    }
}

pub(super) struct MountedViewport {
    source: Handle,
    pub(super) wheel: Entity<WheelState>,
    row_height: StableHeight,
    last_scroll: Cell<(Pixels, Option<Instant>)>,
}

impl MountedViewport {
    pub(super) fn observe_uniform_height(&self, window: &Window, cx: &App) {
        let Handle::Uniform(list) = &self.source else {
            return;
        };
        // Fast stores the padded viewport in item and the exact row pitch
        // times the count in contents. Reading row bounds would subscribe to scroll offsets.
        let state = list.0.borrow();
        let count = state.base_handle.children_count();
        let size = state.last_item_size.and_then(|layout| {
            (count > 0 && layout.item.height > gpui_kit::Pixels::ZERO).then(|| {
                gpui_kit::size(
                    layout.item.width,
                    layout.contents.height * (count as f32).recip(),
                )
            })
        });
        self.row_height
            .observe(HeightArea::Uniform, size, 0, window, cx);
    }

    pub(super) fn handle(&self, cx: &App) -> ScrollHandle {
        match &self.source {
            Handle::Managed(handle) => handle.clone(),
            Handle::Uniform(list) => list.0.borrow().base_handle.clone(),
            Handle::Custom(entity) => entity.read(cx).clone(),
        }
    }

    // Measure the applied offset, including native touchpad motion, drag and
    // programmatic jumps. Each axis has its own MountedViewport.
    fn idle_fade(&self, axis: Axis, window: &mut Window, cx: &App) -> f32 {
        let offset = self.handle(cx).offset().along(axis);
        let (last, changed) = self.last_scroll.get();
        if offset != last {
            self.last_scroll.set((offset, Some(Instant::now())));
            return 0.;
        }
        let Some(changed) = changed else {
            return 1.;
        };
        // Kit schedules the idle redraw even in Always mode. Native pixel
        // scrolling can timestamp the event one frame before this prepaint.
        // Bridge that small gap if the wakeup precedes our deadline.
        let hold = gpui_kit::base::ScrollbarMotion::default().idle();
        let duration = cx.theme().motion_tokens().duration_fast;
        let age = changed.elapsed();
        if age < hold {
            if hold - age <= duration {
                window.request_animation_frame();
            }
            return 0.;
        }
        let elapsed = age - hold;
        if cx.reduce_motion() || elapsed >= duration {
            self.last_scroll.set((offset, None));
            return 1.;
        }
        window.request_animation_frame();
        elapsed.as_secs_f32() / duration.as_secs_f32()
    }

    pub(super) fn scrollbar(
        &self,
        axis: Axis,
        track_length: Pixels,
        style: ThumbStyle,
        window: &mut Window,
        cx: &App,
    ) -> Scrollbar {
        let bar = match &self.source {
            Handle::Managed(handle) => Scrollbar::new(handle),
            Handle::Uniform(list) => Scrollbar::new(list),
            Handle::Custom(entity) => Scrollbar::new(entity.read(cx)),
        };
        let tokens = ScrollbarTokens::new(cx, self.idle_fade(axis, window, cx), track_length);
        let (width, hover_width) = match style {
            ThumbStyle::Regular | ThumbStyle::Canvas => (REGULAR_THUMB_WIDTH, DRAG_THUMB_WIDTH),
            ThumbStyle::Subtle => (SUBTLE_THUMB_WIDTH, REGULAR_THUMB_WIDTH),
        };
        bar.axis(axis).mode(ScrollbarMode::Always).styles(|styles| {
            styles
                .track(|track| track.width(tokens.track_width).bg(tokens.track))
                .thumb(|thumb| {
                    thumb
                        .width(width)
                        .min_length(tokens.thumb_min_length)
                        // Kit subtracts both insets from the draggable length.
                        .inset(if tokens.thumb_min_length < DRAG_THUMB_WIDTH {
                            Pixels::ZERO
                        } else if tokens.thumb_min_length < DRAG_THUMB_WIDTH * 2. {
                            COMPACT_INSET.pixels() * 0.5
                        } else {
                            COMPACT_INSET.pixels()
                        })
                        .radius(DRAG_THUMB_WIDTH * 0.5)
                        .bg(tokens.normal)
                })
                .thumb_hover(|thumb| thumb.width(hover_width).bg(tokens.hover))
                .thumb_active(|thumb| thumb.width(DRAG_THUMB_WIDTH).bg(tokens.active))
        })
    }
}

impl ScrollContainer {
    /// Scroll a styled, identified div vertically, keeping its layout and children.
    pub fn vertical(viewport: Stateful<Div>) -> Self {
        Self::div(viewport.overflow_y_scroll(), Axis::Vertical)
    }

    /// Scroll a styled, identified div horizontally, keeping its layout and children.
    pub fn horizontal(viewport: Stateful<Div>) -> Self {
        Self::div(viewport.overflow_x_scroll(), Axis::Horizontal)
    }

    fn div(viewport: Stateful<Div>, axis: Axis) -> Self {
        Self {
            id: Element::id(&viewport).expect("a stateful div has an ID"),
            axis,
            map_vertical: false,
            scrollbar: None,
            source: None,
            content: Content::Div(viewport),
        }
    }

    /// Use the virtual list's own viewport and keep its item positioning API.
    pub fn uniform_list(mut list: UniformList, handle: &UniformListScrollHandle) -> Self {
        let id = Element::id(&list).expect("a uniform list has an ID");
        list.style().restrict_scroll_to_axis = Some(true);
        Self {
            id,
            axis: Axis::Vertical,
            map_vertical: false,
            scrollbar: None,
            source: Some(Handle::Uniform(handle.clone())),
            content: Content::Uniform(list.track_scroll(handle)),
        }
    }

    /// Scroll a large canvas or mixed content along both axes. Each axis has
    /// its own wheel state and scrollbar. Both use the same measured viewport.
    pub fn two_axis(
        id: &'static str,
        scroll: &Entity<ScrollHandle>,
        body: impl IntoElement,
        cx: &App,
    ) -> Div {
        let handle = scroll.read(cx);
        let viewport = div()
            .id((id, 0usize))
            .size_full()
            .overflow_scroll()
            .track_scroll(handle)
            .child(body);
        let mut vertical = Self::tracked((id, 1usize), Axis::Vertical, scroll, viewport);
        vertical.scrollbar = Some(ThumbStyle::Canvas);
        let mut horizontal = Self::tracked((id, 2usize), Axis::Horizontal, scroll, vertical);
        horizontal.scrollbar = Some(ThumbStyle::Canvas);
        // Leave space outside the native viewport. Its own bounds, scroll
        // limits, pointer mapping and fit calculations then agree on both axes.
        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .pr(SCROLL_GUTTER)
            .pb(SCROLL_GUTTER)
            .child(horizontal)
    }

    /// A variable-height vertical list whose owner uses the same handle for
    /// keyboard navigation or revealing a specific child.
    pub fn tracked_vertical(
        id: impl Into<ElementId>,
        handle: &Entity<ScrollHandle>,
        viewport: Stateful<Div>,
        _cx: &App,
    ) -> Self {
        let mut region = Self::vertical(viewport);
        region.id = id.into();
        region.source = Some(Handle::Custom(handle.clone()));
        region
    }

    /// Adapt a custom viewport bound to `handle.read(cx)` and handling native pixel input on `axis`.
    /// Retain the handle entity across renders. Create a new entity when replacing the handle,
    /// so a new viewport never inherits an outstanding animation from the previous instance.
    /// Example: `ScrollContainer::tracked("grid", Axis::Vertical, &self.scroll, grid)`.
    pub fn tracked(
        id: impl Into<ElementId>,
        axis: Axis,
        handle: &Entity<ScrollHandle>,
        child: impl IntoElement,
    ) -> Self {
        Self {
            id: id.into(),
            axis,
            map_vertical: false,
            scrollbar: None,
            source: Some(Handle::Custom(handle.clone())),
            content: Content::Tracked(child.into_any_element()),
        }
    }

    /// Show a draggable scrollbar on this axis whenever content exceeds the viewport.
    pub fn with_scrollbar(mut self) -> Self {
        self.scrollbar = Some(ThumbStyle::Regular);
        self
    }

    /// Draw a slimmer thumb on overflow, keeping the full hit area and drag width.
    pub fn with_subtle_scrollbar(mut self) -> Self {
        self.scrollbar = Some(ThumbStyle::Subtle);
        self
    }

    /// Reading views use the slim thumb and the same idle behavior as other lists.
    pub fn with_reading_scrollbar(self) -> Self {
        self.with_subtle_scrollbar()
    }

    /// Let an isolated horizontal strip use an ordinary vertical wheel to move sideways.
    /// Horizontal children inside a vertical scrolling page should keep the default.
    pub fn vertical_wheel_as_horizontal(mut self) -> Self {
        self.map_vertical = self.axis == Axis::Horizontal;
        self
    }

    /// Interrupt a pending wheel animation before navigation or programmatic scrolling.
    pub fn cancel(window: &Window, cx: &mut App) {
        WheelState::cancel_window(window, cx);
    }

    /// Read vertical wheel notches for a control inside this window's scroll container.
    /// Windows line/page preferences affect viewport scrolling, but not a control's step.
    /// Precise touchpad scrolling and horizontal gestures remain available to the viewport.
    pub fn vertical_wheel_ticks(event: &gpui_kit::ScrollEvent, window: &Window) -> Option<f32> {
        let packet = WheelPacket::from_event(event, window)?;
        if packet.axis != Axis::Vertical {
            return None;
        }
        Some(wheel_input::raw_delta(window).map_or(packet.direction.signum(), |(_, ticks)| ticks))
    }
}

impl RenderOnce for ScrollContainer {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let external = self.source.as_ref();
        let key = external.map_or_else(|| "managed-scroll".into(), Handle::key);
        let axis_key = match self.axis {
            Axis::Vertical => "scroll-y",
            Axis::Horizontal => "scroll-x",
        };
        let viewport = window.with_id(self.id.clone(), |window| {
            window.with_id(axis_key, |window| {
                window.use_keyed_state(key, cx, |window, cx| MountedViewport {
                    wheel: WheelState::for_window(window, cx),
                    row_height: StableHeight::default(),
                    last_scroll: Cell::default(),
                    source: external
                        .cloned()
                        .unwrap_or_else(|| Handle::Managed(ScrollHandle::new())),
                })
            })
        });
        // Reserve once on the actual viewport, not on every item. Keep
        // that space stable as overflow, hover state or row count changes.
        let reserve =
            self.scrollbar.is_some() && !matches!(self.scrollbar, Some(ThumbStyle::Canvas));
        let child = match self.content {
            Content::Div(div) => {
                let div = if self.map_vertical {
                    div
                } else {
                    div.restrict_scroll_to_axis()
                };
                div.when(reserve, |v| gutter(v, self.axis))
                    .track_scroll(&viewport.read(cx).handle(cx))
                    .into_any_element()
            }
            Content::Uniform(list) => list
                .when(reserve, |v| gutter(v, self.axis))
                .into_any_element(),
            Content::Tracked(child) if reserve => gutter(div().size_full(), self.axis)
                .child(child)
                .into_any_element(),
            Content::Tracked(child) => child,
        };
        InputRegion::new(
            self.id,
            self.axis,
            self.map_vertical,
            self.scrollbar,
            viewport,
            child,
        )
    }
}

fn gutter<V: Styled>(view: V, axis: Axis) -> V {
    match axis {
        Axis::Vertical => view.pr(SCROLL_GUTTER),
        Axis::Horizontal => view.pb(SCROLL_GUTTER),
    }
}
