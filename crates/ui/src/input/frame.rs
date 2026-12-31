use crate::design;
use gpui_kit::{Bounds, Hsla, Pixels, Rgba, Window, fill, point, px};
use std::ops::Range;

pub(super) fn paint(
    bounds: Bounds<Pixels>,
    radius: design::RadiusToken,
    background: Hsla,
    stroke: Hsla,
    focused: bool,
    window: &mut Window,
) {
    let scale = window.scale_factor();
    // Match Window::paint_quad's nearest-pixel rule, including half-pixel ties.
    let snap = |value: Pixels| {
        let device = value.as_f32() * scale;
        ((device.abs() - 0.5).ceil().copysign(device)) as i32
    };
    let left = snap(bounds.left());
    let top = snap(bounds.top());
    let width = snap(bounds.right()) - left;
    let height = snap(bounds.bottom()) - top;
    if width <= 0 || height <= 0 || bounds.intersect(&window.content_mask().bounds).is_empty() {
        return;
    }
    let limit = width.min(height) as f32 * 0.5;
    let radius = (radius.pixels().as_f32() * scale).clamp(0.0, limit);
    let stroke_width = if focused {
        design::FOCUS_WIDTH
    } else {
        design::HAIRLINE
    };
    let inset = (stroke_width.pixels().as_f32() * scale).min(limit);
    let cap = radius.max(inset).ceil() as i32;
    window.paint_layer(bounds, |window| {
        let mut frame = Frame {
            left,
            top,
            width,
            height,
            scale,
            radius,
            inset,
            background: background.into(),
            stroke: stroke.into(),
            window,
        };
        // Mirror the corner rows. The middle of even a very tall editor is one band.
        let top_rows = cap.min(height / 2);
        for y in 0..top_rows {
            frame.row(y..y + 1, cap);
        }
        if height > 2 * top_rows {
            frame.row(top_rows..height - top_rows, cap);
        }
    });
}

struct Frame<'a> {
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    scale: f32,
    radius: f32,
    inset: f32,
    background: Rgba,
    stroke: Rgba,
    window: &'a mut Window,
}

impl Frame<'_> {
    fn row(&mut self, y: Range<i32>, cap: i32) {
        let outer = Scanline::new(self.width, self.height, y.start, self.radius, 0.0);
        let inner = Scanline::new(self.width, self.height, y.start, self.radius, self.inset);
        let background = self.background;
        let stroke = self.stroke;
        let color = |x| blend_coverage(background, stroke, outer.coverage(x), inner.coverage(x));

        // Only the corner caps need sampling. Merge equal colours into straight spans.
        let mut start = 0;
        let mut current = color(0);
        for x in 1..=cap.min(self.width / 2) {
            let next = color(x);
            if current != next {
                self.span(start..x, &y, current);
                start = x;
                current = next;
            }
        }
        self.span(start..self.width - start, &y, current);
    }

    fn span(&mut self, x: Range<i32>, y: &Range<i32>, color: Rgba) {
        if color.a == 0.0 || x.is_empty() {
            return;
        }
        let color = Hsla::from(color);
        let logical = |value: i32| px(value as f32 / self.scale);
        for (i, left) in [x.start, self.width - x.end].into_iter().enumerate() {
            if i == 1 && left == x.start {
                break;
            }
            for (j, top) in [y.start, self.height - y.end].into_iter().enumerate() {
                if j == 1 && top == y.start {
                    break;
                }
                // Convert absolute endpoints, rather than accumulating fractional DIP widths.
                let x0 = self.left + left;
                let y0 = self.top + top;
                let bounds = Bounds::from_corners(
                    point(logical(x0), logical(y0)),
                    point(logical(x0 + x.end - x.start), logical(y0 + y.end - y.start)),
                );
                self.window.paint_quad(fill(bounds, color));
            }
        }
    }
}

/// Horizontal extents at subpixel heights within one physical pixel row.
/// Straight portions retain the exact fractional stroke width at any DPI.
const SLICES: usize = 16;

pub(crate) struct Scanline {
    width: f32,
    height: f32,
    left: [f32; SLICES],
    max_left: f32,
    min_left: f32,
}

impl Scanline {
    pub(crate) fn new(width: i32, height: i32, row: i32, radius: f32, inset: f32) -> Self {
        let height = height as f32;
        let top = (row as f32).max(inset);
        let bottom = ((row + 1) as f32).min(height - inset);
        let covered = (bottom - top).max(0.0);
        let r = (radius - inset).max(0.0);
        let left: [f32; SLICES] = std::array::from_fn(|i| {
            let y = top + (i as f32 + 0.5) * covered / SLICES as f32;
            let dy = (r + inset - y.min(height - y)).clamp(0.0, r);
            inset + r - ((r - dy) * (r + dy)).sqrt()
        });
        Self {
            width: width as f32,
            height: covered,
            max_left: left.iter().copied().fold(0.0, f32::max),
            min_left: left.iter().copied().fold(f32::INFINITY, f32::min),
            left,
        }
    }

    pub(crate) fn coverage(&self, x: i32) -> f32 {
        let x = x as f32;
        let end = x + 1.0;
        if self.height == 0.0 || end <= self.min_left {
            return 0.0;
        }
        if x >= self.max_left && end <= self.width - self.max_left {
            return self.height;
        }
        let sum: f32 = self
            .left
            .iter()
            .map(|&l| (end.min(self.width - l) - x.max(l)).max(0.0))
            .sum();
        self.height * sum / SLICES as f32
    }
}

fn blend_coverage(bg: Rgba, stroke: Rgba, outer: f32, inner: f32) -> Rgba {
    // The stroke lies over the fill. Integrate the disjoint stroke and interior
    // areas in premultiplied colour, then submit one straight-alpha colour to GPUI.
    let ink = (outer - inner).max(0.0) * stroke.a;
    let base = (outer - ink) * bg.a;
    let a = base + ink;
    if a == 0.0 {
        return crate::design::TRANSPARENT.into();
    }
    Rgba {
        r: (bg.r * base + stroke.r * ink) / a,
        g: (bg.g * base + stroke.g * ink) / a,
        b: (bg.b * base + stroke.b * ink) / a,
        a,
    }
}
