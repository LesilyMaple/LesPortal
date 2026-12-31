//! Native drawing for passive hints, the wheel and capture. A bitmap's DC
//! never leaves lesportal-ui. GDI only supplies grayscale coverage.
use super::{media, media_tokens};
use crate::{LayeredBitmap, input::Scanline};
use gpui_kit::{App, component::ActiveTheme};
use image::{GrayImage, imageops};
use resvg::tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::*,
    UI::WindowsAndMessaging::{GWLP_USERDATA, GetWindowLongPtrW},
};

enum MaskFont<'a> {
    Countdown,
    Wheel,
    Hint(&'a [u16]),
}

fn text_mask<'a>(
    bitmap: &mut LayeredBitmap,
    height: i32,
    font: MaskFont<'_>,
    labels: impl Iterator<Item = (&'a [u16], RECT)>,
) -> bool {
    let (weight, family, flags) = match font {
        MaskFont::Countdown => (FW_BOLD, media_tokens::COUNTDOWN_FONT, 0),
        MaskFont::Wheel => (
            FW_MEDIUM,
            media_tokens::WHEEL_FONT,
            DT_END_ELLIPSIS | DT_NOPREFIX,
        ),
        MaskFont::Hint(family) => (FW_NORMAL, family.as_ptr(), DT_END_ELLIPSIS | DT_NOPREFIX),
    };
    let size = bitmap.size();
    let dc = bitmap.dc();
    unsafe {
        let font = CreateFontW(
            -height.clamp(1, size.cy),
            0,
            0,
            0,
            weight as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET.into(),
            0,
            0,
            ANTIALIASED_QUALITY.into(),
            0,
            family,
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
            && PatBlt(dc, 0, 0, size.cx, size.cy, BLACKNESS) != 0
            && labels.into_iter().all(|(text, mut bounds)| {
                text.is_empty()
                    || DrawTextW(
                        dc,
                        text.as_ptr(),
                        text.len() as i32,
                        &mut bounds,
                        flags | DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                    ) != 0
            });
        let flushed = GdiFlush() != 0;
        SelectObject(dc, previous);
        DeleteObject(font);
        ok && flushed
    }
}

pub fn wheel_caption_mask<'a>(
    bitmap: &mut LayeredBitmap,
    height: i32,
    labels: impl Iterator<Item = (&'a [u16], RECT)>,
) -> bool {
    text_mask(bitmap, height, MaskFont::Wheel, labels)
}

/// Prepare the complete hint before its click-through window becomes visible.
pub(crate) fn paint_hint(
    bitmap: &mut LayeredBitmap,
    text: &str,
    dpi_scale: f32,
    text_scale: f32,
    shadow: &super::window_tokens::HintShadow,
    cx: &App,
) -> bool {
    let theme = cx.theme();
    let family: Vec<_> = theme.font_family.encode_utf16().chain([0]).collect();
    let text: Vec<_> = text.encode_utf16().collect();
    let size = bitmap.size();
    let stroke = super::HAIRLINE.pixels().as_f32() * dpi_scale;
    let margin = shadow.margin as f32;
    let limit = size.cx.min(size.cy) as f32 * 0.5 - margin;
    let radius = (super::PANEL_RADIUS.pixels().as_f32() * dpi_scale).min(limit);
    let inset = shadow.margin + stroke.ceil() as i32;
    let bounds = RECT {
        left: inset,
        top: inset,
        right: size.cx - inset,
        bottom: size.cy - inset,
    };
    let height = (super::BODY.as_f32() * text_scale * dpi_scale).round() as i32;
    if !text_mask(
        bitmap,
        height,
        MaskFont::Hint(&family),
        std::iter::once((text.as_slice(), bounds)),
    ) {
        return false;
    }
    // Use the same subpixel corner and border coverage as the shared input frame.
    let line = |y, inset| Scanline::new(size.cx, size.cy, y, margin + radius, margin + inset);
    let mut mask = GrayImage::new(size.cx as u32, size.cy as u32);
    if shadow.margin > 0 {
        let [dx, dy] = shadow.offset;
        for (y, row) in mask.rows_mut().enumerate() {
            let outline = line(y as i32 - dy, -shadow.spread);
            for (x, pixel) in row.enumerate() {
                pixel[0] = (outline.coverage(x as i32 - dx) * 255.).round() as u8;
            }
        }
        mask = imageops::fast_blur(&mask, shadow.sigma);
    }
    let [bg, fg, edge] = super::window_tokens::hint_colors(cx);
    let mut has_ink = false;
    let rows = bitmap.pixels_mut().chunks_exact_mut(size.cx as usize);
    for (y, (row, shade)) in rows.zip(mask.rows()).enumerate() {
        let outer = line(y as i32, 0.);
        let inner = line(y as i32, stroke);
        for (x, (pixel, alpha)) in row.iter_mut().zip(shade).enumerate() {
            let cover = outer.coverage(x as i32);
            let fill = inner.coverage(x as i32).min(cover);
            let ink = (*pixel as u8) as f32 / 255.;
            has_ink |= ink > 0. && fill > 0.;
            // The layered bitmap expects premultiplied BGRA, including partially covered corners.
            let behind = (1. - cover) * f32::from(alpha[0]) / 255.;
            *pixel = u32::from_le_bytes(std::array::from_fn(|k| {
                let body = bg[k] + (fg[k] - bg[k]) * ink;
                let value = body * fill + edge[k] * (cover - fill) + shadow.tint[k] * behind;
                (value * 255.).round() as u8
            }));
        }
    }
    has_ink
}

/// Only the two plain memory buffers cross threads. The HWND and DIB stay
/// on their owner thread. Both buffers keep the DIB's premultiplied BGRA order.
pub(crate) struct HintFrames {
    original: Pixmap,
    scaled: Pixmap,
}

impl HintFrames {
    pub(crate) fn capture(surface: &mut LayeredBitmap) -> Option<Self> {
        let size = surface.size();
        let mut original = Pixmap::new(size.cx as u32, size.cy as u32)?;
        for (dst, pixel) in original
            .data_mut()
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(surface.pixels_mut())
        {
            *dst = pixel.to_le_bytes();
        }
        let scaled = Pixmap::new(original.width(), original.height())?;
        Some(Self { original, scaled })
    }

    pub(crate) fn render(&mut self, progress: f32) {
        if progress >= 1. {
            return;
        }
        self.scaled.data_mut().fill(0);
        if progress <= 0. {
            return;
        }
        // Keep the exact center even for odd dimensions and fractional DPI.
        // Always sample the original, never the previous frame.
        let inset = (1. - progress) * 0.5;
        let transform = Transform::from_row(
            progress,
            0.,
            0.,
            progress,
            self.original.width() as f32 * inset,
            self.original.height() as f32 * inset,
        );
        let paint = PixmapPaint {
            quality: FilterQuality::Bilinear,
            ..Default::default()
        };
        self.scaled
            .draw_pixmap(0, 0, self.original.as_ref(), &paint, transform, None);
    }

    pub(crate) fn write_to(&self, surface: &mut LayeredBitmap, progress: f32) {
        let image = if progress >= 1. {
            &self.original
        } else {
            &self.scaled
        };
        for (dst, &bytes) in surface
            .pixels_mut()
            .iter_mut()
            .zip(image.data().as_chunks::<4>().0)
        {
            *dst = u32::from_le_bytes(bytes);
        }
    }
}

pub fn countdown_surface(second: u8, scale: f32, extent: i32) -> Result<LayeredBitmap, String> {
    if second > 9 || !scale.is_finite() || scale <= 0. {
        return Err("录屏倒计时参数无效".into());
    }
    let side = ((media_tokens::COUNTDOWN_SIDE * scale).ceil() as i32).min(extent);
    let mut surface = LayeredBitmap::new(side).map_err(|e| e.to_string())?;
    let height = (media_tokens::COUNTDOWN_HEIGHT * scale)
        .round()
        .min(side as f32 * media_tokens::COUNTDOWN_FIT)
        .max(1.) as i32;
    let digit = [u16::from(b'0' + second)];
    let bounds = RECT {
        left: 0,
        top: 0,
        right: side,
        bottom: side,
    };
    if !text_mask(
        &mut surface,
        height,
        MaskFont::Countdown,
        std::iter::once((digit.as_slice(), bounds)),
    ) {
        return Err("无法绘制录屏倒计时".into());
    }
    let pixels = surface.pixels_mut();
    let mask = GrayImage::from_fn(side as u32, side as u32, |x, y| {
        image::Luma([pixels[y as usize * side as usize + x as usize] as u8])
    });
    let shadow = imageops::blur(&mask, media_tokens::COUNTDOWN_BLUR * scale);
    for ((pixel, &white), &black) in pixels.iter_mut().zip(mask.as_raw()).zip(shadow.as_raw()) {
        let value = u32::from(white);
        let alpha = value + u32::from(black) * (255 - value) / 255;
        *pixel = (alpha << 24) | value * 0x010101;
    }
    Ok(surface)
}

#[derive(Clone, Copy)]
#[repr(isize)]
pub enum CaptureOutline {
    Scrolling,
    Recording,
    Paused,
}

/// # Safety
/// Call only for WM_PAINT of the capture outline window on its owner thread.
pub unsafe fn paint_capture_edge(hwnd: HWND) {
    unsafe {
        let color = match GetWindowLongPtrW(hwnd, GWLP_USERDATA) {
            state if state == CaptureOutline::Recording as isize => media::recording_color(false),
            state if state == CaptureOutline::Paused as isize => media::recording_color(true),
            _ => media::scroll_capture_border(),
        }
        .to_rgb();
        let brush =
            u32::from_le_bytes([color.r, color.g, color.b, 0.].map(|v| (v * 255.).round() as u8));
        let mut paint = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut paint);
        SetDCBrushColor(dc, brush);
        FillRect(dc, &paint.rcPaint, GetStockObject(DC_BRUSH));
        EndPaint(hwnd, &paint);
    }
}

pub fn capture_outline_width(scale: f32) -> i32 {
    (media_tokens::CAPTURE_EDGE_DIP * scale).round().max(1.) as i32
}
