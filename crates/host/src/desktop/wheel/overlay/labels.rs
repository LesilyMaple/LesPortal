use super::{Frame, raster::stroke_width};
use lesportal_ui::LayeredBitmap;
use windows_sys::{
    Win32::{Foundation::RECT, Graphics::Gdi::*},
    w,
};

pub(super) fn paint(pixels: &mut [u32], mask: &mut LayeredBitmap, frame: &Frame) -> bool {
    let radius = frame.geometry.radius;
    let sector_height = frame.geometry.scaled_dip(14).max(8);
    let center_height = frame.geometry.scaled_dip(11).max(1);
    paint_captions(
        pixels,
        mask,
        radius,
        sector_height,
        &mut sector_captions(frame, sector_height),
    ) && paint_captions(
        pixels,
        mask,
        radius,
        center_height,
        &mut center_captions(frame, center_height),
    )
}

fn paint_captions(
    pixels: &mut [u32],
    mask: &mut LayeredBitmap,
    radius: i32,
    height: i32,
    captions: &mut [Caption],
) -> bool {
    let dc = mask.dc();
    unsafe {
        let font = CreateFontW(
            -height,
            0,
            0,
            0,
            FW_MEDIUM as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET.into(),
            0,
            0,
            ANTIALIASED_QUALITY.into(),
            0,
            w!("Microsoft YaHei UI"),
        );
        if font.is_null() {
            return false;
        }
        let previous = SelectObject(dc, font);
        if previous.is_null() || previous as isize == -1 {
            DeleteObject(font);
            return false;
        }
        let ok = SetBkMode(dc, TRANSPARENT as i32) != 0
            && SetBkColor(dc, 0) != CLR_INVALID
            && SetTextColor(dc, 0x00ff_ffff) != CLR_INVALID
            && draw_batches(pixels, mask, radius, captions);
        SelectObject(dc, previous);
        DeleteObject(font);
        ok
    }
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

fn sector_captions(frame: &Frame, height: i32) -> Vec<Caption> {
    const ARROWS: [&str; 8] = ["↑", "↗", "→", "↘", "↓", "↙", "←", "↖"];
    let g = frame.geometry;
    let r = g.radius;
    let c = frame.colors;
    let mut captions = Vec::with_capacity(32);
    // Adjacent diagonal labels sit this far to either side of the vertical slots.
    let inner_half = (r * 14 / 100).min(g.slot_offset(1, 0).0 / 2);
    for index in 0..16u8 {
        let outside = index >= 8;
        let offset = g.slot_offset(index, 0);
        let x = r + offset.0;
        let y = r + offset.1;
        let ext = outside && frame.selected == Some(index + 8);
        let slot = if ext { index + 8 } else { index };
        let active = frame.selected == Some(slot);
        let half = if outside { r * 21 / 100 } else { inner_half };
        let arrow = if ext { ARROWS[(slot % 8) as usize] } else { "" };
        captions.push(Caption::new(
            &format!("{arrow}{}", slot % 8 + 1),
            x,
            y - height / 2,
            half,
            height,
            if active { c.active_fg } else { c.muted },
        ));
        let name = &frame.labels[usize::from(slot)];
        captions.push(Caption::new(
            if name.is_empty() {
                lesportal_ui::zh!("wheel.empty")
            } else {
                name
            },
            x,
            y + height / 2,
            half,
            height,
            if active { c.active_fg } else { c.fg },
        ));
    }
    captions
}

fn center_captions(frame: &Frame, height: i32) -> [Caption; 2] {
    let g = frame.geometry;
    let r = g.radius;
    // Bound both lines by the chord at the far edge of the glyphs.
    let offset = (height + 1) / 2;
    let inside = (g.middle() as f32 - stroke_width(r)).max(1.);
    let edge = (2 * offset) as f32;
    let half = (inside * inside - edge * edge).max(1.).sqrt() as i32;
    let detail = match frame.selected {
        Some(slot) if slot >= 16 => {
            format!(lesportal_ui::zh!("wheel.runtime.extension"), slot % 8 + 1)
        }
        Some(slot) => format!(
            "{} {}",
            if slot < 8 {
                lesportal_ui::zh!("wheel.inner")
            } else {
                lesportal_ui::zh!("wheel.outer")
            },
            slot % 8 + 1
        ),
        None => lesportal_ui::zh!("wheel.runtime.releaseCancel").into(),
    };
    [
        Caption::new(&frame.source, r, r - offset, half, height, frame.colors.fg),
        Caption::new(&detail, r, r + offset, half, height, frame.colors.muted),
    ]
}

// Give each caption its own rectangle on the black mask. Neighboring labels
// can overlap at their destinations, but must keep their own color and coverage.
fn draw_batches(
    pixels: &mut [u32],
    mask: &mut LayeredBitmap,
    radius: i32,
    mut remaining: &mut [Caption],
) -> bool {
    let side = radius * 2 + 1;
    let dc = mask.dc();
    while !remaining.is_empty() {
        if unsafe { PatBlt(dc, 0, 0, side, side, BLACKNESS) } == 0 {
            return false;
        }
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
            let mut rect = label.tile;
            if !label.text.is_empty()
                && unsafe {
                    DrawTextW(
                        dc,
                        label.text.as_ptr(),
                        label.text.len() as i32,
                        &mut rect,
                        DT_CENTER | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX | DT_SINGLELINE,
                    )
                } == 0
            {
                return false;
            }
            x += width;
            count += 1;
        }
        // Finish all GDI writes before borrowing the DIB's pixel memory.
        if count == 0 || unsafe { GdiFlush() } == 0 {
            return false;
        }
        let (batch, rest) = remaining.split_at_mut(count);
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
