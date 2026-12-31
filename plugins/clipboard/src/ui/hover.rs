//! A read-only popup shares the history window's focus and input routing.
//! The hovered record is independent of the keyboard selection and of F2.
use super::*;
mod card;
mod route;
use gpui_kit::component::{ActiveTheme, label::Label};
use lesportal_ui::{ScrollContainer, design};
use route::{Aim, Side};
use std::{cell::Cell, rc::Rc, time::Duration};

#[derive(Clone, Copy, PartialEq)]
struct Target {
    id: i64,
    index: usize,
    bounds: Bounds<Pixels>,
}

struct Entry {
    target: Target,
    preview: Preview,
    // Freeze the outgoing image's dimensions during a crossfade.
    photo: Option<card::Photo>,
    scroll: Entity<ScrollHandle>,
}

#[derive(Default)]
pub(super) struct Hover {
    // GPUI fires on_hover only on transitions. Keep the pointer separate
    // from the request so a wheel can settle inside the same row.
    pub(super) pointed: Option<i64>,
    shown: Option<Entry>,
    previous: Option<Entry>,
    from_size: Option<Size<Pixels>>,
    natural_height: Rc<Cell<Option<Pixels>>>,
    work_area: Rc<Cell<Option<card::WorkArea>>>,
    entered: bool,
    exiting: bool,
    aim: Aim,
    pending: Option<Target>,
    response: Option<Preview>,
    delay: Option<Task<()>>,
    closing: Option<Task<()>>,
    in_popup: bool,
}

impl Hover {
    fn discard(value: Option<Preview>, cx: &mut App) {
        if let Some(Preview::Image(image)) = value {
            ImageSource::Image(image).remove_asset(cx);
        }
    }

    fn stop_read(&mut self, cx: &mut App) {
        self.delay = None;
        self.pending = None;
        // Dropping Loading also invalidates the controller's weak request.
        Self::discard(self.response.take(), cx);
    }

    pub(super) fn protecting(&self) -> bool {
        self.aim.protecting
    }

    fn drop_previous(&mut self, cx: &mut App) {
        Self::discard(self.previous.take().map(|entry| entry.preview), cx);
        self.from_size = None;
    }

    fn hide(&mut self, cx: &mut App) {
        self.drop_previous(cx);
        self.aim.reset(None);
        self.aim.card.set(None);
        self.natural_height.set(None);
        self.work_area.set(None);
        self.entered = false;
        self.exiting = false;
        Self::discard(self.shown.take().map(|entry| entry.preview), cx);
        self.closing = None;
        self.in_popup = false;
    }

    pub(super) fn cancel(&mut self, cx: &mut App) {
        self.stop_read(cx);
        self.hide(cx);
        self.pointed = None;
    }

    pub(super) fn visible(&self) -> bool {
        self.shown.is_some()
    }

    pub(super) fn showing(&self, id: i64) -> bool {
        self.shown
            .as_ref()
            .is_some_and(|entry| entry.target.id == id)
    }

    pub(super) fn content_mut(&mut self, id: i64) -> Option<&mut Preview> {
        self.pending.filter(|t| t.id == id)?;
        self.response.as_mut()
    }
}

impl HistoryWindow {
    // Only swap when the new payload and its own anchor are both ready.
    // Never carry the previous content across a scroll or query change.
    pub(super) fn refresh_hover(&mut self, w: &Window, cx: &mut App) {
        if let Some(Entry { target, .. }) = &self.hover.shown
            && self.hover_target(target.index, w, cx) != Some(*target)
        {
            self.hover.hide(cx);
        }
        let Some(next) = self.hover.pending else {
            return;
        };
        if self.pointed_target(next.index, w, cx) != Some(next) {
            self.hover.stop_read(cx);
        } else if !matches!(self.hover.response, None | Some(Preview::Loading(_))) {
            self.hover.drop_previous(cx);
            self.hover.previous = self.hover.shown.take();
            self.hover.from_size = self.hover.aim.card.get().map(|r| r.size);
            self.hover.natural_height.set(None);
            self.hover.work_area.set(None);
            self.hover.aim.reset(Some(w.mouse_position()));
            self.hover.exiting = false;
            if self.hover.previous.is_none() {
                gpui_kit::base::apply_system_reduce_motion(cx);
            }
            self.hover.shown = self.hover.response.take().map(|preview| Entry {
                target: next,
                preview,
                photo: None,
                scroll: cx.new(|_| ScrollHandle::new()),
            });
            self.hover.stop_read(cx);
        }
    }

    fn hover_target(&self, index: usize, window: &Window, cx: &App) -> Option<Target> {
        if self.busy
            || self.closing
            || self.handoff.is_some()
            || self.list.previous().is_some()
            || !matches!(self.page, Page::History)
            || !window.is_window_active()
        {
            return None;
        }
        let item = self.rows.get(index)?;
        let scroll = self.scroll.read(cx);
        let viewport = scroll.bounds();
        let (start, end) = self.layout.bounds(index)?;
        // Scroll layers use a snapped offset, including during wheel easing.
        let origin = viewport.top() + window.pixel_snap(scroll.offset().y);
        let top = window.pixel_snap(origin + start);
        let bottom = window.pixel_snap(origin + end).min(viewport.bottom());
        let top = top.max(viewport.top());
        (bottom > top).then(|| Target {
            id: item.id,
            index,
            bounds: Bounds::new(
                point(px(0.), top),
                size(window.viewport_size().width, bottom - top),
            ),
        })
    }

    // GPUI holds hover listeners during a wheel or touchpad gesture. A row
    // can still be visible after it has scrolled away from the pointer.
    // Check both when starting a read and when accepting its result. An open
    // popup can legitimately be hovered outside the list, so it is exempt.
    fn pointed_target(&self, index: usize, window: &Window, cx: &App) -> Option<Target> {
        let target = self.hover_target(index, window, cx)?;
        let p = window.mouse_position();
        (self.hover.pointed == Some(target.id)
            && self.pointer_in_rows(window, cx)
            && p.y >= target.bounds.top()
            && p.y < target.bounds.bottom())
        .then_some(target)
    }

    pub(super) fn sync_hover(&mut self, index: Option<usize>, w: &Window, cx: &mut Context<Self>) {
        if self.hover.aim.protecting || self.hover.in_popup {
            return;
        }
        let Some(id) = self.hover.pointed else {
            return;
        };
        let target = index.and_then(|i| self.pointed_target(i, w, cx));
        self.hover.closing = None;
        let settled = std::mem::take(&mut self.hover.aim.settled);
        let Some(target) = target else {
            self.hover.stop_read(cx);
            self.hover.exiting = self.hover.visible();
            return;
        };
        if self.hover.pending == Some(target) {
            return;
        }
        self.hover.stop_read(cx);
        if self.hover.showing(id) {
            self.hover.exiting = false;
            if self.hover.aim.start_missing() {
                self.hover.aim.reset(Some(w.mouse_position()));
            }
            return;
        }
        self.hover.pending = Some(target);
        self.hover.delay = Some(cx.spawn(async move |owner, cx| {
            if !settled {
                cx.background_executor()
                    .timer(Duration::from_millis(160))
                    .await;
            }
            let _ = owner.update(cx, |v, cx| {
                if v.hover.pending != Some(target) || v.hover.pointed != Some(id) || v.closing {
                    return;
                }
                // The controller checks this weak token before and after reading.
                let token = Arc::new(());
                let request = Arc::downgrade(&token);
                v.hover.response = Some(Preview::Loading(token));
                v.send(|execution| UiAction::Details {
                    execution,
                    id,
                    request,
                });
                cx.notify();
            });
        }));
    }

    pub(super) fn leave_row(&mut self, cx: &mut Context<Self>) {
        if self.hover.in_popup || self.hover.pointed.is_some() || self.hover.aim.protecting {
            return;
        }
        self.hover.stop_read(cx);
        if !self.hover.visible() {
            return;
        }
        // Allow the pointer to cross the gap into the scrollable popup.
        self.hover.closing = Some(cx.spawn(async move |owner, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(200))
                .await;
            let _ = owner.update(cx, |v, cx| {
                if !v.hover.in_popup && v.hover.pointed.is_none() {
                    v.hover.exiting = true;
                    cx.notify();
                }
            });
        }));
    }
}
