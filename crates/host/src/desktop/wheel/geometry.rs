//! The adapter supplies physical screen coordinates and the work area of the press monitor.
use std::f64::consts::{FRAC_PI_4, FRAC_PI_8, SQRT_2, TAU};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Point(pub i32, pub i32);

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Hover {
    pub slot: Option<u8>,
    pub progress: u8,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Geometry {
    pub center: Point,
    pub radius: i32,
    pub dpi: u32,
    pub relocated: bool,
}

impl Geometry {
    pub(super) const DEFAULT_RADIUS_DIP: i32 = 200;

    pub fn place(start: Point, work: [i32; 4], dpi: u32) -> Option<Self> {
        let [left, top, right, bottom] = work;
        // Even a cardinal outward drag needs reachable pixels beyond the drawn circle.
        let extension = dip(16, dpi);
        let radius = dip(Self::DEFAULT_RADIUS_DIP, dpi)
            .min(right.checked_sub(left)?.checked_sub(1)? / 2 - extension)
            .min(bottom.checked_sub(top)?.checked_sub(1)? / 2 - extension);
        if radius < dip(48, dpi) {
            return None;
        }
        let reach = radius + extension;
        // rcWork excludes its right and bottom coordinates. Move only the axes
        // that need room for the visible circle and the outward drag.
        let center = Point(
            start.0.clamp(left + reach, right - 1 - reach),
            start.1.clamp(top + reach, bottom - 1 - reach),
        );
        Some(Self {
            center,
            radius,
            dpi,
            relocated: center != start,
        })
    }

    pub fn middle(&self) -> i32 {
        // LesTool's reference disk puts the two boundaries at 18 and 86 out of 150.
        self.fraction_of_radius(18, 150)
    }
    pub fn inner(&self) -> i32 {
        self.fraction_of_radius(86, 150)
    }

    fn fraction_of_radius(&self, part: i32, whole: i32) -> i32 {
        (self.radius * part + whole / 2) / whole
    }

    // Scale a nominal dimension to the drawn disk, including when the work area shrinks it.
    pub(super) fn scaled_dip(&self, dip: i32) -> i32 {
        self.fraction_of_radius(dip, Self::DEFAULT_RADIUS_DIP)
    }

    // The inner wedge widens rapidly towards its rim. Place its artwork at
    // the area centroid of the 45° annular sector, keeping hit radii unchanged.
    fn inner_label_radius(&self) -> f64 {
        let a = f64::from(self.middle());
        let b = f64::from(self.inner());
        let mean_radius = (2. / 3.) * (a * a + a * b + b * b) / (a + b);
        mean_radius * FRAC_PI_8.sin() / FRAC_PI_8
    }

    /// Artwork only. Extension actions preview at the center while the pointer is outside.
    pub(super) fn label_offset(&self, slot: u8) -> Point {
        let radial = match slot / 8 {
            0 => self.inner_label_radius(),
            1 => f64::from((self.inner() + self.radius) / 2),
            _ => return Point(0, 0),
        };
        let angle = f64::from(slot % 8) * FRAC_PI_4;
        Point(
            (radial * angle.sin()).round() as i32,
            -(radial * angle.cos()).round() as i32,
        )
    }

    /// Clockwise from twelve o'clock; both hit testing and painting use these angles/radii.
    pub fn hit(&self, at: Point) -> Option<u8> {
        self.hit_with_progress(at).slot
    }

    pub(super) fn hit_with_progress(&self, at: Point) -> Hover {
        let x = f64::from(at.0) - f64::from(self.center.0);
        let y = f64::from(at.1) - f64::from(self.center.1);
        let r = x.hypot(y);
        let middle = f64::from(self.middle());
        let inner = f64::from(self.inner());
        // Allow one diagonal pixel step at each edge so both endpoints are
        // reachable even when no pointer coordinate falls exactly on the rim.
        let progress = |start: f64, end: f64| {
            let t = (r - start - SQRT_2) / (end - start - 2. * SQRT_2).max(1.);
            (t.clamp(0., 1.) * f64::from(u8::MAX)).round() as u8
        };
        let (base, progress) = if r <= middle {
            return Hover::default();
        } else if r <= inner {
            (0, progress(middle, inner))
        } else if r <= f64::from(self.radius) {
            (8, progress(inner, f64::from(self.radius)))
        } else {
            (16, 0)
        };
        let dir = ((x.atan2(-y) + FRAC_PI_4 / 2.).rem_euclid(TAU) / FRAC_PI_4).floor();
        Hover {
            slot: Some(base + dir as u8 % 8),
            progress,
        }
    }
}

pub(super) fn dip(value: i32, dpi: u32) -> i32 {
    ((i64::from(value) * i64::from(dpi) + 48) / 96).max(1) as i32
}

#[derive(Default, PartialEq, Eq, Debug)]
pub(super) enum Phase {
    #[default]
    Idle,
    Pending,
    Opening,
    Switching,
    Visible {
        since: u32,
        motion_needed: bool,
    },
    Cancelled,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Release {
    Pass,
    Click,
    Cancel,
    Slot(u8),
}

#[derive(Clone, Copy)]
pub(super) enum CancelKey {
    Left,
    Escape,
}
#[derive(Default)]
pub(super) struct CancelInput {
    left: bool,
    escape: bool,
}
impl CancelInput {
    /// Suppress the matching up even if the right trigger was released first.
    pub fn route(&mut self, phase: Option<&mut Phase>, key: CancelKey, down: bool) -> (bool, bool) {
        let drain = match key {
            CancelKey::Left => &mut self.left,
            CancelKey::Escape => &mut self.escape,
        };
        if !down {
            return (std::mem::take(drain), false);
        }
        if *drain {
            return (true, false);
        }
        if let Some(p) = phase
            && *p != Phase::Idle
        {
            let hide = *p != Phase::Cancelled;
            *p = Phase::Cancelled;
            *drain = true;
            return (true, hide);
        }
        (false, false)
    }
}

pub(super) fn scroll_source(
    delta: &mut i32,
    movement: i32,
    center: bool,
    local: bool,
    available: [bool; 2],
) -> bool {
    if !center {
        return local;
    }
    *delta += movement;
    let steps = *delta / 120;
    *delta %= 120;
    if steps != 0
        && available[usize::from(!local)]
        && (!available[usize::from(local)] || steps % 2 != 0)
    {
        !local
    } else {
        local
    }
}

impl Phase {
    pub fn motion(&mut self, at: Point, start: Point, threshold: Point) -> bool {
        if *self == Self::Pending
            && (at.0.abs_diff(start.0) > threshold.0 as u32
                || at.1.abs_diff(start.1) > threshold.1 as u32)
        {
            *self = Self::Opening;
            return true;
        }
        false
    }
    pub fn shown(&mut self, time: u32, relocated: bool) {
        if matches!(self, Self::Opening | Self::Switching) {
            *self = Self::Visible {
                since: time,
                motion_needed: relocated,
            };
        }
    }
    pub fn post_move(&mut self, time: u32, at: Point, center: Point) {
        if let Self::Visible {
            since,
            motion_needed,
        } = self
            && after(time, *since)
            && at != center
        {
            *motion_needed = false;
        }
    }
    pub fn release(&mut self, time: u32, at: Point, geometry: Geometry) -> Release {
        match std::mem::take(self) {
            Self::Idle => Release::Pass,
            Self::Pending => Release::Click,
            Self::Visible {
                since,
                motion_needed: false,
            } if after(time, since) => geometry.hit(at).map_or(Release::Cancel, Release::Slot),
            _ => Release::Cancel,
        }
    }
}

// Low-level hook timestamps and GetTickCount use the same wrapping millisecond clock.
pub(super) fn after(time: u32, marker: u32) -> bool {
    (time.wrapping_sub(marker) as i32) > 0
}

#[cfg(test)]
mod m4_tests {
    use super::*;
    #[test]
    fn odd_work_area_preserves_a_radius_that_fits_exactly() {
        for (width, radius) in [(433, 200), (381, 174), (129, 48)] {
            let reach = radius + 16;
            let work = [-width, 0, 0, width];
            let g = Geometry::place(Point(-1, 0), work, 96).unwrap();
            assert_eq!(g.radius, radius);
            assert_eq!(g.center, Point(-width + reach, reach));
            assert_eq!(g.hit(Point(-1, reach)), Some(18));
        }
        assert!(Geometry::place(Point(0, 0), [0, 0, 128, 129], 96).is_none());
    }
    #[test]
    fn all_slots_and_monitor_geometry() {
        // Hard-coded physical bounds also check the DIP conversion and the last
        // reachable pixel on the right and bottom of each monitor's work area.
        for (work, dpi, radii, min, max) in [
            (
                [0, 0, 1920, 1040],
                96,
                (24, 115, 200),
                Point(216, 216),
                Point(1703, 823),
            ),
            (
                [0, 0, 1920, 1040],
                120,
                (30, 143, 250),
                Point(270, 270),
                Point(1649, 769),
            ),
            (
                [-2560, -360, 0, 1040],
                144,
                (36, 172, 300),
                Point(-2236, -36),
                Point(-325, 715),
            ),
        ] {
            let [left, top, right, bottom] = work;
            let axes = |lo, hi, first, last| {
                let interior = lo + (hi - lo) / 3;
                [
                    (first, lo),
                    (lo - 1, lo),
                    (lo, lo),
                    (interior, interior),
                    (hi, hi),
                    (hi + 1, hi),
                    (last, hi),
                ]
            };
            let mut placements = 0;
            for (x, expected_x) in axes(min.0, max.0, left, right - 1) {
                for (y, expected_y) in axes(min.1, max.1, top, bottom - 1) {
                    let start = Point(x, y);
                    let expected = Point(expected_x, expected_y);
                    let g = Geometry::place(start, work, dpi).unwrap();
                    assert_eq!(g.center, expected, "start={start:?}");
                    assert_eq!(g.relocated, expected != start);
                    assert_eq!((g.middle(), g.inner(), g.radius), radii);
                    assert_eq!(g.hit(g.center), None);
                    if g.relocated {
                        let mut phase = Phase::Opening;
                        phase.shown(30, g.relocated);
                        phase.post_move(31, g.center, g.center);
                        assert_eq!(phase.release(32, start, g), Release::Cancel);
                    }
                    for slot in 0..24u8 {
                        let angle = f64::from(slot % 8) * FRAC_PI_4;
                        let r = f64::from(match slot / 8 {
                            0 => (g.middle() + g.inner()) / 2,
                            1 => (g.inner() + g.radius) / 2,
                            _ => g.radius + dip(16, dpi),
                        });
                        let at = Point(
                            expected_x + (r * angle.sin()).round() as i32,
                            expected_y - (r * angle.cos()).round() as i32,
                        );
                        assert!((left..right).contains(&at.0) && (top..bottom).contains(&at.1));
                        assert_eq!(g.hit(at), Some(slot));
                    }
                    placements += 1;
                }
            }
            println!(
                "work={work:?} dpi={dpi} nearest_center_bounds={min:?}..={max:?} physical_radii={radii:?} placements={placements} slots_each=24"
            );
        }
    }
    #[test]
    fn threshold_visibility_release_and_cancel_counts() {
        let g = Geometry::place(Point(800, 500), [0, 0, 1920, 1040], 144).unwrap();
        let at = Point(800, 500 - g.inner() + 1);
        let threshold = Point(dip(5, 144), dip(5, 144));
        let mut p = Phase::Pending;
        assert!(!p.motion(Point(808, 500), g.center, threshold));
        assert_eq!(p.release(10, Point(808, 500), g), Release::Click);
        p = Phase::Pending;
        assert!(p.motion(Point(809, 500), g.center, threshold));
        assert_eq!(p.release(20, at, g), Release::Cancel);
        for (key, point) in [("center", g.center), ("esc", at), ("left", at)] {
            p = Phase::Opening;
            p.shown(20, false);
            let mut input = CancelInput::default();
            let cancel = match key {
                "esc" => Some(CancelKey::Escape),
                "left" => Some(CancelKey::Left),
                _ => None,
            };
            if let Some(k) = cancel {
                assert_eq!(input.route(Some(&mut p), k, true), (true, true));
            }
            let before = 2;
            let after_count =
                before + usize::from(matches!(p.release(21, point, g), Release::Slot(_)));
            assert_eq!(before, after_count);
            assert_eq!(p.release(22, point, g), Release::Pass);
            if let Some(k) = cancel {
                assert_eq!(input.route(None, k, false), (true, false));
                assert_eq!(input.route(None, k, false), (false, false));
            }
            println!("cancel={key} before={before} after={after_count} submit_count=0");
        }
        p = Phase::Opening;
        p.shown(25, true);
        p.post_move(26, g.center, g.center);
        assert_eq!(p.release(27, at, g), Release::Cancel);
        p = Phase::Opening;
        p.shown(30, false);
        assert_eq!(p.release(29, at, g), Release::Cancel);
        p = Phase::Opening;
        p.shown(30, false);
        assert_eq!(p.release(31, at, g), Release::Slot(0));
        assert_eq!(p.release(32, at, g), Release::Pass);
        println!(
            "threshold_dip=5 dpi=144 threshold_px=8 at_limit=replay above_limit=open early_release=0 double_release=1 relocation_without_motion=0"
        );
    }
    #[test]
    fn batched_center_scroll_skips_an_empty_starting_source() {
        // The application may explicitly clear every inherited global binding.
        for movement in [-240, 240] {
            for (available, expected) in [([true, false], false), ([true, true], true)] {
                let mut delta = 0;
                let step = movement / 2;
                let first = scroll_source(&mut delta, step, true, true, available);
                let second = scroll_source(&mut delta, step, true, first, available);
                assert_eq!(second, expected);
                assert_eq!(
                    scroll_source(&mut delta, movement, true, true, available),
                    second
                );
            }
        }
    }
    #[test]
    fn center_scroll_skips_empty_sources_and_ignores_sector() {
        let mut delta = 0;
        assert!(scroll_source(&mut delta, 120, false, true, [true, true]));
        assert!(scroll_source(&mut delta, 120, true, true, [false, true]));
        assert!(scroll_source(&mut delta, 60, true, true, [true, true]));
        assert!(!scroll_source(&mut delta, 60, true, true, [true, true]));
        assert!(scroll_source(&mut delta, -120, true, false, [true, true]));
        assert!(!scroll_source(&mut delta, -120, true, false, [true, false]));
        let geometry = Geometry::place(Point(800, 500), [0, 0, 1920, 1080], 96).unwrap();
        let top = Point(800, 500 - geometry.inner());
        let mut switching = Phase::Switching;
        assert_eq!(switching.release(42, top, geometry), Release::Cancel);
        switching = Phase::Switching;
        switching.shown(49, false);
        assert_eq!(switching.release(48, top, geometry), Release::Cancel);
        switching = Phase::Switching;
        switching.shown(49, false);
        assert_eq!(switching.release(50, top, geometry), Release::Slot(0));
        println!(
            "sector=unchanged empty_source=skipped center_partial_delta=60+60 global/app=both_directions"
        );
    }
}
