mod container;
mod curve;
mod input_region;
mod wheel_input;

pub use container::ScrollContainer;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui_kit::{
    Along, App, Axis, Context, Entity, Global, Modifiers, Pixels, Point, ScrollDelta, ScrollEvent,
    ScrollHandle, ScrollSource, Subscription, WeakEntity, Window, WindowId, prelude::*, px,
};

use container::MountedViewport;
use curve::WheelCurve;

const TRANSACTION_TIMEOUT: Duration = Duration::from_millis(500);
const POINTER_SLOP: f32 = 10.0;

#[derive(Clone, PartialEq)]
struct Target {
    viewport: WeakEntity<MountedViewport>,
    axis: Axis,
}

impl Target {
    fn handle(&self, cx: &App) -> Option<ScrollHandle> {
        Some(self.viewport.upgrade()?.read(cx).handle(cx))
    }

    fn write(&self, handle: &ScrollHandle, value: f32, cx: &mut App) {
        let offset = handle.offset();
        if offset.along(self.axis) != px(value) {
            handle.set_offset(offset.apply_along(self.axis, |_| px(value)));
            // GPUI's keyed state notifies the view that actually rendered this viewport.
            cx.notify(self.viewport.entity_id());
        }
    }
}

#[derive(Clone, Copy)]
struct WheelPacket {
    axis: Axis,
    lines: f32,
    direction: f32,
}

impl WheelPacket {
    fn from_event(event: &ScrollEvent, window: &Window) -> Option<Self> {
        let ScrollDelta::Lines(lines) = event.delta else {
            return None;
        };
        if event.source != ScrollSource::Pointer {
            return None;
        }
        let (axis, direction) = if let Some(raw) = wheel_input::raw_delta(window) {
            raw
        } else if lines.x.abs() > lines.y.abs() {
            (Axis::Horizontal, lines.x)
        } else if lines.y != 0.0 {
            (Axis::Vertical, lines.y)
        } else {
            return None;
        };
        Some(Self {
            axis,
            lines: lines.along(axis),
            direction,
        })
    }

    fn matches(&self, axis: Axis, map_vertical: bool) -> bool {
        self.axis == axis
            || (map_vertical && self.axis == Axis::Vertical && axis == Axis::Horizontal)
    }
}

struct Transaction {
    owner: Option<Target>,
    anchor: Point<Pixels>,
    last_event: Instant,
    modifiers: Modifiers,
    packet: WheelPacket,
    first_consumed: bool,
}

impl Transaction {
    fn new(
        event: &ScrollEvent,
        packet: WheelPacket,
        now: Instant,
        owner: Option<Target>,
        consumed: bool,
    ) -> Self {
        Self {
            owner,
            anchor: event.position,
            last_event: now,
            modifiers: event.modifiers,
            packet,
            first_consumed: consumed,
        }
    }

    fn continues(&self, event: &ScrollEvent, now: Instant, packet: WheelPacket) -> bool {
        let dx = f32::from(event.position.x - self.anchor.x);
        let dy = f32::from(event.position.y - self.anchor.y);
        now.duration_since(self.last_event) < TRANSACTION_TIMEOUT
            && dx * dx + dy * dy < POINTER_SLOP * POINTER_SLOP
            && event.modifiers == self.modifiers
            && self.packet.axis == packet.axis
            && (self.first_consumed || self.packet.direction.signum() == packet.direction.signum())
            && self
                .owner
                .as_ref()
                .is_none_or(|owner| owner.viewport.is_upgradable())
    }
}

struct Motion {
    owner: Target,
    curve: WheelCurve,
    pending: Option<(f32, Instant)>,
    written: f32,
}

impl Motion {
    fn target(&self) -> f32 {
        self.pending.map_or_else(|| self.curve.target(), |p| p.0)
    }
}

#[derive(Default)]
struct WindowWheels(HashMap<WindowId, WeakEntity<WheelState>>);
impl Global for WindowWheels {}

struct WheelState {
    transaction: Option<Transaction>,
    motion: Option<Motion>,
    frame_pending: bool,
    _subscriptions: [Subscription; 2],
}

impl WheelState {
    fn existing(window: &Window, cx: &App) -> Option<Entity<Self>> {
        let id = window.window_handle().window_id();
        cx.try_global::<WindowWheels>()?.0.get(&id)?.upgrade()
    }

    fn for_window(window: &mut Window, cx: &mut App) -> Entity<Self> {
        if let Some(state) = Self::existing(window, cx) {
            return state;
        }
        let handle = window.window_handle();
        wheel_input::install(window);
        let state = cx.new(|cx: &mut Context<Self>| {
            let weak = cx.weak_entity();
            let key = cx.intercept_keystrokes(move |_, window, cx| {
                if window.window_handle() == handle {
                    let _ = weak.update(cx, |state, _| state.cancel());
                }
            });
            let activation = cx.observe_window_activation(window, |state, window, cx| {
                state.cancel();
                if window.is_window_active() {
                    gpui_kit::base::apply_system_reduce_motion(cx);
                }
            });
            Self {
                transaction: None,
                motion: None,
                frame_pending: false,
                _subscriptions: [key, activation],
            }
        });
        let windows = &mut cx.default_global::<WindowWheels>().0;
        windows.retain(|_, state| state.is_upgradable());
        windows.insert(handle.window_id(), state.downgrade());
        state
    }

    fn cancel_window(window: &Window, cx: &mut App) {
        if let Some(state) = Self::existing(window, cx)
            && (state.read(cx).transaction.is_some() || state.read(cx).motion.is_some())
        {
            state.update(cx, |state, _| state.cancel());
        }
    }

    fn cancel(&mut self) {
        self.transaction = None;
        self.motion = None;
    }

    fn route(
        &mut self,
        viewport: &WeakEntity<MountedViewport>,
        axis: Axis,
        map_vertical: bool,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(packet) = WheelPacket::from_event(event, window) else {
            self.cancel();
            return;
        };
        let now = Instant::now();
        let previous = self
            .transaction
            .take()
            .filter(|t| t.continues(event, now, packet));
        let owner = match &previous {
            Some(t) => t.owner.clone(),
            None if packet.matches(axis, map_vertical) => Some(Target {
                viewport: viewport.clone(),
                axis,
            }),
            None => return, // A matching ancestor can still claim the packet in capture.
        };
        let Some(owner) = owner else {
            self.transaction = previous;
            return;
        };
        let Some(handle) = owner.handle(cx) else {
            self.cancel();
            return;
        };
        let extent = f32::from(handle.bounds().size.along(owner.axis));
        let delta = wheel_input::distance(window, packet.lines, packet.axis, owner.axis, extent);
        if previous.is_none() {
            gpui_kit::base::apply_system_reduce_motion(cx);
        }
        let enabled = delta.is_finite() && delta != 0.0;
        let consumed = enabled && self.scroll_by(&owner, &handle, delta, now, window, cx);
        if previous.is_none() && enabled && !consumed {
            // A newly hit child is at its limit. Give a same-axis parent a chance.
            return;
        }
        if !enabled {
            self.motion = None;
        }
        let mut transaction =
            previous.unwrap_or_else(|| Transaction::new(event, packet, now, Some(owner), consumed));
        transaction.last_event = now;
        self.transaction = Some(transaction);
        cx.stop_propagation();
    }

    fn unclaimed(
        &mut self,
        axis: Axis,
        map_vertical: bool,
        event: &ScrollEvent,
        window: &Window,
        cx: &mut App,
    ) {
        let Some(packet) = WheelPacket::from_event(event, window) else {
            return;
        };
        let now = Instant::now();
        // Capture has visited all candidates. Remember the empty target once, including
        // when several nested regions receive the same unclaimed event in bubble.
        match &mut self.transaction {
            Some(t) if t.continues(event, now, packet) => t.last_event = now,
            _ => {
                self.motion = None;
                self.transaction = Some(Transaction::new(event, packet, now, None, false));
            }
        }
        if packet.matches(axis, map_vertical) {
            cx.stop_propagation();
        }
    }

    fn scroll_by(
        &mut self,
        owner: &Target,
        handle: &ScrollHandle,
        delta: f32,
        now: Instant,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let axis = owner.axis;
        let min = -f32::from(handle.max_offset().along(axis));
        let position = f32::from(handle.offset().along(axis)).clamp(min, 0.0);
        // A child already at its edge must leave the parent's in-flight curve intact.
        if self.motion.as_ref().is_some_and(|m| m.owner != *owner)
            && (position + delta).clamp(min, 0.0) == position
        {
            return false;
        }
        if self.motion.as_ref().is_some_and(|motion| {
            motion.owner != *owner || (motion.written - position).abs() > 0.01
        }) {
            self.motion = None;
        }
        let previous = self
            .motion
            .as_ref()
            .map_or(position, Motion::target)
            .clamp(min, 0.0);
        let target = (previous + delta).clamp(min, 0.0);
        if cx.reduce_motion() {
            self.motion = None;
            owner.write(handle, target, cx);
        } else if target != previous {
            if let Some(motion) = &mut self.motion {
                motion.pending = Some((target, now));
            } else {
                let lead = window
                    .refresh_interval(cx)
                    .unwrap_or(Duration::from_secs_f64(1.0 / 60.0));
                self.motion = Some(Motion {
                    owner: owner.clone(),
                    curve: WheelCurve::new(position, target, now, lead),
                    pending: None,
                    written: position,
                });
                self.advance(now, cx);
            }
            self.schedule(window, cx);
        }
        target != previous || (target - position) * delta > 0.0
    }

    fn schedule(&mut self, window: &Window, cx: &Context<Self>) {
        if self.frame_pending || self.motion.is_none() {
            return;
        }
        self.frame_pending = true;
        let state = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            let _ = state.update(cx, |state, cx| {
                state.frame_pending = false;
                state.advance(Instant::now(), cx);
                state.schedule(window, cx);
            });
        });
    }

    fn advance(&mut self, now: Instant, cx: &mut Context<Self>) {
        let Some(motion) = &mut self.motion else {
            return;
        };
        let Some(handle) = motion.owner.handle(cx) else {
            self.cancel();
            return;
        };
        let axis = motion.owner.axis;
        let min = -f32::from(handle.max_offset().along(axis));
        let actual = f32::from(handle.offset().along(axis));
        if (actual.clamp(min, 0.0) - motion.written).abs() > 0.01 {
            self.cancel();
            return;
        }
        if let Some((target, when)) = motion.pending.take() {
            motion.curve.retarget(target.clamp(min, 0.0), when);
        }
        let target = motion.curve.target().clamp(min, 0.0);
        if target != motion.curve.target() {
            motion.curve.retarget(target, now);
        }
        let (value, done) = if cx.reduce_motion() {
            (target, true)
        } else {
            motion.curve.sample(now)
        };
        motion.written = value.clamp(min, 0.0);
        motion.owner.write(&handle, motion.written, cx);
        if done {
            self.motion = None;
        }
    }
}
