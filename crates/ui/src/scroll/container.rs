use gpui_kit::{
    AnyElement, App, Axis, Div, Element, ElementId, Entity, IntoElement, RenderOnce, ScrollHandle,
    Stateful, UniformList, UniformListScrollHandle, Window,
    component::{
        ActiveTheme, Colorize,
        scroll::{Scrollbar, ScrollbarMode},
    },
    prelude::*,
    px, transparent_black,
};
use std::rc::Rc;

use super::{WheelPacket, WheelState, input_region::InputRegion, wheel_input};

/// A viewport using the project's wheel animation and native precise scrolling.
/// Give each viewport a stable ID and constrain its size in the scrolling direction.
#[derive(IntoElement)]
pub struct ScrollContainer {
    id: ElementId,
    axis: Axis,
    map_vertical: bool,
    show_scrollbar: bool,
    content: Content,
}

enum Content {
    Div(Stateful<Div>),
    Tracked { handle: Handle, child: AnyElement },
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
}

impl MountedViewport {
    pub(super) fn handle(&self, cx: &App) -> ScrollHandle {
        match &self.source {
            Handle::Managed(handle) => handle.clone(),
            Handle::Uniform(list) => list.0.borrow().base_handle.clone(),
            Handle::Custom(entity) => entity.read(cx).clone(),
        }
    }

    pub(super) fn scrollbar(&self, axis: Axis, cx: &App) -> Scrollbar {
        let bar = match &self.source {
            Handle::Managed(handle) => Scrollbar::new(handle),
            Handle::Uniform(list) => Scrollbar::new(list),
            Handle::Custom(entity) => Scrollbar::new(entity.read(cx)),
        };
        let theme = cx.theme();
        let normal = theme.muted_foreground.alpha(1.);
        let active = theme.foreground.alpha(1.);
        let hover = active.mix(normal, 0.5);
        bar.axis(axis).mode(ScrollbarMode::Always).styles(|styles| {
            styles
                .track(|track| track.width(px(16.)).bg(transparent_black()))
                .thumb(|thumb| thumb.width(px(6.)).radius(px(4.)).bg(normal))
                .thumb_hover(|thumb| thumb.width(px(8.)).bg(hover))
                .thumb_active(|thumb| thumb.width(px(8.)).bg(active))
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
            show_scrollbar: false,
            content: Content::Div(viewport),
        }
    }

    /// Use the virtual list's own viewport and keep its item positioning API.
    pub fn uniform_list(mut list: UniformList, handle: &UniformListScrollHandle) -> Self {
        let id = Element::id(&list).expect("a uniform list has an ID");
        list.style().restrict_scroll_to_axis = Some(true);
        Self::with_handle(
            id,
            Axis::Vertical,
            Handle::Uniform(handle.clone()),
            list.track_scroll(handle),
        )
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
        Self::with_handle(id.into(), axis, Handle::Custom(handle.clone()), child)
    }

    fn with_handle(id: ElementId, axis: Axis, handle: Handle, child: impl IntoElement) -> Self {
        Self {
            id,
            axis,
            map_vertical: false,
            show_scrollbar: false,
            content: Content::Tracked {
                handle,
                child: child.into_any_element(),
            },
        }
    }

    /// Show a draggable scrollbar on this axis whenever content exceeds the viewport.
    pub fn with_scrollbar(mut self) -> Self {
        self.show_scrollbar = true;
        self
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
        let external = match &self.content {
            Content::Div(_) => None,
            Content::Tracked { handle, .. } => Some(handle),
        };
        let key = external.map_or_else(|| "managed-scroll".into(), Handle::key);
        let axis_key = match self.axis {
            Axis::Vertical => "scroll-y",
            Axis::Horizontal => "scroll-x",
        };
        let viewport = window.with_id(self.id.clone(), |window| {
            window.with_id(axis_key, |window| {
                window.use_keyed_state(key, cx, |window, cx| MountedViewport {
                    wheel: WheelState::for_window(window, cx),
                    source: external
                        .cloned()
                        .unwrap_or_else(|| Handle::Managed(ScrollHandle::new())),
                })
            })
        });
        let child = match self.content {
            Content::Div(div) => {
                let div = if self.map_vertical {
                    div
                } else {
                    div.restrict_scroll_to_axis()
                };
                div.track_scroll(&viewport.read(cx).handle(cx))
                    .into_any_element()
            }
            Content::Tracked { child, .. } => child,
        };
        InputRegion::new(
            self.id,
            self.axis,
            self.map_vertical,
            self.show_scrollbar,
            viewport,
            child,
        )
    }
}
