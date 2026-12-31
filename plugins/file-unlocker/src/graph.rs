//! A scrollable map of directory membership and observed usage. The visual
//! layer and the hit tests share the exact endpoints of each relation.
mod groups;
mod layout;

use crate::{
    presentation::{Art, art},
    scan::{Kind, Lock},
    ui::{Scope, Unlocker},
};
use gpui_kit::{assets::IconName, component::ActiveTheme, prelude::*, *};
pub(crate) use groups::group_indices;
use lesportal_ui::{
    ScrollContainer,
    design::{self, RelationLine, RelationStyle},
    kit_icon,
};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    rc::Rc,
};

#[derive(Clone, Copy, PartialEq)]
struct Pick {
    index: usize,
    scope: Scope,
    group: bool,
}

impl Pick {
    // Never transfer the focused row to whichever object now occupies
    // its old position after a query, regrouping, or a fresh scan.
    fn key(self, locks: &[Lock]) -> u64 {
        let lock = &locks[self.index];
        let mut key = DefaultHasher::new();
        std::mem::discriminant(&self.scope).hash(&mut key);
        self.group.hash(&mut key);
        match self.scope {
            Scope::File => lock.path.hash(&mut key),
            Scope::Directory => lock.path.parent().hash(&mut key),
            Scope::Process => (lock.pid, lock.created).hash(&mut key),
            Scope::Edge => (lock.pid, lock.created, &lock.path).hash(&mut key),
        }
        key.finish()
    }

    fn new(index: usize, scope: Scope) -> Self {
        Self {
            index,
            scope,
            group: false,
        }
    }

    fn apply(self, view: &mut Unlocker, cx: &mut Context<Unlocker>) {
        view.diagram.hot = None;
        if self.group {
            view.focus_group(self.index, cx);
        } else {
            // A click inside the map must not move the card under the pointer.
            view.diagram.framed = Some(self);
            view.select(self.index, self.scope, cx);
        }
    }

    fn matches(self, index: usize, locks: &[Lock]) -> bool {
        let Some(selected) = locks.get(self.index) else {
            return false;
        };
        let candidate = &locks[index];
        match self.scope {
            Scope::File => selected.path == candidate.path,
            Scope::Process => {
                (selected.pid, selected.created) == (candidate.pid, candidate.created)
            }
            Scope::Directory => selected.path.parent() == candidate.path.parent(),
            Scope::Edge => self.index == index,
        }
    }
}

struct Press {
    origin: Point<Pixels>,
    offset: Point<Pixels>,
    hit: Option<Pick>,
    moved: bool,
}

#[derive(Default)]
pub(crate) struct Diagram {
    target: PathBuf,
    scroll: Option<Entity<ScrollHandle>>,
    framed: Option<Pick>,
    size: Option<Size<Pixels>>,
    fit: Option<f32>,
    zoom: f32,
    anchor: Option<Point<Pixels>>,
    hot: Option<Pick>,
    press: Option<Press>,
}

impl Diagram {
    // Keep the last measured viewport through filters and fit-to-window. The
    // next sheet starts at its own selection, not the last manual pan.
    pub(crate) fn reset(&mut self) {
        *self = Self {
            target: std::mem::take(&mut self.target),
            scroll: self.scroll.take(),
            ..Default::default()
        };
    }

    pub(crate) fn fit_zoom(&self) -> f32 {
        self.fit.unwrap_or(1.)
    }

    fn position(
        &mut self,
        sheet: &layout::Sheet,
        selected: Option<Pick>,
        zoom: f32,
        handle: &ScrollHandle,
    ) {
        let initial = self.size.is_none() || self.framed != selected;
        let bounds = handle.bounds();
        let view = bounds.size;
        self.fit = Some(sheet.fit_zoom);
        // A selection from the list or inspector reveals that node once.
        // All other renders preserve panning, including hover and card clicks.
        if initial {
            self.framed = selected;
            handle.set_offset(sheet.initial_offset);
        } else if self.zoom != zoom
            && let Some(before) = self.size
        {
            let at = self
                .anchor
                .take()
                .map(|p| p - bounds.origin)
                .unwrap_or_else(|| point(view.width * 0.5, view.height * 0.5));
            let offset = handle.offset();
            let axis = |cursor: Pixels, size: Pixels, old: Pixels, new: Pixels, offset: Pixels| {
                let margin = (size - old).max(Pixels::ZERO) * 0.5;
                let fraction = (cursor - margin - offset).as_f32() / old.as_f32().max(1.);
                (cursor - new * fraction).clamp((size - new).min(Pixels::ZERO), Pixels::ZERO)
            };
            handle.set_offset(point(
                axis(at.x, view.width, before.width, sheet.size.width, offset.x),
                axis(
                    at.y,
                    view.height,
                    before.height,
                    sheet.size.height,
                    offset.y,
                ),
            ));
        }
        self.anchor = None;
        self.zoom = zoom;
        self.size = Some(sheet.size);
    }

    fn point_at(&mut self, next: Option<Pick>, cx: &mut Context<Unlocker>) {
        if self.hot != next {
            self.hot = next;
            cx.notify();
        }
    }
}

#[derive(Clone, Copy)]
enum Badge {
    None,
    Protected,
    Shared(usize),
}

struct Node {
    pos: Point<Pixels>,
    width: Pixels,
    title: String,
    note: String,
    tip: String,
    art: Art,
    badge: Badge,
    pick: Option<Pick>,
    selected: bool,
    related: bool,
}

impl Node {
    fn element(
        self,
        locks: &[Lock],
        body: Pixels,
        compact: bool,
        icon_size: f32,
        scale: f32,
        cx: &mut Context<Unlocker>,
    ) -> Div {
        let colors = design::RelationColors::new(cx);
        let (fill, outline) = if self.selected {
            (colors.selected, colors.active)
        } else if self.related {
            (colors.near, colors.wire)
        } else {
            (colors.node, colors.outline)
        };
        let accent = colors.accent.color();
        let muted = cx.theme().muted_foreground;
        let mut title = format!("{} · {}　{}", self.title, self.note, self.tip);
        let process = self.pick.filter(|p| p.scope == Scope::Process);
        let name = if let Some(pid) = process.filter(|_| compact) {
            // A pair of processes may have the exact same executable name.
            format!("PID {}", locks[pid.index].pid)
        } else {
            self.title
        };
        let mut top = design::inline_row().gap(design::COMPACT_INSET).child(
            design::emphasized_auxiliary(div().flex_1().min_w_0().truncate(), scale).child(name),
        );
        if matches!(self.badge, Badge::Protected) && !compact {
            top = top.child(
                design::sized_icon(kit_icon(IconName::LockKeyhole), design::INDICATOR_ICON_SIZE)
                    .text_color(cx.theme().warning)
                    .flex_shrink_0(),
            );
        }
        let mut labels = div().flex().flex_col().min_w_0().flex_1().child(top);
        if let Badge::Shared(count) = self.badge {
            title.push_str(&format!(" · {count} 个进程共同使用"));
        }
        if !compact {
            let mut meta = design::inline_row().gap(design::COMPACT_INSET);
            if !self.note.is_empty() {
                meta = meta.child(
                    design::caption(
                        div().min_w_0().truncate().text_color(if self.selected {
                            accent
                        } else {
                            muted
                        }),
                        scale,
                    )
                    .child(self.note),
                );
            }
            if let Badge::Shared(count) = self.badge {
                meta = meta
                    .child(
                        design::sized_icon(kit_icon(IconName::Users), design::INDICATOR_ICON_SIZE)
                            .text_color(accent)
                            .flex_shrink_0(),
                    )
                    .child(
                        design::caption(div().flex_none().text_color(accent), scale)
                            .child(format!("{count} 个进程")),
                    );
            }
            labels = labels.child(meta);
        }
        let mut content = design::inline_row().w_full().h(body);
        if !compact || self.width > px(142.) {
            let side = if self.art == Art::Folder {
                icon_size * 1.1
            } else {
                icon_size
            };
            content = content.child(art(self.art, side.min(body.as_f32()), cx));
        }
        let content = content.child(labels);
        let card = div()
            .absolute()
            .left(self.pos.x)
            .top(self.pos.y)
            .w(self.width)
            .rounded(design::CARD_RADIUS)
            .bg(fill.color())
            .border(design::HAIRLINE.pixels())
            .border_color(outline.color());
        let Some(pick) = self.pick else {
            // A path component has no corresponding action on an individual lock.
            return card.child(
                design::inline_row()
                    .px(design::FIELD_GAP)
                    .py(design::COMPACT_INSET)
                    .child(content),
            );
        };
        let id = pick.key(locks);
        let row = design::list_row(("usage-node", id), self.selected, false, cx)
            .scene(scale)
            .role(Role::Button)
            .aria_selected(self.selected)
            .accessibility_label(title.clone())
            .focusable()
            .tab_stop(true)
            .tooltip(move |w, cx| design::tooltip(title.clone(), w, cx))
            .child(content)
            .on_click(cx.listener(move |this, _, _, cx| pick.apply(this, cx)));
        card.child(hover_target("usage-hover", id, pick, cx).child(row))
    }
}

fn hover_target(
    name: &'static str,
    id: u64,
    pick: Pick,
    cx: &mut Context<Unlocker>,
) -> Stateful<Div> {
    div()
        .id((name, id))
        .on_hover(cx.listener(move |this, over: &bool, _, cx| {
            if *over || this.diagram.hot == Some(pick) {
                this.diagram.point_at(over.then_some(pick), cx);
            }
        }))
}

fn reference_label(
    position: Point<Pixels>,
    pick: Pick,
    highlighted: bool,
    locks: &[Lock],
    scale: f32,
    cx: &mut Context<Unlocker>,
) -> Div {
    let palette = design::RelationColors::new(cx);
    let id = pick.key(locks);
    let color = if highlighted {
        palette.accent.color()
    } else {
        cx.theme().muted_foreground
    };
    let label = design::list_row(("reference", id), false, false, cx)
        .scene(scale)
        .role(Role::Button)
        .focusable()
        .tab_stop(true)
        .accessibility_label(format!("目录引用 · PID {}", locks[pick.index].pid))
        .child(design::caption(div().text_color(color), scale).child("目录引用"))
        .on_click(cx.listener(move |this, _, _, cx| pick.apply(this, cx)));
    let extent = design::CAPTION * (5. * scale) + design::FIELD_GAP.pixels() * 2.;
    div()
        .absolute()
        .left(position.x - extent * 0.5)
        .top(position.y - design::CONTROL_HEIGHT * (0.5 * scale))
        .w(extent)
        .rounded(design::ROW_RADIUS)
        .bg(palette.canvas.color())
        .child(hover_target("reference-hover", id, pick, cx).child(label))
}

struct Edge {
    line: RelationLine,
    pick: Option<Pick>,
}

struct Links {
    edges: Vec<Edge>,
    size: Size<Pixels>,
}

impl Links {
    fn hit(&self, position: Point<Pixels>, handle: &ScrollHandle) -> Option<Pick> {
        let bounds = handle.bounds();
        let margin = point(
            (bounds.size.width - self.size.width).max(Pixels::ZERO) * 0.5,
            (bounds.size.height - self.size.height).max(Pixels::ZERO) * 0.5,
        );
        let local = position - bounds.origin - margin - handle.offset();
        let mut closest = None;
        let mut limit = design::FIELD_GAP.pixels().as_f32();
        for edge in &self.edges {
            let Some(pick) = edge.pick else { continue };
            let line = edge.line;
            if local.x < line.target.x - px(limit) || local.x > line.source.x + px(limit) {
                continue;
            }
            let distance = line.distance_to(local);
            if distance < limit {
                closest = Some(pick);
                limit = distance;
            }
        }
        closest
    }

    fn controls(
        self,
        scroll: ScrollHandle,
        hover: Option<Pick>,
        cx: &mut Context<Unlocker>,
    ) -> impl IntoElement + use<> {
        let lines = Rc::new(self);
        let down = lines.clone();
        let movement = lines.clone();
        let begin = scroll.clone();
        let handle = scroll.clone();
        div()
            .id("usage-links")
            .absolute()
            .inset_0()
            .when(
                hover.is_some_and(|p| p.scope == Scope::Edge || p.group),
                |d| d.cursor_pointer(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, _| {
                    this.diagram.press = Some(Press {
                        origin: ev.position,
                        offset: begin.offset(),
                        hit: down.hit(ev.position, &begin),
                        moved: false,
                    });
                }),
            )
            .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                let state = &mut this.diagram;
                if ev.pressed_button == Some(MouseButton::Left)
                    && let Some(press) = &mut state.press
                {
                    let delta = ev.position - press.origin;
                    press.moved |=
                        delta.x.abs().max(delta.y.abs()) > design::COMPACT_INSET.pixels();
                    if press.moved {
                        let max = handle.max_offset();
                        let offset = press.offset + delta;
                        handle.set_offset(point(
                            offset.x.clamp(-max.x, Pixels::ZERO),
                            offset.y.clamp(-max.y, Pixels::ZERO),
                        ));
                        state.point_at(None, cx);
                        cx.notify();
                    }
                } else {
                    state.press = None;
                    state.point_at(movement.hit(ev.position, &handle), cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseUpEvent, _, cx| {
                    if let Some(press) = this.diagram.press.take()
                        && !press.moved
                        && let Some(pick) = press.hit
                        && Some(pick) == lines.hit(ev.position, &scroll)
                    {
                        pick.apply(this, cx);
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.diagram.press = None),
            )
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                if !*over
                    && this
                        .diagram
                        .hot
                        .is_some_and(|p| p.scope == Scope::Edge || p.group)
                {
                    this.diagram.point_at(None, cx);
                }
            }))
    }
}

// The scroll handle receives its final inner bounds during child prepaint.
// Only a change in physical size needs another render, never a pan or hover.
fn viewport(scroll: &Entity<ScrollHandle>, content: Div, cx: &App) -> AnyElement {
    let handle = scroll.read(cx).clone();
    let before = handle.bounds().size;
    ScrollContainer::two_axis("unlocker-map", scroll, content, cx)
        .on_children_prepainted(move |_, window, _| {
            let after = handle.bounds();
            if !after.is_empty()
                && before.map(|n| window.pixel_snap(n)) != after.size.map(|n| window.pixel_snap(n))
            {
                window.request_animation_frame();
            }
        })
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn graph(
    target: &Path,
    locks: &[Lock],
    visible: &[usize],
    selected: Option<usize>,
    scope: Scope,
    zoom: f32,
    deep: bool,
    grouped: bool,
    scale: f32,
    state: &mut Diagram,
    cx: &mut Context<Unlocker>,
) -> AnyElement {
    if target != state.target {
        *state = Diagram {
            target: target.to_owned(),
            ..Default::default()
        };
    }
    let scroll = state
        .scroll
        .get_or_insert_with(|| cx.new(|_| ScrollHandle::new()))
        .clone();
    let handle = scroll.read(cx).clone();
    let bounds = handle.bounds();
    if bounds.is_empty() {
        let surface = div()
            .size_full()
            .bg(design::RelationColors::new(cx).canvas.color());
        return viewport(&scroll, surface, cx);
    }
    let selected = selected
        .filter(|i| visible.contains(i))
        .map(|i| Pick::new(i, scope));
    let hot = state.hot.filter(|p| visible.contains(&p.index));
    let sheet = match layout::arrange(
        target,
        locks,
        visible,
        selected,
        hot,
        zoom,
        deep,
        grouped,
        bounds.size,
        scale,
    ) {
        Ok(layout) => layout,
        Err(message) => {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p(design::CARD_PADDING)
                .child(design::muted(message, scale, cx))
                .into_any_element();
        }
    };
    state.position(&sheet, selected, zoom, &handle);
    let layer = design::relation_layer(sheet.edges.iter().map(|e| e.line).collect());
    let links = Links {
        edges: sheet.edges,
        size: sheet.size,
    };
    let mut body = div()
        .relative()
        .flex_none()
        .w(sheet.size.width)
        .h(sheet.size.height)
        .child(layer)
        .child(links.controls(handle, hot, cx));
    for (pos, w, label, count) in sheet.headers {
        let text = design::caption(
            div()
                .min_w_0()
                .truncate()
                .text_color(cx.theme().muted_foreground),
            scale,
        )
        .child(label);
        let mut header = design::inline_row()
            .absolute()
            .left(pos.x)
            .top(pos.y)
            .w(px(w))
            .child(text);
        if !sheet.compact || w > 128. * scale {
            header = header.child(design::count_badge(count.to_string(), scale, cx));
        }
        body = body.child(header);
    }
    for (position, pick, highlighted) in sheet.references {
        body = body.child(reference_label(
            position,
            pick,
            highlighted,
            locks,
            scale,
            cx,
        ));
    }
    for node in sheet.nodes {
        body =
            body.child(node.element(locks, sheet.body, sheet.compact, sheet.icon_size, scale, cx));
    }
    let view = cx.weak_entity();
    let wheel = design::zoom_wheel(move |ticks, point, _, cx| {
        if !ticks.is_finite() || ticks == 0. {
            return;
        }
        let _ = view.update(cx, |view, cx| {
            let next = (view.zoom + ticks * 0.1).clamp(0.5, 1.7);
            if view.zoom != next {
                view.diagram.anchor = Some(point);
                view.diagram.hot = None;
                view.diagram.press = None;
                view.zoom = next;
                cx.notify();
            }
        });
    });
    let content = div()
        .relative()
        .size_full()
        .flex_none()
        // On an axis that fits, leave the child at exactly 100%. Feeding
        // snapped bounds back as an absolute minimum can add a phantom pixel.
        .min_w_0()
        .min_h_0()
        .when(
            sheet.size.width > bounds.size.width + design::HAIRLINE.pixels(),
            |area| area.min_w(sheet.size.width),
        )
        .when(
            sheet.size.height > bounds.size.height + design::HAIRLINE.pixels(),
            |area| area.min_h(sheet.size.height),
        )
        .flex()
        .justify_center()
        .items_center()
        .bg(design::RelationColors::new(cx).canvas.color())
        .child(wheel)
        .child(body);
    viewport(&scroll, content, cx)
}
