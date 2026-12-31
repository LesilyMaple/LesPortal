use super::{
    Frame,
    raster::{marker_clearance, stroke_width},
};
use crate::wheel_icons::{NativeIcon, SLOT_ICON_DIP};
use lesportal_ui::design;
use lesportal_ui::{IconSurface, LayeredBitmap};
use windows_sys::Win32::Foundation::RECT;

pub(super) fn paint(pixels: &mut [u32], mask: &mut LayeredBitmap, frame: &Frame) -> bool {
    let height = frame
        .geometry
        .scaled_dip(design::media::WHEEL_CAPTION_DIP)
        .max(design::media::WHEEL_CAPTION_MIN);
    let mut captions = paint_sectors(pixels, frame, height);
    if captions.is_empty() {
        return true;
    }
    draw_batches(pixels, mask, frame.geometry.radius, height, &mut captions)
}

struct Caption {
    text: Vec<u16>,
    dest: RECT,
    tile: RECT,
    color: u32,
}

impl Caption {
    fn new(text: &str, x: i32, y: i32, half_width: i32, height: i32, color: u32) -> Self {
        let half_height = (height + 4) / 2;
        Self {
            text: text.encode_utf16().collect(),
            dest: RECT {
                left: x - half_width,
                top: y - half_height,
                right: x + half_width,
                bottom: y + half_height + 1,
            },
            tile: RECT::default(),
            color,
        }
    }
}

fn paint_sectors(pixels: &mut [u32], frame: &Frame, height: i32) -> Vec<Caption> {
    let g = frame.geometry;
    let r = g.radius;
    let color = frame.colors.fg;
    let mut captions = Vec::new();
    // Adjacent diagonal labels sit this far to either side of the vertical slots.
    let inner_half = (r * 14 / 100).min(g.label_offset(1).0 / 2);
    // Keep both visible rings fixed. Only the current extension has a preview.
    let preview = frame.hover.slot.filter(|&slot| slot >= 16);
    for slot in (0..16u8).chain(preview) {
        let Some(face) = &frame.faces[usize::from(slot)] else {
            continue;
        };
        let offset = g.label_offset(slot);
        let x = r + offset.0;
        let y = r + offset.1;
        if let Some(icon) = &face.icon {
            let colors = icon
                .appearance
                .colors(frame.colors.dark, frame.colors.bg & 0xffffff);
            if let Some(background) = colors.background {
                let diameter = g.scaled_dip(SLOT_ICON_DIP).max(1);
                paint_disc(pixels, 2 * r + 1, x, y, diameter, background);
            }
            let glyph = IconSurface::Wheel.glyph_size(&icon.appearance, &colors);
            let icon_side = g.scaled_dip(glyph as i32).max(1);
            paint_icon(
                pixels,
                2 * r + 1,
                &icon.image,
                x - icon_side / 2,
                y - icon_side / 2,
                icon_side,
                0xff00_0000 | colors.foreground,
            );
        } else {
            // Reserve the same room at rest so a long title won't move on hover.
            let half = match slot / 8 {
                0 => inner_half,
                1 => (r * 21 / 100)
                    .min(r - offset.0.abs() - marker_clearance(r))
                    .max(1),
                _ => g.scaled_dip(SLOT_ICON_DIP / 2).max(1),
            };
            captions.push(Caption::new(&face.title, x, y, half, height, color));
        }
    }
    captions
}

/// Composite the circle over the sector, including its hover tint. Keep this
/// with the glyph in the board cache rather than in the shared sector patches.
fn paint_disc(pixels: &mut [u32], stride: i32, x: i32, y: i32, diameter: i32, rgb: u32) {
    let radius = diameter as f32 * 0.5;
    let left = x - diameter / 2;
    let top = y - diameter / 2;
    let color = 0xff00_0000 | rgb;
    let inside = (radius - 0.5).powi(2);
    let outside = (radius + 0.5).powi(2);
    for row in 0..diameter {
        let dy = row as f32 + 0.5 - radius;
        for column in 0..diameter {
            let dx = column as f32 + 0.5 - radius;
            let d2 = dx * dx + dy * dy;
            let dest = &mut pixels[((top + row) * stride + left + column) as usize];
            if d2 <= inside {
                *dest = color;
            } else if d2 < outside {
                let coverage = (radius + 0.5 - d2.sqrt()) * 255.;
                *dest = text_over(*dest, color, coverage.round() as u32);
            }
        }
    }
}

fn paint_icon(
    pixels: &mut [u32],
    stride: i32,
    icon: &NativeIcon,
    left: i32,
    top: i32,
    side: i32,
    tint: u32,
) {
    for y in 0..side {
        for x in 0..side {
            let u = (x as f32 + 0.5) / side as f32;
            let v = (y as f32 + 0.5) / side as f32;
            let Some(image::Rgba([r, g, b, alpha])) =
                image::imageops::sample_bilinear(&icon.pixels, u, v)
            else {
                continue;
            };
            if alpha == 0 {
                continue;
            }
            let color = if icon.template {
                tint
            } else {
                u32::from_be_bytes([255, r, g, b])
            };
            let dest = &mut pixels[((top + y) * stride + left + x) as usize];
            *dest = text_over(*dest, color, alpha.into());
        }
    }
}

// Give each caption its own rectangle on the black mask. Neighboring labels
// can overlap at their destinations, but must keep their own color and coverage.
fn draw_batches(
    pixels: &mut [u32],
    mask: &mut LayeredBitmap,
    radius: i32,
    font_height: i32,
    mut remaining: &mut [Caption],
) -> bool {
    let side = radius * 2 + 1;
    while !remaining.is_empty() {
        let mut x = 0;
        let mut y = 0;
        let mut count = 0;
        for label in remaining.iter_mut() {
            let width = label.dest.right - label.dest.left;
            let height = label.dest.bottom - label.dest.top;
            if x + width > side {
                x = 0;
                y += height;
            }
            if y + height > side {
                break;
            }
            label.tile = RECT {
                left: x,
                top: y,
                right: x + width,
                bottom: y + height,
            };
            x += width;
            count += 1;
        }
        if count == 0 {
            return false;
        }
        let (batch, rest) = remaining.split_at_mut(count);
        if !design::wheel_caption_mask(
            mask,
            font_height,
            batch.iter().map(|l| (l.text.as_slice(), l.tile)),
        ) {
            return false;
        }
        let coverage = mask.pixels_mut();
        let inside = radius as f32 - stroke_width(radius) - std::f32::consts::FRAC_1_SQRT_2;
        for label in batch {
            composite(pixels, coverage, label, radius, inside);
        }
        remaining = rest;
    }
    true
}

fn composite(pixels: &mut [u32], mask: &[u32], label: &Caption, radius: i32, inside: f32) {
    let side = radius * 2 + 1;
    let bounds = label.dest;
    for y in bounds.top.max(0)..bounds.bottom.min(side) {
        // Clip long outer labels inside the rim, including its antialiased fringe.
        let dy = (y - radius) as f32;
        let span_squared = inside * inside - dy * dy;
        if span_squared < 0.0 {
            continue;
        }
        let span = span_squared.sqrt() as i32;
        let left = bounds.left.max(radius - span);
        let right = bounds.right.min(radius + span + 1);
        if left >= right {
            continue;
        }
        let dest = (y * side + left) as usize;
        let src = ((label.tile.top + y - bounds.top) * side + label.tile.left + left - bounds.left)
            as usize;
        for offset in 0..(right - left) as usize {
            let coverage = mask[src + offset] & 255;
            if coverage != 0 {
                let pixel = &mut pixels[dest + offset];
                *pixel = text_over(*pixel, label.color, coverage);
            }
        }
    }
}

// GDI's grayscale mask supplies coverage only. Keep the destination in
// premultiplied BGRA, including when the theme text or background has alpha.
fn text_over(dest: u32, color: u32, coverage: u32) -> u32 {
    let alpha = ((color >> 24) * coverage + 127) / 255;
    let inverse = 255 - alpha;
    let channel = |shift: u32| {
        let source = (color >> shift) & 255;
        let target = (dest >> shift) & 255;
        (source * alpha + target * inverse + 127) / 255
    };
    let final_alpha = alpha + ((dest >> 24) * inverse + 127) / 255;
    final_alpha << 24 | channel(16) << 16 | channel(8) << 8 | channel(0)
}
