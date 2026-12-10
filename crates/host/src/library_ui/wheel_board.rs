//! The two configuration windows share slot descriptions and the runtime wheel's polar geometry.
use super::wheel_editor::{entry_title, scope_name, unavailable_title};
use crate::catalog::wheel::{WheelBinding, WheelLayout};
use crate::desktop::{WheelGeometry, WheelPoint};
use crate::library::LibraryState;
use gpui_kit::component::{ActiveTheme, label::Label};
use gpui_kit::{
    App, ClickEvent, Div, FontWeight, Hsla, MouseButton, PathBuilder, Pixels, Point, Window,
    canvas, div, point, prelude::*, px,
};
use lesportal_ui::zh;
use std::{cell::Cell, f32::consts::FRAC_PI_4, rc::Rc};

pub(super) struct SlotInfo {
    pub slot: u8,
    pub title: String,
    pub origin: &'static str,
    pub local: bool,
    pub binding: Option<WheelBinding>,
    pub unavailable: Option<String>,
    short_title: String,
}

pub(super) fn describe_slots(
    state: &LibraryState,
    layout: &WheelLayout,
    scope: &str,
) -> Vec<SlotInfo> {
    (0..24)
        .map(|slot| describe_slot(state, layout, scope, slot))
        .collect()
}

pub(super) fn describe_slot(
    state: &LibraryState,
    layout: &WheelLayout,
    scope: &str,
    slot: u8,
) -> SlotInfo {
    let (binding, local) = layout.effective(scope, slot);
    let origin = if scope.is_empty() {
        zh!("wheel.scopeGlobal")
    } else if local {
        zh!("wheel.scopeLocal")
    } else {
        zh!("wheel.scopeInherited")
    };
    let (title, short_title, unavailable) = match binding {
        Some(b) => match state.wheel_entry(b) {
            Ok(entry) => (entry_title(&entry), entry.title, None),
            Err(reason) => {
                let title = unavailable_title(state, b);
                (title.clone(), title, Some(reason))
            }
        },
        None => {
            let title = if local {
                zh!("wheel.appEmpty")
            } else {
                zh!("wheel.unbound")
            };
            (title.to_owned(), String::new(), None)
        }
    };
    // Titles supplied by plugins often start with a plugin name followed by a full-width colon.
    let short_title = short_title
        .split_once('：')
        .map(|(_, suffix)| suffix.trim())
        .filter(|suffix| !suffix.is_empty())
        .unwrap_or(&short_title)
        .to_owned();
    SlotInfo {
        slot,
        title,
        origin,
        local,
        binding: binding.cloned(),
        unavailable,
        short_title,
    }
}

pub(super) enum BoardEvent {
    Select(u8),
    Drop {
        scope: String,
        from: u8,
        to: u8,
        binding: WheelBinding,
    },
}

const MARGIN: i32 = 44;
const ARROW_OFFSET: i32 = 22;
const ARROW_HIT_RADIUS: f64 = 22.;
const ARROWS: [&str; 8] = ["↑", "↗", "→", "↘", "↓", "↙", "←", "↖"];

// Click and drag share this conversion. Runtime geometry is in physical pixels; all coordinates
// here are local logical pixels, with an equivalent 96-DPI geometry.
fn slot_at(geometry: WheelGeometry, origin: Point<Pixels>, pointer: Point<Pixels>) -> Option<u8> {
    let local = pointer - origin;
    let at = WheelPoint(
        local.x.as_f32().round() as i32,
        local.y.as_f32().round() as i32,
    );
    let slot = geometry.hit(at)?;
    if slot < 16 {
        return Some(slot);
    }
    // The runtime has infinite outward reach. A settings card also contains empty space,
    // so only the eight explicit extension controls can be picked outside the wheel.
    let offset = geometry.slot_offset(slot, ARROW_OFFSET);
    let dx = f64::from(at.0 - geometry.center.0 - offset.0);
    let dy = f64::from(at.1 - geometry.center.1 - offset.1);
    (dx.hypot(dy) <= ARROW_HIT_RADIUS).then_some(slot)
}

fn point_at(center: Point<Pixels>, radius: f32, angle: f32) -> Point<Pixels> {
    center + point(px(radius * angle.sin()), px(-radius * angle.cos()))
}

fn sector_outline(
    mut path: PathBuilder,
    center: Point<Pixels>,
    geometry: WheelGeometry,
    slot: u8,
) -> PathBuilder {
    let (inside, outside) = if slot < 8 {
        (geometry.middle(), geometry.inner())
    } else {
        (geometry.inner(), geometry.radius)
    };
    let (inside, outside) = (inside as f32, outside as f32);
    let angle = f32::from(slot % 8) * FRAC_PI_4;
    let start = angle - FRAC_PI_4 * 0.5;
    let end = angle + FRAC_PI_4 * 0.5;
    path.move_to(point_at(center, inside, start));
    path.line_to(point_at(center, outside, start));
    path.arc_to(
        point(px(outside), px(outside)),
        px(0.),
        false,
        true,
        point_at(center, outside, end),
    );
    path.line_to(point_at(center, inside, end));
    path.arc_to(
        point(px(inside), px(inside)),
        px(0.),
        false,
        false,
        point_at(center, inside, start),
    );
    path.close();
    path
}

fn paint_sector(
    path: PathBuilder,
    center: Point<Pixels>,
    geometry: WheelGeometry,
    slot: u8,
    color: Hsla,
    window: &mut Window,
) {
    if let Ok(sector) = sector_outline(path, center, geometry, slot).build() {
        window.paint_path(sector, color);
    }
}

struct PressedSlot {
    slot: u8,
    position: Point<Pixels>,
    scope: String,
    binding: Option<WheelBinding>,
}

#[derive(Default)]
struct Pointer {
    hovered: Option<u8>,
    pressed: Option<PressedSlot>,
    dragging: bool,
}

impl Pointer {
    fn press(
        &mut self,
        slot: Option<u8>,
        position: Point<Pixels>,
        scope: &str,
        bindings: &[Option<WheelBinding>],
    ) {
        self.dragging = false;
        self.pressed = slot.map(|slot| PressedSlot {
            slot,
            position,
            scope: scope.to_owned(),
            binding: bindings.get(usize::from(slot)).cloned().flatten(),
        });
    }

    fn drag_started(&self, position: Point<Pixels>) -> bool {
        self.pressed.as_ref().is_some_and(|start| {
            start.binding.is_some() && (position - start.position).magnitude() > 2.
        })
    }

    fn release(
        &mut self,
        slot: Option<u8>,
        position: Point<Pixels>,
        scope: &str,
        editable: bool,
    ) -> Option<BoardEvent> {
        let dragged = self.dragging || self.drag_started(position);
        self.dragging = false;
        let start = self.pressed.take()?;
        let slot = slot?;
        if scope != start.scope {
            return None;
        }
        if dragged {
            if !editable || start.slot == slot {
                return None;
            }
            return Some(BoardEvent::Drop {
                scope: start.scope,
                from: start.slot,
                to: slot,
                binding: start.binding?,
            });
        }
        (start.slot == slot).then_some(BoardEvent::Select(slot))
    }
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

/// The textual position list supplies the focusable/accessible equivalent for all 24 targets.
pub(super) fn render_board(
    slots: &[SlotInfo],
    scope: &str,
    selected: u8,
    radius: f32,
    surface: Hsla,
    editable: bool,
    window: &mut Window,
    cx: &mut App,
    on_event: impl Fn(BoardEvent, &mut Window, &mut App) + 'static,
) -> Div {
    let radius = radius.round().max(48.) as i32;
    let half = radius + MARGIN;
    let geometry = WheelGeometry {
        center: WheelPoint(half, half),
        radius,
        dpi: 96,
        relocated: false,
    };
    let half = half as f32;
    let diameter = 2. * half;
    let pointer = window.use_keyed_state("wheel-board-pointer", cx, |_, _| Pointer::default());
    let hovered = pointer.read(cx).hovered;
    let dragging = pointer.read(cx).dragging;
    let theme = cx.theme();
    let (line, ring, hover, active) = (
        theme.foreground.opacity(0.36),
        theme.ring,
        theme.list_hover,
        theme.primary.opacity(0.17),
    );
    let origin = Rc::new(Cell::new(point(px(0.), px(0.))));
    let paint_origin = origin.clone();
    let layer = canvas(
        move |bounds, _, _| paint_origin.set(bounds.origin),
        move |bounds, (), window, _| {
            let center = bounds.center();
            if let Some(hovered) = hovered.filter(|slot| *slot < 16 && *slot != selected) {
                paint_sector(
                    PathBuilder::fill(),
                    center,
                    geometry,
                    hovered,
                    hover,
                    window,
                );
            }
            if selected < 16 {
                paint_sector(
                    PathBuilder::fill(),
                    center,
                    geometry,
                    selected,
                    active,
                    window,
                );
            }
            // Draw each spoke once; the two concentric div borders are independent of sector fills.
            let mut spokes = PathBuilder::stroke(px(1.));
            for d in 0..8 {
                let angle = (d as f32 + 0.5) * FRAC_PI_4;
                spokes.move_to(point_at(center, geometry.middle() as f32, angle));
                spokes.line_to(point_at(center, geometry.radius as f32, angle));
            }
            if let Ok(path) = spokes.build() {
                window.paint_path(path, line);
            }
            for slot in [
                Some(selected),
                hovered.filter(|&slot| dragging && slot != selected),
            ]
            .into_iter()
            .flatten()
            .filter(|&slot| slot < 16)
            {
                paint_sector(
                    PathBuilder::stroke(px(2.)),
                    center,
                    geometry,
                    slot,
                    ring,
                    window,
                );
            }
            if selected < 16 {
                let outer = if selected < 8 {
                    geometry.inner()
                } else {
                    geometry.radius
                };
                let mark = point_at(
                    center,
                    outer as f32 - 9.,
                    (f32::from(selected % 8) - 0.27) * FRAC_PI_4,
                );
                let mut tick = PathBuilder::stroke(px(2.));
                tick.move_to(mark + point(px(-3.), px(0.)));
                tick.line_to(mark + point(px(-1.), px(2.)));
                tick.line_to(mark + point(px(4.), px(-3.)));
                if let Ok(path) = tick.build() {
                    window.paint_path(path, ring);
                }
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full();

    let mut board = div()
        .id("wheel-board")
        .relative()
        .size(px(diameter))
        .flex_none();
    for border_radius in [radius, geometry.inner(), geometry.middle()] {
        let r = border_radius as f32;
        board = board.child(
            div()
                .absolute()
                .left(px(half - r))
                .top(px(half - r))
                .size(px(r * 2.))
                .rounded_full()
                .border_1()
                .border_color(line)
                .when(border_radius == radius, |circle| circle.bg(surface)),
        );
    }
    board = board.child(layer);
    let text_scale = lesportal_ui::system_text_scale();
    let font = 14. * text_scale;
    let fg = theme.foreground;
    let muted = theme.muted_foreground;
    let center_width = (geometry.middle() as f32 * 2. - 8.).max(1.);
    board = board.child(
        at_center(half, half, center_width, center_width)
            .child(
                Label::new(scope_name(scope).to_owned())
                    .truncate()
                    .text_size(px(font))
                    .text_color(fg),
            )
            .child(
                Label::new(zh!("wheel.runtime.releaseCancel"))
                    .truncate()
                    .text_size(px(font))
                    .text_color(muted),
            ),
    );
    for slot in slots {
        let offset = geometry.slot_offset(slot.slot, ARROW_OFFSET);
        let x = half + offset.0 as f32;
        let y = half + offset.1 as f32;
        let color = if slot.unavailable.is_some() {
            theme.danger
        } else {
            fg
        };
        let current = selected == slot.slot;
        if slot.slot >= 16 {
            let size = 32.;
            board = board.child(
                at_center(x, y, size, size)
                    .rounded_full()
                    .when(slot.binding.is_some(), |el| {
                        el.border_1().border_color(color)
                    })
                    .when(hovered == Some(slot.slot), |el| el.bg(hover))
                    .when(current, |el| el.bg(active).border_2().border_color(ring))
                    .child(
                        Label::new(ARROWS[(slot.slot % 8) as usize])
                            .text_size(px(20.))
                            .text_color(if current {
                                ring
                            } else if slot.binding.is_some() {
                                color
                            } else {
                                muted
                            }),
                    ),
            );
        } else if slot.binding.is_some() {
            let width = radius as f32 * if slot.slot < 8 { 0.31 } else { 0.36 };
            board = board.child(
                at_center(x, y, width, (radius as f32 * 0.28).min(2.5 * font)).child(
                    Label::new(slot.short_title.clone())
                        .w_full()
                        .text_size(px(font))
                        .line_height(px(font * 1.15))
                        .line_clamp(2)
                        .text_color(color)
                        .when(current, |el| el.font_weight(FontWeight::SEMIBOLD)),
                ),
            );
        }
    }

    // A read-only board never starts a drag and needs no copies of binding target IDs.
    let bindings = if editable {
        slots
            .iter()
            .map(|slot| slot.binding.clone())
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let press_origin = origin.clone();
    let press_pointer = pointer.clone();
    let press_scope = scope.to_owned();
    board = board.on_mouse_down(MouseButton::Left, move |event, _, cx| {
        let hit = slot_at(geometry, press_origin.get(), event.position);
        press_pointer.update(cx, |state, cx| {
            let was_dragging = state.dragging;
            state.press(hit, event.position, &press_scope, &bindings);
            if was_dragging {
                cx.notify();
            }
        });
    });

    let move_origin = origin.clone();
    let move_pointer = pointer.clone();
    board = board.on_mouse_move(move |event, _, cx| {
        let hit = slot_at(geometry, move_origin.get(), event.position);
        let state = move_pointer.read(cx);
        let dragging = event.dragging() && (state.dragging || state.drag_started(event.position));
        let repaint = state.hovered != hit || state.dragging != dragging;
        if repaint || (!event.dragging() && state.pressed.is_some()) {
            move_pointer.update(cx, |state, cx| {
                if !event.dragging() {
                    state.pressed = None;
                }
                state.hovered = hit;
                state.dragging = dragging;
                if repaint {
                    cx.notify();
                }
            });
        }
    });
    let scope = scope.to_owned();
    let release_origin = origin.clone();
    let release_pointer = pointer.clone();
    let on_event = Rc::new(on_event);
    let release_event = on_event.clone();
    board = board
        .on_mouse_up(MouseButton::Left, move |event, window, cx| {
            let hit = slot_at(geometry, release_origin.get(), event.position);
            let action = release_pointer.update(cx, |state, cx| {
                let was_dragging = state.dragging;
                let action = state.release(hit, event.position, &scope, editable);
                if was_dragging {
                    cx.notify();
                }
                action
            });
            if let Some(action) = action {
                release_event(action, window, cx);
            }
        })
        .on_click(move |event, window, cx| {
            if let ClickEvent::Touch(touch) = event
                && let Some(slot) = slot_at(geometry, origin.get(), touch.position)
            {
                on_event(BoardEvent::Select(slot), window, cx);
            }
        });
    let outside_pointer = pointer.clone();
    board = board
        .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
            if outside_pointer.read(cx).pressed.is_some() {
                outside_pointer.update(cx, |state, cx| {
                    state.pressed = None;
                    if state.dragging {
                        state.dragging = false;
                        cx.notify();
                    }
                });
            }
        })
        .on_hover(move |over, _, cx| {
            if !*over && pointer.read(cx).hovered.is_some() {
                pointer.update(cx, |state, cx| {
                    state.hovered = None;
                    cx.notify();
                });
            }
        });
    div().flex_none().child(board)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::TargetId;

    #[test]
    fn config_board_limits_outward_hits_to_the_eight_arrows() {
        let radius = 150;
        let half = radius + MARGIN;
        let geometry = WheelGeometry {
            center: WheelPoint(half, half),
            radius,
            dpi: 96,
            relocated: false,
        };
        let origin = point(px(103.5), px(71.25));
        let center = origin + point(px(half as f32), px(half as f32));
        let at = |dx: i32, dy: i32| {
            slot_at(
                geometry,
                origin,
                center + point(px(dx as f32), px(dy as f32)),
            )
        };
        assert_eq!(at(0, 0), None);
        assert_eq!(at(0, -geometry.middle()), None);
        assert_eq!(at(geometry.inner(), 0), Some(2));
        assert_eq!(at(geometry.inner() + 1, 0), Some(10));
        assert_eq!(at(radius, 0), Some(10));
        for slot in 0..24 {
            let offset = geometry.slot_offset(slot, ARROW_OFFSET);
            assert_eq!(at(offset.0, offset.1), Some(slot));
        }
        // Inside the diagram's bounding square but outside any extension control.
        assert_eq!(at(half - 1, half - 1), None);
        assert_eq!(at(radius, -60), None);
    }

    #[test]
    fn config_board_drag_keeps_press_binding_and_rejects_cross_scope_or_blank_drop() {
        let original = WheelBinding {
            target: TargetId {
                plugin: "p".into(),
                action: "first".into(),
                config: None,
            },
            contract: "1".into(),
        };
        let mut bindings = [Some(original.clone())];
        let mut pointer = Pointer::default();
        let start = point(px(10.), px(10.));
        let end = point(px(90.), px(30.));
        pointer.press(Some(0), start, "one.exe", &bindings);
        bindings[0].as_mut().unwrap().target.action = "replacement".into();
        let Some(BoardEvent::Drop {
            scope,
            from,
            to,
            binding,
        }) = pointer.release(Some(18), end, "one.exe", true)
        else {
            panic!("expected a drop");
        };
        assert_eq!(
            (scope.as_str(), from, to, &binding),
            ("one.exe", 0, 18, &original)
        );
        assert!(pointer.release(Some(18), end, "one.exe", true).is_none());

        pointer.press(Some(0), start, "one.exe", &bindings);
        assert!(pointer.release(Some(18), end, "two.exe", true).is_none());
        pointer.press(Some(0), start, "one.exe", &bindings);
        assert!(pointer.release(None, end, "one.exe", true).is_none());
        pointer.press(Some(0), start, "one.exe", &bindings);
        assert!(pointer.release(Some(18), end, "one.exe", false).is_none());
    }
}
