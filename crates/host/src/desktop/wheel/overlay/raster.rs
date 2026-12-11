//! Coverage of the wheel in physical pixels, with premultiplied alpha for the layered window.
use super::{Background, Frame, Geometry};
use lesportal_ui::wheel_backdrop_inset;
use std::f32::consts::{FRAC_1_SQRT_2, FRAC_PI_8};

pub(super) fn stroke_width(radius: i32) -> f32 {
    (radius as f32 / Geometry::DEFAULT_RADIUS_DIP as f32).max(1.)
}

pub(super) fn paint(pixels: &mut [u32], frame: &Frame, background: Background) {
    let geometry = frame.geometry;
    let radius = geometry.radius;
    let side = (2 * radius + 1) as usize;
    let interior = Fills::new(frame, background.interior);
    let fringe = Fills::new(frame, background.fringe);
    let (sin, cos) = FRAC_PI_8.sin_cos();
    let wheel = Wheel {
        middle: geometry.middle() as f32,
        inner: geometry.inner() as f32,
        outer: radius as f32,
        half_width: stroke_width(radius) * 0.5,
        sin,
        cos,
        selected: frame.selected,
    };
    for (y, row) in pixels.chunks_exact_mut(side).enumerate() {
        // The native backdrop covers only complete pixels. Paint the missing
        // Gaussian tint into the partial pixels with the same arc coverage as the rim.
        let inset = if background.interior == background.fringe {
            0
        } else {
            wheel_backdrop_inset(radius, y as i32) as usize
        };
        let inside = inset..side - inset;
        for (x, pixel) in row.iter_mut().enumerate() {
            // Pixel (radius, radius) is centered on the physical pointer coordinate.
            let fills = if inside.contains(&x) {
                &interior
            } else {
                &fringe
            };
            *pixel = wheel.pixel(
                (x as i32 - radius) as f32,
                (y as i32 - radius) as f32,
                fills,
            );
        }
    }
}

struct Fills {
    normal: Fill,
    active: Fill,
}

impl Fills {
    fn new(frame: &Frame, background: u32) -> Self {
        let base = source_over(background, 0);
        let active = source_over(frame.colors.active, base);
        Self {
            normal: Fill::new(base, frame.colors.border),
            active: Fill::new(active, frame.colors.border),
        }
    }
}

struct Fill {
    base: u32,
    outlined: u32,
}

impl Fill {
    fn new(base: u32, border: u32) -> Self {
        Self {
            base,
            outlined: source_over(border, base),
        }
    }
}

/// Straight ARGB source over a premultiplied ARGB destination.
fn source_over(source: u32, destination: u32) -> u32 {
    let mut source = source.to_be_bytes();
    let alpha = u32::from(source[0]);
    source[0] = 255;
    let destination = destination.to_be_bytes();
    u32::from_be_bytes(std::array::from_fn(|i| {
        let sum = u32::from(source[i]) * alpha + u32::from(destination[i]) * (255 - alpha);
        ((sum + 127) / 255) as u8
    }))
}

struct Wheel {
    middle: f32,
    inner: f32,
    outer: f32,
    half_width: f32,
    sin: f32,
    cos: f32,
    selected: Option<u8>,
}

impl Wheel {
    fn pixel(&self, x: f32, y: f32, fills: &Fills) -> u32 {
        let (color, near_stroke) = self.sample(x, y, fills);
        if !near_stroke {
            return color;
        }
        // Only pixels touched by an edge need subpixel samples. Average the
        // final premultiplied colors so intersecting strokes are applied once.
        const GRID: u16 = 8;
        let mut sum = [0u16; 4];
        for row in 0..GRID {
            let sy = y + (f32::from(row) + 0.5) / f32::from(GRID) - 0.5;
            for col in 0..GRID {
                let sx = x + (f32::from(col) + 0.5) / f32::from(GRID) - 0.5;
                let (color, _) = self.sample(sx, sy, fills);
                for (sum, channel) in sum.iter_mut().zip(color.to_be_bytes()) {
                    *sum += u16::from(channel);
                }
            }
        }
        let count = GRID * GRID;
        u32::from_be_bytes(sum.map(|c| ((c + count / 2) / count) as u8))
    }

    fn sample(&self, x: f32, y: f32, fills: &Fills) -> (u32, bool) {
        let radius = (x * x + y * y).sqrt();
        if radius > self.outer + FRAC_1_SQRT_2 {
            return (0, false);
        }
        // Fold all eight directions onto 0..45 degrees. The signed perpendicular
        // distance to its 22.5-degree divider also distinguishes cardinal slots.
        let ax = x.abs();
        let ay = y.abs();
        let divider = ax.max(ay) * self.sin - ax.min(ay) * self.cos;
        // Center the two interior rings on their hit thresholds. Keep the full
        // width of the outside ring inside the disk, including at cardinal points.
        let mut distance = (radius - self.middle)
            .abs()
            .min((radius - self.inner).abs())
            .min((radius - (self.outer - self.half_width)).abs());
        if radius > self.middle {
            distance = distance.min(divider.abs());
        }
        // Half a pixel diagonal reaches every sample, including the square's corners.
        let near_stroke = distance <= self.half_width + FRAC_1_SQRT_2;
        if radius > self.outer {
            return (0, near_stroke);
        }
        let active = self.selected.is_some_and(|slot| {
            radius > self.middle
                && (radius <= self.inner) == (slot < 8)
                && direction(x, y, divider >= 0.) == slot % 8
        });
        let fill = if active { &fills.active } else { &fills.normal };
        let color = if distance <= self.half_width {
            fill.outlined
        } else {
            fill.base
        };
        (color, near_stroke)
    }
}

/// Clockwise from twelve o'clock, matching Geometry::hit.
fn direction(x: f32, y: f32, cardinal: bool) -> u8 {
    if cardinal {
        if x.abs() > y.abs() {
            if x > 0. { 2 } else { 6 }
        } else if y < 0. {
            0
        } else {
            4
        }
    } else {
        match (x > 0., y < 0.) {
            (true, true) => 1,
            (true, false) => 3,
            (false, false) => 5,
            (false, true) => 7,
        }
    }
}
