use super::*;
use gpui_kit::{assets::IconName, component::ActiveTheme};
use lesportal_ui::{ScrollContainer, design, kit_icon};
use std::collections::HashMap;

pub(super) fn preview_slot(
    item: &Item,
    thumbnail: Option<Arc<Image>>,
    width: Pixels,
    height: Pixels,
    cx: &App,
) -> Div {
    let ratio = item.width.max(1) as f32 / item.height.max(1) as f32;
    let tile = div()
        .w((height * ratio).min(width))
        .h(height)
        .flex_shrink_0()
        .rounded(design::CONTROL_RADIUS)
        .overflow_hidden();
    let tile = if let Some(image) = thumbnail {
        tile.child(design::clipboard_thumbnail(image))
    } else {
        tile.flex()
            .items_center()
            .justify_center()
            .bg(cx.theme().muted)
            .child(
                design::sized_icon(kit_icon(IconName::Image), design::HEADER_ICON_SIZE)
                    .text_color(cx.theme().muted_foreground),
            )
    };
    div().flex().child(tile)
}

/// The top edges include a final sentinel for the total scroll height.
/// A single index drives mounting, keyboard navigation and preview anchors.
#[derive(Default)]
pub(super) struct RowLayout {
    edges: Vec<Pixels>,
    text: HashMap<i64, preview::TextPreview>,
    font: SharedString,
    metrics: Option<preview::Metrics>,
    reveal: Option<usize>,
    restore: Option<(usize, Pixels)>,
    ordinal_capacity: usize,
    time: preview::TimeColumn,
}

impl RowLayout {
    pub(super) fn invalidate(&mut self) {
        self.metrics = None;
        self.time = Default::default();
        self.text.clear();
        self.reindex();
    }

    // Same search and revision. Keep the measured excerpts for retained IDs.
    pub(super) fn reindex(&mut self) {
        self.edges.clear();
        self.reveal = None;
        self.restore = None;
    }

    fn index_at(&self, y: Pixels) -> usize {
        self.edges
            .partition_point(|edge| *edge <= y)
            .saturating_sub(1)
    }

    pub(super) fn bounds(&self, index: usize) -> Option<(Pixels, Pixels)> {
        Some((*self.edges.get(index)?, *self.edges.get(index + 1)?))
    }

    pub(super) fn photo_height(&self, item: &Item) -> Pixels {
        self.metrics.map_or(px(0.), |m| m.photo(item).size.height)
    }

    pub(super) fn anchor(&self, scroll: &ScrollHandle) -> (usize, Pixels) {
        let top = (-scroll.offset().y).max(px(0.));
        let index = self.index_at(top).min(self.edges.len().saturating_sub(2));
        (
            index,
            top - self.edges.get(index).copied().unwrap_or_default(),
        )
    }

    pub(super) fn restore(&mut self, index: usize, delta: Pixels) {
        self.restore = Some((index, delta));
    }

    pub(super) fn reveal(&mut self, index: usize) {
        self.reveal = Some(index);
    }

    pub(super) fn in_view(&self, index: usize, scroll: &ScrollHandle) -> bool {
        let Some((start, end)) = self.bounds(index) else {
            return false;
        };
        let y = start + scroll.offset().y;
        let viewport = scroll.bounds().size.height;
        viewport > px(0.) && y >= -px(1.) && y + (end - start).min(viewport) <= viewport + px(1.)
    }

    fn visible(
        &mut self,
        rows: &[Item],
        query: &crate::data::Terms,
        metrics: preview::Metrics,
        scroll: &ScrollHandle,
        window: &mut Window,
        cx: &mut App,
    ) -> std::ops::Range<usize> {
        let viewport = window.viewport_size().height;
        let count = rows.len();
        let mut top = -scroll.offset().y;
        let font = &cx.theme().font_family;
        if self.metrics != Some(metrics) || self.edges.len() != count + 1 || &self.font != font {
            // Preserve the top record and its fractional scroll position when
            // a resize or DPI change affects the photos above the viewport.
            let (at, delta) = self.anchor(scroll);
            let fraction = self.bounds(at).map(|(a, b)| delta / (b - a));
            let mut cached =
                if self.metrics.is_some_and(|m| m.same_text(metrics)) && &self.font == font {
                    std::mem::take(&mut self.text)
                } else {
                    self.text.clear();
                    HashMap::new()
                };
            self.font = font.clone();
            self.metrics = Some(metrics);
            self.edges.clear();
            let mut y = px(0.);
            self.edges.push(y);
            for item in rows {
                let text = (item.kind != Kind::Image).then(|| {
                    cached.remove(&item.id).unwrap_or_else(|| {
                        preview::TextPreview::new(item, query, metrics, window, cx)
                    })
                });
                let height = metrics.height(item, text.as_ref(), window);
                if let Some(text) = text {
                    self.text.insert(item.id, text);
                }
                // Keep the spacers and the individually snapped mounted rows
                // on the same device-pixel grid, including at fractional DPI.
                y = window.pixel_snap(y + height);
                self.edges.push(y);
            }
            if let Some(fraction) = fraction
                && let Some((a, b)) = self.bounds(at)
            {
                top = a + (b - a) * fraction;
            }
        }
        if let Some((i, offset)) = self.restore.take()
            && let Some((a, b)) = self.bounds(i)
        {
            top = a + offset.min(b - a);
        }
        let height = scroll.bounds().size.height;
        if height > px(0.)
            && let Some(i) = self.reveal.take()
            && let Some((start, end)) = self.bounds(i)
        {
            if start < top || end - start > height {
                top = start;
            } else if end > top + height {
                top = end - height;
            }
        }
        top = top.clamp(px(0.), (self.edges[count] - height).max(px(0.)));
        if top != -scroll.offset().y {
            scroll.set_offset(point(px(0.), -top));
        }
        let first = self.index_at(top - viewport);
        let last = self
            .edges
            .partition_point(|edge| *edge < top + viewport * 2.);
        first.min(count)..last.min(count)
    }
}

impl HistoryWindow {
    // The tracked bounds include the scrollbar. Only the rows to its left
    // participate in previews, including while wheel input defers hover events.
    pub(super) fn pointer_in_rows(&self, window: &Window, cx: &App) -> bool {
        let viewport = self.scroll.read(cx).bounds();
        let pointer = window.mouse_position();
        window.is_window_hovered()
            && viewport.contains(&pointer)
            && pointer.x < viewport.right() - window.pixel_snap(design::SCROLL_GUTTER.pixels())
    }

    pub(super) fn display_rows(&self) -> &[Item] {
        self.list.previous().map_or(&self.rows, |last| &last.rows)
    }

    pub(super) fn row_list(
        &mut self,
        window: &mut Window,
        hidden_marks: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        // Keep the widest result set seen in this window. Marks outside the
        // current filter also consume ordinals, even when their rows are hidden.
        let previous = self.list.previous();
        let rows = previous.map_or(&self.rows, |last| &last.rows);
        let paged =
            self.paging.newer || self.paging.older || rows.len() > crate::data::search::PAGE;
        let mut capacity = (rows.len() + hidden_marks).max(self.marks.len());
        if paged {
            // A third page must not widen the ordinal gutter while scrolling.
            capacity = capacity.max(paging::INITIAL_CAPACITY);
        }
        self.layout.ordinal_capacity = self.layout.ordinal_capacity.max(capacity);
        let tools = if self.multi {
            window.pixel_snap(design::order_badge_width(
                self.layout.ordinal_capacity,
                self.text_scale,
            )) + window.pixel_snap(design::GROUP_GAP.pixels())
        } else {
            px(0.)
        };
        let time = self
            .layout
            .time
            .width(rows, paged, self.text_scale, window, cx);
        let metrics = preview::Metrics::new(window, self.text_scale, tools, time, cx);
        let query = previous.map_or(&self.paging.terms, |last| &last.terms);
        let scroll = self.scroll.read(cx).clone();
        let range = self
            .layout
            .visible(rows, query, metrics, &scroll, window, cx);
        if previous.is_none()
            && self.paging.revision.is_some()
            && !matches!(self.list, ListRead::Disconnected)
            && let ids = self.thumbnails.visible(&self.rows[range.clone()])
            && !ids.is_empty()
        {
            let seq = self.thumbnail_seq;
            let valid = self.valid.clone();
            self.send(|execution| UiAction::Thumbnails {
                valid,
                execution,
                seq,
                ids,
            });
        }
        self.upgrade_visible(range.clone(), metrics, window, cx);
        self.refresh_hover(window, cx);
        self.fetch_near(&range);
        let query = self
            .list
            .previous()
            .map_or(&self.paging.terms, |last| &last.terms);
        let before = self.layout.edges[range.start];
        let after = self.layout.edges[self.display_rows().len()] - self.layout.edges[range.end];
        // Wheel gestures can defer hover events, and Escape clears the
        // preview request. Draw separators from the actual pointer position.
        let pointer = window.mouse_position();
        let viewport = scroll.bounds();
        let under_pointer = self
            .pointer_in_rows(window, cx)
            .then(|| {
                let origin = viewport.top() + window.pixel_snap(scroll.offset().y);
                self.layout.index_at(pointer.y - origin)
            })
            .and_then(|index| self.display_rows().get(index))
            .map(|row| row.id);
        let mut hovered = None;
        let viewport = div()
            .id("clipboard-rows")
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .child(div().h(before).flex_shrink_0())
            .children(range.map(|i| {
                let (row, omitted) = self.history_row(i, query, metrics, under_pointer, cx);
                if omitted && self.hover.pointed == Some(self.display_rows()[i].id) {
                    hovered = Some(i);
                }
                row
            }))
            .child(div().h(after).flex_shrink_0());
        self.sync_hover(hovered, window, cx);
        ScrollContainer::tracked_vertical("clipboard-list", &self.scroll, viewport, cx)
            .with_subtle_scrollbar()
    }

    fn history_row(
        &self,
        index: usize,
        query: &crate::data::Terms,
        metrics: preview::Metrics,
        under_pointer: Option<i64>,
        cx: &mut Context<Self>,
    ) -> (Stateful<Div>, bool) {
        let rows = self.display_rows();
        let item = &rows[index];
        let id = item.id;
        let previous = self.list.previous();
        let selected = previous.map_or(self.selected, |last| last.selected);
        let current = selected == Some(id);
        let seq = self.seq;
        let revision = self.paging.revision.unwrap_or_default();
        let ordinal = self.marks.iter().position(|m| m.0 == id).map(|i| i + 1);
        let mut name = preview::accessible_name(item, query);
        if self.multi {
            if current {
                name.push_str("，当前记录");
            }
            if let Some(n) = ordinal {
                name.push_str(&format!("，第 {n} 个勾选"));
            }
        }
        let height = self.layout.edges[index + 1] - self.layout.edges[index];
        let showing = !current && self.hover.showing(id);
        let mut content = design::inline_row()
            .w_full()
            .h(height)
            .gap(design::GROUP_GAP)
            .pl(design::CARD_PADDING)
            .overflow_hidden()
            .when(showing, |row| {
                row.rounded(design::PANEL_RADIUS)
                    .bg(design::RowColors::new(cx).hover)
            });
        // Images cannot be marked. Their mirrored time gutter already
        // reserves the empty space at the left of the multi-select column.
        if self.multi && item.kind != Kind::Image {
            content = content.child(design::order_badge(
                ordinal,
                self.layout.ordinal_capacity,
                true,
                self.text_scale,
                cx,
            ));
        }
        let disabled = self.busy || previous.is_some();
        let emphasized = |id: i64| {
            selected == Some(id)
                || self.hover.showing(id)
                || (!disabled && !self.hover.protecting() && under_pointer == Some(id))
                || (self.multi && self.marks.iter().any(|m| m.0 == id))
        };
        let (body, needs_preview) = preview::content(
            item,
            self.layout.text.get(&id),
            self.thumbnails
                .sharp
                .image(id)
                .or_else(|| self.thumbnails.image(id)),
            metrics,
            height,
            preview::timestamp(item, metrics, current, emphasized(id), cx),
            cx,
        );
        content = content.child(div().flex_1().min_w_0().child(body));
        let row = design::list_row(format!("clip-{id}"), current, disabled, cx)
            .compact_panel_record()
            .role(Role::ListItem)
            .accessibility_label(name)
            .aria_position_in_set(index + 1)
            .aria_size_of_set(rows.len())
            .aria_selected(if self.multi {
                ordinal.is_some()
            } else {
                current
            })
            .child(design::panel_face(
                content,
                disabled || current || showing || self.hover.protecting(),
            ));
        let row = if disabled {
            row
        } else {
            row.on_click(cx.listener(move |v, e: &ClickEvent, w, cx| {
                if v.busy || seq != v.seq || v.rows.get(index).is_none_or(|r| r.id != id) {
                    return;
                }
                v.hover.cancel(cx);
                v.paging.movement = None;
                v.selected = Some(id);
                if v.multi || e.modifiers().control {
                    v.toggle_mark(id);
                    v.query.read(cx).focus_handle(cx).focus(w, cx);
                } else {
                    v.use_items_at(false, false, w, revision);
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |v, _, w, cx| {
                    if v.busy || seq != v.seq || v.rows.get(index).is_none_or(|r| r.id != id) {
                        return;
                    }
                    v.hover.cancel(cx);
                    v.paging.movement = None;
                    v.selected = Some(id);
                    v.details(w, cx);
                    cx.notify();
                }),
            )
        };
        // Draw a shared edge once, outside the row's flow and hit testing.
        // Hide both edges of any emphasized row, including the source of
        // a preview while the pointer travels across the gap.
        let divider = rows
            .get(index + 1)
            .is_some_and(|next| !emphasized(id) && !emphasized(next.id));
        let frame = div()
            .relative()
            .id(("history-item", id as usize))
            .w_full()
            .flex_shrink_0()
            .h(height)
            .child(row)
            .when(divider, |frame| {
                frame.child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left(design::CARD_PADDING)
                        .right_0()
                        .child(design::panel_divider(cx)),
                )
            });
        if disabled {
            return (frame, false);
        }
        let frame = frame.on_hover(cx.listener(move |v, inside: &bool, _, cx| {
            if *inside {
                v.hover.pointed = Some(id);
            } else if v.hover.pointed == Some(id) {
                v.hover.pointed = None;
                v.leave_row(cx);
            }
            cx.notify();
        }));
        (frame, needs_preview)
    }
}
