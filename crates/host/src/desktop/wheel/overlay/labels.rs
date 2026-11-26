use super::{Frame, raster::stroke_width};
use lesportal_ui::LayeredBitmap;
use windows_sys::{
    Win32::{Foundation::RECT, Graphics::Gdi::*},
    w,
};

pub(super) fn paint(pixels: &mut [u32], mask: &mut LayeredBitmap, frame: &Frame) -> bool {
    let radius = frame.geometry.radius;
    let height = (radius * 14 / 174).max(8);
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
            && draw_batches(pixels, mask, radius, &mut captions(frame, height));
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

fn captions(frame: &Frame, height: i32) -> Vec<Caption> {
    let g = frame.geometry;
    let r = g.radius;
    let c = frame.colors;
    let mut captions = Vec::with_capacity(34);
    let mut add = |text: &str, x, y, half_width, color| {
        let half_height = (height + 4) / 2;
        captions.push(Caption {
            text: text.encode_utf16().collect(),
            dest: RECT {
                left: x - half_width,
                top: y - half_height,
                right: x + half_width,
                bottom: y + half_height + 1,
            },
            tile: RECT::default(),
            color,
        });
    };
    const ARROWS: [&str; 8] = ["↑", "↗", "→", "↘", "↓", "↙", "←", "↖"];
    for index in 0..16u8 {
        let outside = index >= 8;
        let offset = g.slot_offset(index, 0);
        let x = r + offset.0;
        let y = r + offset.1;
        let ext = outside && frame.selected == Some(index + 8);
        let slot = if ext { index + 8 } else { index };
        let active = frame.selected == Some(slot);
        let half = if outside { r * 21 / 100 } else { r * 14 / 100 };
        let arrow = if ext { ARROWS[(slot % 8) as usize] } else { "" };
        add(
            &format!("{arrow}{}", slot % 8 + 1),
            x,
            y - height / 2,
            half,
            if active { c.active_fg } else { c.muted },
        );
        let name = &frame.labels[usize::from(slot)];
        add(
            if name.is_empty() {
                lesportal_ui::zh!("wheel.empty")
            } else {
                name
            },
            x,
            y + height / 2,
            half,
            if active { c.active_fg } else { c.fg },
        );
    }
    let half = g.middle() - 2;
    add(&frame.source, r, r - height / 2, half, c.fg);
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
    add(&detail, r, r + height / 2, half, c.muted);
    captions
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
