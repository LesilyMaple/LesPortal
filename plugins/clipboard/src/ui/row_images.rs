//! Upgrade only photos intersecting the list viewport. Keep the inexpensive
//! stored thumbnails for overscan, fast scrolling and large source images.
use super::*;
use std::{collections::VecDeque, time::Duration};

#[derive(Clone, Copy, PartialEq)]
struct Request {
    id: i64,
    width: u32,
    height: u32,
}

impl Request {
    fn pixels(self) -> u32 {
        self.width * self.height
    }

    fn covers(self, other: Self) -> bool {
        self.id == other.id && self.width >= other.width && self.height >= other.height
    }
}

struct Pending {
    target: Request,
    _token: Arc<()>,
    _delay: Task<()>,
}

#[derive(Default)]
pub(super) struct RowImages {
    cache: VecDeque<(Request, Option<Arc<Image>>)>,
    pending: Option<Pending>,
    seq: u64,
}

impl RowImages {
    // A pixel budget accommodates many shallow banners or several large
    // screenshots. Negative entries prevent repeated reads for rejected images.
    const BUDGET: u32 = 4 * 1024 * 1024;
    const LIMIT: usize = 48;

    pub(super) fn cancel(&mut self) {
        self.pending = None;
    }

    fn remove(&mut self, index: usize, cx: &mut App) {
        if let Some((_, Some(image))) = self.cache.remove(index) {
            ImageSource::Image(image).remove_asset(cx);
        }
    }

    pub(super) fn clear(&mut self, cx: &mut App) {
        self.cancel();
        while !self.cache.is_empty() {
            self.remove(0, cx);
        }
    }

    pub(super) fn image(&self, id: i64) -> Option<Arc<Image>> {
        self.cache.iter().find(|(r, _)| r.id == id)?.1.clone()
    }

    pub(super) fn receive(&mut self, seq: u64, id: i64, result: Option<Arc<Image>>, cx: &mut App) {
        if self.seq != seq || !self.pending.as_ref().is_some_and(|p| p.target.id == id) {
            return;
        }
        let Some(job) = self.pending.take() else {
            return;
        };
        if let Some(i) = self.cache.iter().position(|(r, _)| r.id == id) {
            self.remove(i, cx);
        }
        self.cache.push_back((job.target, result));
        let mut pixels: u32 = self
            .cache
            .iter()
            .filter(|(_, image)| image.is_some())
            .map(|(r, _)| r.pixels())
            .sum();
        while self.cache.len() > Self::LIMIT || pixels > Self::BUDGET {
            if let Some((r, Some(_))) = self.cache.front() {
                pixels -= r.pixels();
            }
            self.remove(0, cx);
        }
    }
}

impl HistoryWindow {
    pub(super) fn upgrade_visible(
        &mut self,
        range: std::ops::Range<usize>,
        metrics: preview::Metrics,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let thumbs = &mut self.thumbnails;
        if self.closing
            || self.busy
            || self.handoff.is_some()
            || self.list.previous().is_some()
            || self.paging.revision.is_none()
            || matches!(self.list, ListRead::Disconnected)
            || (!thumbs.pending.is_empty() && self.thumbnail_error.is_none())
            || !window.is_window_active()
        {
            thumbs.sharp.cancel();
            return;
        }
        let scroll = self.scroll.read(cx);
        let top = -scroll.offset().y;
        let bottom = top + scroll.bounds().size.height;
        let dpi = window.scale_factor();
        let targets = range
            .filter_map(|index| {
                let item = self.rows.get(index)?;
                let (a, b) = self.layout.bounds(index)?;
                if item.kind != Kind::Image || a >= bottom || b <= top {
                    return None;
                }
                let size = metrics.photo(item).size;
                let width = (size.width.as_f32() * dpi).ceil() as u32;
                let height = (size.height.as_f32() * dpi).ceil() as u32;
                if width <= 160 && height <= 128 && thumbs.image(item.id).is_some() {
                    return None;
                }
                let (width, height) = crate::data::images::row_image_size(
                    width.min(item.width),
                    height.min(item.height),
                );
                Some(Request {
                    id: item.id,
                    width,
                    height,
                })
            })
            .take(RowImages::LIMIT)
            .collect::<Vec<_>>();
        let images = &mut thumbs.sharp;
        let mut missing = None;
        let mut remaining = RowImages::BUDGET;
        for target in targets {
            if let Some(i) = images.cache.iter().position(|(r, _)| r.covers(target)) {
                if images.cache[i].1.is_some() {
                    let Some(rest) = remaining.checked_sub(images.cache[i].0.pixels()) else {
                        break;
                    };
                    remaining = rest;
                }
                let hit = images.cache.remove(i).unwrap();
                images.cache.push_back(hit);
            } else if missing.is_none() {
                let Some(rest) = remaining.checked_sub(target.pixels()) else {
                    break;
                };
                remaining = rest;
                missing = Some(target);
            }
        }
        let Some(target) = missing else {
            images.cancel();
            return;
        };
        if images.pending.as_ref().is_some_and(|p| p.target == target) {
            return;
        }
        images.seq = images.seq.wrapping_add(1);
        let seq = images.seq;
        let token = Arc::new(());
        let request = Arc::downgrade(&token);
        let delay = cx.spawn(async move |owner, cx| {
            // Skip records that scroll past without ever settling.
            cx.background_executor()
                .timer(Duration::from_millis(55))
                .await;
            let _ = owner.update(cx, |view, _| {
                if request.strong_count() == 0 || view.closing || view.handoff.is_some() {
                    return;
                }
                view.send(|execution| UiAction::RowImage {
                    execution,
                    seq,
                    id: target.id,
                    request,
                    width: target.width,
                    height: target.height,
                });
            });
        });
        images.pending = Some(Pending {
            target,
            _token: token,
            _delay: delay,
        });
    }
}
