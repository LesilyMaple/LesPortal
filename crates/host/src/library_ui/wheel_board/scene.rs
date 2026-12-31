use super::{BoardEvent, Press, at_center, point_at, position, slots::SlotInfo};
use crate::catalog::wheel::{WheelLayout, WheelScene};
use crate::desktop::{WheelGeometry, WheelPoint};
use gpui_kit::{
    App, ClickEvent, Div, FocusHandle, KeyDownEvent, MouseButton, Pixels, Point, Role, Window,
    component::{ActiveTheme, label::Label},
    div, point,
    prelude::*,
    px,
};
use lesportal_ui::{design, zh};
use std::{cell::Cell, f32::consts::FRAC_PI_4, rc::Rc, sync::Arc};

// The runtime's outward gestures have unbounded reach. Give them a finite third
// annulus in settings, retaining the same hit function and stable slot numbers.
#[derive(Clone, Copy)]
struct Disk {
    wheel: WheelGeometry,
    radius: i32,
}

impl Disk {
    fn new(diameter: f32) -> Self {
        let radius = (diameter * 0.5).floor().max(1.) as i32;
        Self {
            wheel: WheelGeometry {
                center: WheelPoint(radius, radius),
                radius: (radius as f32 * 0.70).round() as i32,
                dpi: 96,
                relocated: false,
            },
            radius,
        }
    }

    fn bounds(self, slot: u8) -> (f32, f32) {
        let (inner, outer) = match slot / 8 {
            0 => (self.wheel.middle(), self.wheel.inner()),
            1 => (self.wheel.inner(), self.wheel.radius),
            _ => (self.wheel.radius, self.radius),
        };
        (inner as f32, outer as f32)
    }

    fn hit(self, origin: Point<Pixels>, pointer: Point<Pixels>) -> Option<u8> {
        let at = pointer - origin;
        let radius = self.radius as f32;
        if (at.x.as_f32() - radius).hypot(at.y.as_f32() - radius) > radius {
            return None;
        }
        self.wheel.hit(WheelPoint(
            at.x.as_f32().round() as i32,
            at.y.as_f32().round() as i32,
        ))
    }
}

struct Input {
    focus: [FocusHandle; 24],
    press: Option<Press>,
    hovered: Option<u8>,
}

impl Input {
    fn pressed(&self) -> Option<u8> {
        self.press.as_ref().filter(|p| !p.dragged).map(|p| p.slot)
    }
}

pub(in crate::library_ui) fn render_scene_board(
    slots: &[SlotInfo],
    scene: &WheelScene,
    layout: Arc<WheelLayout>,
    selected: u8,
    editable: bool,
    diameter: f32,
    scale: f32,
    surface: design::ColorToken,
    window: &mut Window,
    cx: &mut App,
    on_event: impl Fn(BoardEvent, &mut Window, &mut App) + 'static,
) -> (Div, Div) {
    let disk = Disk::new(diameter);
    let radius = disk.radius as f32;
    let input = window.use_keyed_state("scene-wheel-input", cx, |_, cx| Input {
        focus: std::array::from_fn(|_| cx.focus_handle()),
        hovered: None,
        press: None,
    });
    let handles = &input.read(cx).focus;
    let focused = handles.iter().position(|f| f.is_focused(window));
    let tab_slot = focused.unwrap_or(usize::from(selected));
    let inspected = input.read(cx).hovered;
    let hovered = inspected.filter(|_| editable);
    let pressed = input.read(cx).pressed().filter(|_| editable);
    let theme = cx.theme();
    let colors = design::WheelColors::from_theme(theme);
    let line = colors.divider;
    let local = layout.slots.get(&scene.id);
    let detail = &slots[inspected.or(focused.map(|i| i as u8)).unwrap_or(selected) as usize];
    let status = format!(
        "{} · {} · {}",
        position(detail.slot),
        detail.title,
        detail.origin
    );
    let count = local.map_or(0, |slots| slots.len());
    let unavailable = slots
        .iter()
        .filter(|info| info.unavailable.is_some())
        .count();
    let summary = design::inline_row()
        .w_full()
        .flex_shrink_0()
        .when(!scene.id.is_empty() && count > 0, |el| {
            el.child(local_marker(cx))
        })
        .child(
            design::muted(
                if scene.id.is_empty() {
                    format!(zh!("wheel.overview.configured"), count)
                } else {
                    format!(zh!("host.wheelScene.localCount"), count)
                },
                scale,
                cx,
            )
            .flex_shrink_0(),
        )
        .when(unavailable > 0, |el| {
            el.child(design::error(
                format!(zh!("wheel.overview.unavailable"), unavailable),
                scale,
                cx,
            ))
        })
        .child(
            design::muted(status, scale, cx)
                .flex_1()
                .min_w_0()
                .truncate()
                .text_right(),
        );
    let mut board = div()
        .id("scene-wheel")
        .role(Role::Group)
        .aria_label(scene.name().to_owned())
        .tab_group()
        .relative()
        .size(px(radius * 2.))
        .when(hovered.is_some(), |s| s.cursor_pointer())
        .flex_none();
    for edge in [
        disk.radius,
        disk.wheel.radius,
        disk.wheel.inner(),
        disk.wheel.middle(),
    ] {
        let r = edge as f32;
        board = board.child(
            div()
                .absolute()
                .left(px(radius - r))
                .top(px(radius - r))
                .size(px(2. * r))
                .rounded_full()
                .border(design::HAIRLINE.pixels())
                .border_color(line.color())
                .when(edge == disk.radius, |s| s.bg(surface))
                .when(edge == disk.wheel.middle(), |s| s.bg(colors.center)),
        );
    }
    let origin = Rc::new(Cell::new(point(px(0.), px(0.))));
    let sectors = design::WheelSectors {
        radii: [
            px(disk.wheel.middle() as f32),
            px(disk.wheel.inner() as f32),
            px(disk.wheel.radius as f32),
            px(radius),
        ],
        selected,
        hovered,
        pressed,
        focused: focused.map(|slot| slot as u8),
    };
    board = board.child(sectors.overlay(origin.clone(), cx));

    let on_event = Rc::new(on_event);
    let text_line = design::AUXILIARY_LINE_HEIGHT.as_f32() * scale;
    for info in slots {
        let slot = info.slot;
        let (inside, outside) = disk.bounds(slot);
        let mid = (inside + outside) * 0.5;
        let center = point_at(
            point(px(radius), px(radius)),
            mid,
            f32::from(slot % 8) * FRAC_PI_4,
        );
        let depth = outside - inside;
        let across = 2. * mid * (FRAC_PI_4 * 0.5).sin();
        let (width, height) = match slot % 4 {
            0 => (across * 0.83, depth * 0.86),
            2 => (depth * 0.90, across * 0.84),
            _ => (across.min(depth) * 0.91, across.min(depth) * 0.88),
        };
        let mut tooltip = format!(
            "{} · {} · {} · {}",
            scene.name(),
            position(slot),
            info.title,
            info.origin
        );
        if let Some(reason) = &info.unavailable {
            tooltip.push('\n');
            tooltip.push_str(reason);
        }
        let mut target = at_center(center.x.as_f32(), center.y.as_f32(), width, height)
            .id(("scene-sector", usize::from(slot)))
            .items_center()
            .role(Role::Button)
            .aria_label(tooltip.clone())
            .aria_disabled(!editable)
            .tooltip(move |w, cx| design::tooltip(tooltip.clone(), w, cx));
        if editable {
            let activate = on_event.clone();
            let focus = handles[usize::from(slot)].clone();
            target = target
                .track_focus(&focus.clone().tab_stop(usize::from(slot) == tab_slot))
                .on_click(move |event, w, cx| {
                    if let ClickEvent::Keyboard(key) = event {
                        activate(
                            BoardEvent::Select(slot, focus.clone(), key.bounds.center()),
                            w,
                            cx,
                        );
                        cx.stop_propagation();
                    }
                });
        }
        if info.bound {
            let color = if info.unavailable.is_some() {
                theme.danger
            } else {
                theme.foreground
            };
            let mut title_height = height;
            // Reserve one line for the title before sizing artwork on the inner ring.
            if let Some(icon) = &info.icon {
                let (sector, occupied) = lesportal_ui::IconView::wheel_preview(
                    target,
                    icon,
                    px(width),
                    px(height - text_line),
                    scale,
                    cx,
                );
                title_height -= occupied.as_f32();
                target = sector;
            }
            let wrap = title_height >= 2. * text_line;
            target = target.child(
                Label::new(info.title.clone())
                    .w_full()
                    .text_center()
                    .map(|text| design::auxiliary(text, scale))
                    .text_color(color)
                    .map(|s| if wrap { s.line_clamp(2) } else { s.truncate() }),
            );
        }
        if !info.bound {
            target = target.child(
                lesportal_ui::kit_icon(gpui_kit::assets::IconName::Plus)
                    .size(design::INDICATOR_ICON_SIZE * scale)
                    .text_color(theme.muted_foreground),
            );
        }
        board = board.child(target);
        if !scene.id.is_empty() && local.is_some_and(|settings| settings.contains_key(&slot)) {
            let marker = point_at(
                point(px(radius), px(radius)),
                outside - design::FIELD_GAP.pixels().as_f32(),
                f32::from(slot % 8) * FRAC_PI_4,
            );
            let offset = design::FIELD_GAP.pixels() * 0.5;
            board = board.child(
                local_marker(cx)
                    .absolute()
                    .left(marker.x - offset)
                    .top(marker.y - offset),
            );
        }
    }
    // A read-only board still lets users inspect the slot summary and tooltips.
    let move_input = input.clone();
    let move_origin = origin.clone();
    let hover_input = input.clone();
    let board = board
        .on_mouse_move(move |event, _, cx| {
            let hit = disk.hit(move_origin.get(), event.position);
            move_input.update(cx, |state, cx| {
                let pressing = state.pressed();
                if let Some(press) = state.press.as_mut() {
                    if event.dragging() {
                        press.update(event.position);
                    } else {
                        state.press = None;
                    }
                }
                if state.hovered != hit || pressing != state.pressed() {
                    state.hovered = hit;
                    cx.notify();
                }
            });
        })
        .on_hover(move |over, _, cx| {
            if !*over {
                hover_input.update(cx, |state, cx| {
                    state.hovered = None;
                    state.press = None;
                    cx.notify();
                });
            }
        });
    if !editable {
        return (div().flex_none().child(board), summary);
    }
    let press_input = input.clone();
    let press_origin = origin.clone();
    let press_scope = scene.id.clone();
    let release_input = input.clone();
    let release_scope = scene.id.clone();
    let release_event = on_event.clone();
    let release_origin = origin.clone();
    let touch_input = input.clone();
    let key_input = input;
    let board = board
        .on_mouse_down(MouseButton::Left, move |event, _, cx| {
            let hit = disk.hit(press_origin.get(), event.position);
            press_input.update(cx, |state, cx| {
                state.hovered = hit;
                state.press = hit.map(|slot| Press {
                    base: layout.clone(),
                    scope: press_scope.clone(),
                    slot,
                    at: event.position,
                    dragged: false,
                });
                cx.notify();
            });
        })
        .on_mouse_up(MouseButton::Left, move |event, w, cx| {
            let pressed = release_input.update(cx, |state, cx| {
                let press = state.press.take();
                if press.is_some() {
                    cx.notify();
                }
                press
            });
            let Some(mut press) = pressed else { return };
            let Some(to) = disk.hit(release_origin.get(), event.position) else {
                return;
            };
            if press.scope != release_scope {
                return;
            }
            press.update(event.position);
            let focus = release_input.read(cx).focus[usize::from(to)].clone();
            let action = if press.dragged {
                if press.slot == to || press.base.effective(&press.scope, press.slot).0.is_none() {
                    return;
                }
                BoardEvent::Drop {
                    base: press.base,
                    scope: press.scope,
                    from: press.slot,
                    to,
                    at: event.position,
                }
            } else if press.slot == to {
                BoardEvent::Select(to, focus.clone(), event.position)
            } else {
                return;
            };
            focus.focus(w, cx);
            release_event(action, w, cx);
        })
        .on_key_down(move |event: &KeyDownEvent, w, cx| {
            if event.keystroke.modifiers != Default::default() {
                return;
            }
            let focus = &key_input.read(cx).focus;
            let Some(slot) = focus.iter().position(|f| f.is_focused(w)) else {
                return;
            };
            let next = match event.keystroke.key.as_str() {
                "left" => slot / 8 * 8 + (slot + 7) % 8,
                "right" => slot / 8 * 8 + (slot + 1) % 8,
                "up" => (slot + 16) % 24,
                "down" => (slot + 8) % 24,
                _ => return,
            };
            focus[next].clone().focus(w, cx);
            cx.stop_propagation();
            w.prevent_default();
        })
        .on_click(move |event, w, cx| {
            if let ClickEvent::Touch(e) = event
                && let Some(slot) = disk.hit(origin.get(), e.position)
            {
                let focus = touch_input.read(cx).focus[usize::from(slot)].clone();
                focus.focus(w, cx);
                on_event(BoardEvent::Select(slot, focus, e.position), w, cx);
            }
        });
    (div().flex_none().child(board), summary)
}

fn local_marker(cx: &App) -> Div {
    div()
        .size(design::FIELD_GAP.pixels())
        .rounded_full()
        .flex_shrink_0()
        .bg(cx.theme().primary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_board_scene_rings_keep_gesture_ids_and_exclude_the_hub_and_corners() {
        let origin = point(px(32.5), px(91.));
        for diameter in [340., 433., 720.] {
            let disk = Disk::new(diameter);
            let r = px(disk.radius as f32);
            let center = origin + point(r, r);
            assert_eq!(disk.hit(origin, center), None);
            assert_eq!(disk.hit(origin, origin), None);
            for slot in 0..24 {
                let (inside, outside) = disk.bounds(slot);
                let at = point_at(
                    center,
                    (inside + outside) / 2.,
                    f32::from(slot % 8) * FRAC_PI_4,
                );
                assert_eq!(disk.hit(origin, at), Some(slot));
            }
        }
    }
}
