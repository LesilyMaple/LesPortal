//! A path into the preview is not a request to inspect every row it crosses.
use super::*;

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Side {
    #[default]
    Right,
    Left,
    Above,
    Below,
}

#[derive(Default)]
pub(super) struct Aim {
    pub(super) side: Side,
    pub(super) card: Rc<Cell<Option<Bounds<Pixels>>>>,
    start: Option<Point<Pixels>>,
    last: Option<Point<Pixels>>,
    furthest: Option<Pixels>,
    pub(super) protecting: bool,
    pub(super) settled: bool,
}

enum Path {
    Gap,
    Toward,
    Away,
}

impl Aim {
    pub(super) fn start_missing(&self) -> bool {
        self.start.is_none()
    }

    pub(super) fn reset(&mut self, cursor: Option<Point<Pixels>>) {
        self.last = cursor;
        self.furthest = None;
        self.start = cursor;
        self.protecting = false;
        self.settled = false;
    }

    fn route(&mut self, p: Point<Pixels>, source: Bounds<Pixels>) -> Path {
        self.last = Some(p);
        let Some(card) = self.card.get() else {
            return Path::Away;
        };
        // In each orientation u increases toward the card and v runs along
        // its near edge. Include the list inset adjacent to a side preview.
        let inset = design::LIST_INSET.pixels();
        let (start, edge, lo, hi) = match self.side {
            Side::Right => (
                source.right() - inset - design::SCROLL_GUTTER.pixels(),
                card.left(),
                card.top(),
                card.bottom(),
            ),
            Side::Left => (
                -source.left() - inset,
                -card.right(),
                card.top(),
                card.bottom(),
            ),
            Side::Above => (-source.top(), -card.bottom(), card.left(), card.right()),
            Side::Below => (source.bottom(), card.top(), card.left(), card.right()),
        };
        let axes = |p: Point<Pixels>| match self.side {
            Side::Right => (p.x, p.y),
            Side::Left => (-p.x, p.y),
            Side::Above => (-p.y, p.x),
            Side::Below => (p.y, p.x),
        };
        let (u, v) = axes(p);
        if u >= start && u <= edge && v >= lo && v <= hi {
            return Path::Gap;
        }
        if source.contains(&p) {
            self.start = Some(p);
            self.furthest = Some(u);
            return Path::Away;
        }
        if let Some(origin) = self.start {
            let (a, b) = axes(origin);
            // Permit small hand tremors, but measure backtracking from the
            // furthest point so travelling away slowly does not hold the card.
            let tolerance = design::COMPACT_INSET.pixels() + design::HAIRLINE.pixels();
            let furthest = self.furthest.unwrap_or(a).max(u);
            if edge > a && furthest - u <= tolerance && u <= edge {
                let t = (furthest - a) / (edge - a);
                if v >= b + (lo - b) * t - tolerance && v <= b + (hi - b) * t + tolerance {
                    self.furthest = Some(furthest);
                    return Path::Toward;
                }
            }
        }
        self.start = None;
        Path::Away
    }
}

impl HistoryWindow {
    pub(in crate::ui) fn preview_pointer(
        &mut self,
        event: &MouseMoveEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Entry { target, .. }) = &self.hover.shown else {
            return;
        };
        let aim = &mut self.hover.aim;
        if self.hover.in_popup || self.hover.exiting || aim.last == Some(event.position) {
            return;
        }
        let path = aim.route(event.position, target.bounds);
        let was_protected = aim.protecting;
        aim.protecting = !matches!(path, Path::Away);
        if aim.protecting != was_protected {
            cx.notify();
        }
        if !aim.protecting {
            if was_protected {
                self.hover.closing = None;
                self.leave_row(cx);
            }
            return;
        }
        self.hover.stop_read(cx);
        self.hover.closing = None;
        if matches!(path, Path::Toward) {
            // Restart only on movement, never on an animation frame. A stop
            // over a neighbour counts as the full dwell for that row.
            self.hover.closing = Some(cx.spawn(async move |owner, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                let _ = owner.update(cx, |v, cx| {
                    v.hover.aim.reset(None);
                    if v.hover.pointed.is_some() {
                        v.hover.aim.settled = true;
                    } else if !v.hover.in_popup {
                        v.hover.exiting = true;
                    }
                    cx.notify();
                });
            }));
        }
    }

    pub(in crate::ui) fn leave_panel(
        &mut self,
        inside: &bool,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !*inside && self.hover.aim.protecting {
            self.hover.aim.reset(None);
            self.hover.closing = None;
            self.leave_row(cx);
        }
    }
}
