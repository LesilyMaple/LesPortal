//! Keep a single popup and crossfade its two independently clipped contents.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct WorkArea {
    estimated: Bounds<Pixels>,
    actual: Bounds<Pixels>,
}

/// Resting size in DIP. Size against both axes before applying the entrance
/// animation, so a few pixels of zoom cannot toggle the scroll policy.
#[derive(Clone, Copy)]
pub(super) struct Photo {
    size: Size<Pixels>,
    scroll: bool,
}

impl Photo {
    fn padding(window: &Window) -> Pixels {
        (window.pixel_snap(design::LIST_INSET.pixels())
            + window.pixel_snap(design::HAIRLINE.pixels()))
            * 2.
    }

    fn horizontal_padding(window: &Window, scroll: bool) -> Pixels {
        let right = if scroll {
            design::SCROLL_GUTTER
        } else {
            design::LIST_INSET
        };
        window.pixel_snap(design::LIST_INSET.pixels())
            + window.pixel_snap(right.pixels())
            + window.pixel_snap(design::HAIRLINE.pixels()) * 2.
    }

    fn fit(
        item: &Item,
        available: Size<Pixels>,
        thumbnail: Pixels,
        scale: f32,
        window: &Window,
    ) -> Self {
        let dpi = window.scale_factor();
        let w = px(item.width.max(1) as f32 / dpi);
        let h = px(item.height.max(1) as f32 / dpi);
        let padding = Self::padding(window);
        // Reserve the gap, timestamp and its bottom inset. Keep one device
        // pixel free for rounding the text line at fractional text scales.
        let footer = window.pixel_snap(design::LIST_INSET.pixels())
            + window.pixel_snap(design::CAPTION_LINE_HEIGHT * scale)
            + window.pixel_snap(design::COMPACT_INSET.pixels())
            + px(1. / dpi);
        let width = (available.width - padding).max(px(1.));
        let height = (available.height - padding - footer).max(px(1.));
        let whole = (width / w).min(1.).min(height / h);
        let scroll_width = (available.width - Self::horizontal_padding(window, true)).max(px(1.));
        let by_width = (scroll_width / w).min(1.);
        // A long capture only needs scrolling if fitting its entire length
        // would sacrifice more than a quarter of its readable width.
        // In a short space above or below a record, do not reduce the
        // preview below the thumbnail if scrolling can still enlarge it.
        let scroll = (h >= w * 2.5 && whole < by_width * 0.75)
            || (height <= thumbnail && h * by_width > thumbnail);
        let fit = if scroll { by_width } else { whole };
        Self {
            size: size(w * fit, h * fit),
            scroll,
        }
    }
}

#[derive(Clone, Copy)]
struct Layout {
    width: Pixels,
    height: Pixels,
    zoom: design::DialogZoom,
    current: i64,
}

impl Layout {
    fn layer(
        &self,
        item: &Item,
        entry: &Entry,
        query: &Terms,
        scale: f32,
        window: &Window,
        cx: &App,
    ) -> Div {
        let preview = &entry.preview;
        let photo = entry.photo.is_some();
        let inset = if photo {
            design::LIST_INSET
        } else {
            design::CARD_PADDING
        };
        let padding = if photo {
            Photo::padding(window)
        } else {
            inset * 2. + design::HAIRLINE * 2.
        };
        let limit = (self.height - padding).max(if photo { px(1.) } else { px(64.) });
        let zoom = self.zoom;
        let width = self.width;
        let body = match preview {
            Preview::Loading(_) => unreachable!("loading is never promoted"),
            Preview::Failed(message) => {
                design::field().child(design::error(message.clone(), scale, cx))
            }
            Preview::Text(text) => design::field().child(preview::detail_label(
                text,
                query,
                item.kind == Kind::Text,
                scale,
                zoom,
            )),
            Preview::Files(paths) => {
                design::field()
                    .gap_0()
                    .children(paths.iter().enumerate().map(|(n, path)| {
                        preview::detail_label(path, query, false, scale, zoom)
                            .id(("preview-path", n))
                    }))
            }
            Preview::Image(image) => {
                let photo = entry.photo.expect("image geometry is set before rendering");
                let room = width - Photo::horizontal_padding(window, photo.scroll);
                let fit = (room.max(px(1.)) / photo.size.width).min(zoom.factor());
                div()
                    .flex()
                    .w_full()
                    .justify_center()
                    .child(history_row::preview_slot(
                        item,
                        Some(image.clone()),
                        photo.size.width * fit,
                        photo.size.height * fit,
                        cx,
                    ))
            }
        };
        let time = zoom
            .text(
                Label::new(placement::relative_time(item.copied_ms)),
                design::TYPE_CAPTION,
                scale,
            )
            .text_color(cx.theme().muted_foreground)
            .when(photo, |t| {
                t.px(design::LIST_INSET)
                    .pb(design::COMPACT_INSET)
                    .truncate()
            });
        let content = design::field()
            .w_full()
            .flex_shrink_0()
            .gap(if photo {
                design::LIST_INSET
            } else {
                design::GROUP_GAP
            })
            .child(body.flex_shrink_0())
            .child(time);
        let border = if photo {
            window.pixel_snap(design::HAIRLINE.pixels())
        } else {
            design::HAIRLINE.pixels()
        };
        let layer = div()
            .w(width - border * 2.)
            .flex_shrink_0()
            .py(inset)
            .pl(inset);
        if entry.photo.is_some_and(|photo| !photo.scroll) {
            // A fitted photo includes its timestamp. Avoid even a one-pixel
            // overflow scrollbar and let the card take its natural height.
            return layer.pr(inset).child(content);
        }
        let viewport = div().w_full().max_h(limit);
        if item.id != self.current {
            // One paint-only copy follows the old scroll offset. It cannot
            // intercept a wheel event or block the popup frame's hover hitbox.
            // Match the live viewport's gutter so the text keeps its wrapping.
            let offset = entry.scroll.read(cx).offset().y;
            return layer.child(
                viewport
                    .pr(design::SCROLL_GUTTER)
                    .overflow_hidden()
                    .child(content.relative().top(offset)),
            );
        }
        let scroll = ScrollContainer::tracked_vertical(
            ("hover-body", item.id as usize),
            &entry.scroll,
            viewport.id("preview-scroll").child(content),
            cx,
        )
        .with_subtle_scrollbar();
        layer.child(scroll)
    }
}

impl HistoryWindow {
    pub(in crate::ui) fn hover_popup(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let target = self.hover.shown.as_ref()?.target;
        let id = target.id;
        let swap = self
            .hover
            .previous
            .as_ref()
            .map(|_| ("preview-swap", id as usize).into());
        let Some(motion) = design::PreviewMotion::sample(
            "clipboard-preview-shell".into(),
            swap,
            !self.hover.exiting,
            window,
            cx,
        ) else {
            self.hover.hide(cx);
            // The source row was already painted with its hover fill.
            cx.notify();
            return None;
        };
        let follow = motion.follow();
        if follow >= 1. {
            self.hover.drop_previous(cx);
        }

        let estimated = placement::preview_area(window, cx);
        let measured_area = self
            .hover
            .work_area
            .get()
            .filter(|a| a.estimated == estimated);
        let work = measured_area.map_or(estimated, |a| a.actual);
        let space = placement::PreviewSpace::new(work, window.viewport_size().width);
        let right = space.right;
        let left = space.left;
        let gap = design::PREVIEW_GAP.pixels();
        let margin = design::CARD_PADDING.pixels();
        let mut anchor = target.bounds;
        let above = target.bounds.top() - work.top();
        let below = work.bottom() - target.bounds.bottom();
        let stacked = !right && !left;
        let room = if stacked {
            above.max(below) - design::COMPACT_INSET.pixels() - margin
        } else {
            work.size.height - margin * 2.
        }
        .max(px(1.));
        let entry = self.hover.shown.as_mut()?;
        let photo = matches!(entry.preview, Preview::Image(_));
        let mut width = space.base;
        let height = if photo {
            let item = self.rows.get(target.index)?;
            let image = Photo::fit(
                item,
                size(space.max_width, room),
                self.layout.photo_height(item),
                self.text_scale,
                window,
            );
            width = width
                .max(image.size.width + Photo::horizontal_padding(window, image.scroll))
                .min(space.max_width);
            entry.photo = Some(image);
            room
        } else if stacked {
            px(380.).min(above.max(below) - margin)
        } else {
            px(420.).min(work.size.height - gap * 2.)
        };
        let (side, edge, corner, frame) = if right {
            (
                Side::Right,
                Anchor::LeftCenter,
                Anchor::RightCenter,
                div().w(width + gap).pl(design::PREVIEW_GAP),
            )
        } else if left {
            (
                Side::Left,
                Anchor::RightCenter,
                Anchor::LeftCenter,
                div()
                    .w(width + gap)
                    .pr(design::PREVIEW_GAP)
                    .flex()
                    .justify_end(),
            )
        } else {
            // Keep the short vertical bridge inside the popup hit area too.
            anchor.size.width -= design::LIST_INSET.pixels();
            let frame = div().w(width).flex().justify_center();
            if above > below {
                (
                    Side::Above,
                    Anchor::BottomRight,
                    Anchor::TopRight,
                    frame.pb(design::COMPACT_INSET),
                )
            } else {
                (
                    Side::Below,
                    Anchor::TopRight,
                    Anchor::BottomRight,
                    frame.pt(design::COMPACT_INSET),
                )
            }
        };
        // Crossing to the opposite side invalidates the starting geometry
        // for the entire swap, even after the first frame has changed side.
        if self.hover.aim.side != side {
            self.hover.from_size = None;
        }
        if let Some(Entry { target: old, .. }) = &self.hover.previous
            && self.hover.from_size.is_some()
        {
            anchor.origin.y = old.bounds.top() + (target.bounds.top() - old.bounds.top()) * follow;
            anchor.size.height = old.bounds.size.height
                + (target.bounds.size.height - old.bounds.size.height) * follow;
        }
        self.hover.aim.side = side;
        let mut position = anchored().anchor(edge).attach(anchor, corner);
        if photo && !stacked {
            position = position.snap_to_window_with_margin(Edges {
                top: margin,
                bottom: margin,
                ..Default::default()
            });
        }
        let frame = if let Some(from) = self.hover.from_size {
            let bridge = if right || left { gap } else { px(0.) };
            frame.w(from.width + (width - from.width) * follow + bridge)
        } else {
            frame
        };
        // Returning during a fade-out must not shrink an already open card.
        let zoom = if self.hover.entered {
            design::DialogZoom::FULL
        } else {
            motion.zoom()
        };
        self.hover.entered = zoom.factor() >= 1.;
        let layout = Layout {
            width: width * zoom.factor(),
            height: height * zoom.factor(),
            zoom,
            current: id,
        };
        let content = |entry: &Entry, window: &Window, cx: &App| {
            let at = entry.target;
            let item = self.rows.get(at.index).filter(|r| r.id == at.id)?;
            let mut layer = layout;
            if at.id != id
                && let Some(from) = self.hover.from_size
            {
                layer.width = from.width;
                layer.height = from.height;
            }
            Some(layer.layer(item, entry, &self.paging.terms, self.text_scale, window, cx))
        };
        let new = content(self.hover.shown.as_ref()?, window, cx)?;
        let old = self
            .hover
            .previous
            .as_ref()
            .and_then(|p| content(p, window, cx))
            .map(|layer| {
                motion
                    .outgoing()
                    .reveal(layer.absolute().top_0().left_0(), window, cx)
            });
        // Measure the unconstrained incoming layer. Animate the shell's clipping
        // height, not either text layout. The old layer never sizes the card.
        let natural = self.hover.natural_height.clone();
        let mut card = design::card(
            design::ColorToken::popup(cx),
            design::ColorToken::outline(cx),
        )
        .relative()
        .overflow_hidden()
        .flex_shrink_0()
        .p_0()
        .gap_0()
        .w(layout.width);
        if let Some(from) = self.hover.from_size {
            let to = natural.get().unwrap_or(from.height);
            card = card
                .w(from.width + (layout.width - from.width) * follow)
                .h(from.height + (to - from.height) * follow);
        }
        let card = card
            .children(old)
            .child(motion.incoming().reveal(new, window, cx))
            .on_children_prepainted(move |layers, _, _| {
                if let Some(layer) = layers.last() {
                    natural.set(Some(layer.size.height + design::HAIRLINE * 2.));
                }
            });
        let card = motion.shell().reveal(card, window, cx);
        let measured = self.hover.aim.card.clone();
        let area = self.hover.work_area.clone();
        let popup = frame
            .flex_shrink_0()
            .on_children_prepainted(move |items, window, _| {
                measured.set(items.first().copied());
                // GPUI selects the monitor at the attachment point. A panel
                // straddling two monitors may report a different work area.
                if photo && measured_area.is_none() {
                    let actual = window
                        .beyond_window_area()
                        .unwrap_or_else(|| Bounds::new(Point::default(), window.viewport_size()));
                    area.set(Some(WorkArea { estimated, actual }));
                    if actual != work {
                        window.request_animation_frame();
                    }
                }
            })
            .id("clipboard-preview")
            .occlude()
            .on_hover(cx.listener(move |v, inside: &bool, _, cx| {
                if !v.hover.showing(id) {
                    return;
                }
                v.hover.in_popup = *inside;
                v.hover.aim.reset(None);
                if *inside {
                    v.hover.exiting = false;
                    v.hover.closing = None;
                    v.hover.stop_read(cx);
                    cx.notify();
                } else {
                    v.leave_row(cx);
                }
            }))
            .child(card);
        Some(
            deferred(position.child(popup))
                .with_priority(gpui_kit::base::POPUP_PRIORITY)
                .beyond_window()
                .into_any_element(),
        )
    }
}
