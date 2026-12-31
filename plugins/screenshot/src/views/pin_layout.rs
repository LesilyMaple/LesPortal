//! Keep the capture result in its original coordinate space. Only the
//! displayed content moves; the one-pixel frame is outside these bounds.
use crate::{
    geometry::{Area, Pt},
    live, native,
};

pub(super) fn work_areas() -> Vec<Area> {
    let mut areas: Vec<_> = native::monitors()
        .into_iter()
        .map(live::work_area)
        .filter(|r| r.w > 2 && r.h > 2)
        .collect();
    areas.sort_by_key(|r| (r.x, r.y, r.w, r.h));
    areas.dedup();
    areas
}

pub(super) fn scaled(base: Area, origin: (f64, f64), zoom: f64) -> Area {
    let length = |n| (f64::from(n) * zoom).round_ties_even().max(1.) as i32;
    Area::new(
        origin.0.round_ties_even() as i32,
        origin.1.round_ties_even() as i32,
        length(base.w),
        length(base.h),
    )
}

fn inside(mut image: Area, work: Area) -> Area {
    image.x = image
        .x
        .clamp(work.x + 1, (work.right() - image.w - 1).max(work.x + 1));
    image.y = image
        .y
        .clamp(work.y + 1, (work.bottom() - image.h - 1).max(work.y + 1));
    image
}

pub(super) enum Start {
    Original,
    Long { preview: Option<Area> },
}

impl Start {
    pub(super) fn place(self, base: Area, work_areas: &[Area]) -> Result<(Area, f64), String> {
        let Self::Long { preview } = self else {
            return Ok((reachable(base, work_areas), 1.));
        };
        let anchor = Pt::new(base.x, base.y);
        let point = preview.map_or(anchor, |r| Pt::new(r.x + r.w / 2, r.y + r.h / 2));
        let (monitor, _) = native::monitor_at(point).ok_or("无法确定长图钉图的显示器")?;
        let work = live::work_area(monitor);
        let width = work.w - 2;
        let height = (f64::from(work.h) * 0.8).floor() as i32 - 2;
        if width < 1 || height < 1 {
            return Err("长图钉图可用区域过小".into());
        }
        let zoom = (f64::from(width) / f64::from(base.w))
            .min(f64::from(height) / f64::from(base.h))
            .min(1.);
        let origin = match preview {
            Some(r) if !monitor.has(anchor) => (r.x, r.y),
            _ => (base.x, base.y),
        };
        let image = scaled(base, (f64::from(origin.0), f64::from(origin.1)), zoom);
        Ok((inside(image, work), zoom))
    }
}

// Allow deliberate partial placement and cross-screen pins. At rest keep
// a 32-pixel grip (the entire content for thumbnails) on one actual work
// area, never on the bounding box spanning the gaps between monitors.
pub(super) fn reachable(image: Area, areas: &[Area]) -> Area {
    let mut nearest = None;
    let mut visible_pixels = 0_i64;
    for &work in areas {
        let grip_x = image.w.min(32).min(work.w);
        let grip_y = image.h.min(32).min(work.h);
        let x = image
            .x
            .clamp(work.x + grip_x - image.w, work.right() - grip_x);
        let y = image
            .y
            .clamp(work.y + grip_y - image.h, work.bottom() - grip_y);
        if (x, y) == (image.x, image.y) {
            return image;
        }
        if let Some(part) = work.intersect(image) {
            visible_pixels += i64::from(part.w) * i64::from(part.h);
        }
        let distance = u64::from(x.abs_diff(image.x)) + u64::from(y.abs_diff(image.y));
        if nearest.is_none_or(|(d, _, _)| distance < d) {
            nearest = Some((distance, work, Area { x, y, ..image }));
        }
    }
    match nearest {
        // A small pin can be fully visible across a seam between two screens.
        _ if visible_pixels == i64::from(image.w) * i64::from(image.h) => image,
        Some((_, _, clipped)) if visible_pixels != 0 => clipped,
        Some((_, work, _)) => inside(image, work),
        None => image,
    }
}
