use super::{Fault, Res};
use image::{
    DynamicImage, ImageDecoder, ImageError, Limits,
    codecs::{
        bmp::BmpDecoder,
        png::{CompressionType, FilterType, PngDecoder, PngEncoder},
    },
};
use std::io::Cursor;

const MIB: usize = 1024 * 1024;
// A list upgrade is optional. Bound the database read and allow a 4K
// screenshot without reserving the full clipboard decode budget per row.
pub(super) const ROW_BYTES: usize = 8 * MIB;
pub(super) const ROW_PIXELS: u32 = 12 * 1024 * 1024;
pub(crate) const MAX_ENCODED: usize = 256 * MIB;
pub(super) const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const MAX_SIDE: u32 = 65_535;
const MAX_PIXELS: u64 = 64 * 1024 * 1024;
const MAX_DECODED: usize = 256 * MIB;
// Leave room in the 384 MiB queue for decoder internals, thumbnails and message metadata.
// These are per-image estimates, not a process-wide memory limit.
const SCRATCH: usize = 16 * MIB;
const WORKING: usize = 384 * MIB - SCRATCH;
const V5_HEADER: usize = 124;
const BGRA_MASKS: [u32; 4] = [0x00ff0000, 0x0000ff00, 0x000000ff, 0xff000000];
const LIMIT: &str = "图片超出尺寸或内存限制，本次未记录";

pub(crate) fn too_large() -> Fault {
    Fault::new(LIMIT)
}
fn invalid() -> Fault {
    Fault::new("历史图片解码失败")
}

pub(crate) enum Format {
    Png,
    Dib,
}

fn rgba_size(width: u32, height: u32) -> Res<usize> {
    if width == 0 || height == 0 {
        return Err(invalid());
    }
    if width > MAX_SIDE || height > MAX_SIDE || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(too_large());
    }
    Ok(width as usize * height as usize * 4)
}

// The clipboard listener only reads the fixed header. All decoding stays on the worker.
impl Format {
    pub(crate) fn charge(&self, data: &[u8]) -> Res<usize> {
        if data.len() > MAX_ENCODED {
            return Err(too_large());
        }
        let peak = match self {
            Self::Png => {
                let h = data.first_chunk::<25>().ok_or_else(invalid)?;
                if !h.starts_with(PNG_SIGNATURE) || &h[8..16] != b"\0\0\0\rIHDR" {
                    return Err(invalid());
                }
                let rgba = rgba_size(
                    u32::from_be_bytes(h[16..20].try_into().unwrap()),
                    u32::from_be_bytes(h[20..24].try_into().unwrap()),
                )?;
                // Palette and transparency expansion can use four channels.
                let decoded = if h[24] == 16 { rgba * 2 } else { rgba };
                if decoded > MAX_DECODED {
                    return Err(too_large());
                }
                let dib = V5_HEADER + rgba;
                // Conversion, copying the DIB to Win32, then copying the original PNG.
                // The temporary DIB is gone before the last allocation.
                data.len() + (decoded + rgba).max(2 * dib).max(data.len() + dib)
            }
            Self::Dib => {
                let h = data.first_chunk::<12>().ok_or_else(invalid)?;
                let rgba = match u32::from_le_bytes(h[..4].try_into().unwrap()) {
                    12 => rgba_size(
                        u16::from_le_bytes(h[4..6].try_into().unwrap()).into(),
                        u16::from_le_bytes(h[6..8].try_into().unwrap()).into(),
                    )?,
                    40 | 52 | 56 | 108 | 124 => rgba_size(
                        u32::from_le_bytes(h[4..8].try_into().unwrap()),
                        i32::from_le_bytes(h[8..12].try_into().unwrap()).unsigned_abs(),
                    )?,
                    _ => return Err(invalid()),
                };
                // Drop the source before encoding. Count pixels, the compressor's growing
                // buffer and the fixed output buffer even for a very small RLE input.
                (data.len() + rgba).max(rgba + 3 * png_capacity(rgba, MAX_SIDE))
            }
        };
        if peak > WORKING {
            return Err(too_large());
        }
        Ok(peak)
    }
}

fn png_error(error: ImageError) -> Fault {
    match error {
        ImageError::Limits(_) => too_large(),
        _ => invalid(),
    }
}

fn decoder(bytes: &[u8]) -> Res<PngDecoder<Cursor<&[u8]>>> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    // png accounts for intermediate allocations separately from the caller's output buffer.
    limits.max_alloc = Some(SCRATCH as u64);
    let decoder = PngDecoder::with_limits(Cursor::new(bytes), limits).map_err(png_error)?;
    let (w, h) = decoder.dimensions();
    rgba_size(w, h)?;
    if decoder.total_bytes() > MAX_DECODED as u64 {
        return Err(too_large());
    }
    Ok(decoder)
}

pub(super) fn decode_for_storage(bytes: &[u8]) -> Res<DynamicImage> {
    Format::Png.charge(bytes)?;
    DynamicImage::from_decoder(decoder(bytes)?).map_err(png_error)
}

/// Budget by area so an unscaled portrait can stay sharp at high DPI.
pub(crate) fn row_image_size(width: u32, height: u32) -> (u32, u32) {
    let (w, h) = (width.clamp(1, 2048), height.clamp(1, 2048));
    let limit = 960 * 432;
    if w * h <= limit {
        return (w, h);
    }
    let fit = (limit as f64 / f64::from(w * h)).sqrt();
    (
        ((f64::from(w) * fit) as u32).max(1),
        ((f64::from(h) * fit) as u32).max(1),
    )
}

pub(super) fn row_image(
    bytes: &[u8],
    width: u32,
    height: u32,
    wanted: impl Fn() -> bool,
) -> Option<Vec<u8>> {
    if !wanted() || bytes.len() > ROW_BYTES {
        return None;
    }
    // Check the PNG itself before allocating pixels, even for legacy rows.
    let decoder = decoder(bytes).ok()?;
    let (w, h) = decoder.dimensions();
    if w.checked_mul(h)? > ROW_PIXELS || decoder.total_bytes() > u64::from(ROW_PIXELS) * 4 {
        return None;
    }
    let image = DynamicImage::from_decoder(decoder).ok()?;
    if !wanted() {
        return None;
    }
    let (width, height) = row_image_size(width, height);
    let small = if w <= width && h <= height {
        image
    } else {
        image.thumbnail(width, height)
    };
    if !wanted() {
        return None;
    }
    encode_png(&DynamicImage::ImageRgba8(small.into_rgba8())).ok()
}

pub(super) fn check_preview(bytes: &[u8]) -> Res<()> {
    let unavailable = || Fault::new("原图无法安全预览");
    Format::Png.charge(bytes).map_err(|_| unavailable())?;
    // gpui-fast 0.1.24 treats PNG (including APNG) as a single static image.
    // Its orientation step may temporarily keep two full native-depth buffers.
    let decoded = decoder(bytes).map_err(|_| unavailable())?.total_bytes();
    if 2 * decoded + bytes.len() as u64 > WORKING as u64 {
        return Err(unavailable());
    }
    Ok(())
}

// Allow one filter byte per row and space for DEFLATE overhead and PNG chunks.
fn png_capacity(bytes: usize, height: u32) -> usize {
    bytes + bytes / 64 + height as usize + 4096
}

pub(super) fn encode_png(image: &DynamicImage) -> Res<Vec<u8>> {
    let len = png_capacity(image.as_bytes().len(), image.height());
    if len > MAX_ENCODED {
        return Err(too_large());
    }
    let mut bytes = vec![0; len];
    let mut output = Cursor::new(bytes.as_mut_slice());
    // Level(1) uses one deflate buffer rather than the fast encoder's second fallback stream.
    image
        .write_with_encoder(PngEncoder::new_with_quality(
            &mut output,
            CompressionType::Level(1),
            FilterType::Adaptive,
        ))
        .map_err(|_| Fault::new("图片编码失败"))?;
    let written = output.position() as usize;
    bytes.truncate(written);
    bytes.shrink_to_fit();
    Ok(bytes)
}

pub(crate) fn decode_dib(mut bytes: Vec<u8>) -> Res<DynamicImage> {
    Format::Dib.charge(&bytes)?;
    let header = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
    if bytes.len() < header {
        return Err(invalid());
    }
    // Some BGRA producers set BI_RGB despite supplying all four masks. Never
    // guess alpha from the unused high byte of an ordinary BGRX bitmap.
    if header >= 56
        && bytes[14..16] == 32u16.to_le_bytes()
        && bytes[16..20] == 0u32.to_le_bytes()
        && bytes[40..56]
            .chunks_exact(4)
            .zip(BGRA_MASKS)
            .all(|(mask, expected)| mask == expected.to_le_bytes())
    {
        bytes[16..20].copy_from_slice(&3u32.to_le_bytes());
    }
    let mut start = 0;
    if matches!(header, 108 | 124) && bytes[16..20] == 3u32.to_le_bytes() {
        // image 0.25.10's headerless BMP decoder skips 12 extra bytes after a V4/V5
        // BI_BITFIELDS header. Its V3 path reads the same four inline masks correctly.
        // Move just the header within our private copy, keeping pixel data in place.
        let colors = u32::from_le_bytes(bytes[32..36].try_into().unwrap()) as usize;
        if colors > (bytes.len() - header) / 4 {
            return Err(invalid());
        }
        start = header + 4 * colors - 56;
        bytes.copy_within(..56, start);
        bytes[start..start + 4].copy_from_slice(&56u32.to_le_bytes());
        bytes[start + 32..start + 36].fill(0);
    }
    let decoder = BmpDecoder::new_without_file_header(Cursor::new(&bytes[start..]))
        .map_err(|_| Fault::new("剪贴板位图头无效"))?;
    let (w, h) = decoder.dimensions();
    if decoder.total_bytes() > rgba_size(w, h)? as u64 {
        return Err(too_large());
    }
    DynamicImage::from_decoder(decoder).map_err(|_| Fault::new("剪贴板位图解码失败"))
}

pub(crate) fn dib_for_write(png: &[u8]) -> Res<Option<Vec<u8>>> {
    let over = || Fault::new("原图超出回写限制，未写入剪贴板");
    let unreadable = || Fault::new("原图读取失败");
    if png.len() > WORKING / 2 {
        return Err(over());
    }
    let decoder = decoder(png).map_err(|e| {
        if e.stage == LIMIT {
            over()
        } else {
            unreadable()
        }
    })?;
    if decoder.total_bytes() > (WORKING - png.len()) as u64 {
        return Err(over());
    }
    let decoded = DynamicImage::from_decoder(decoder).map_err(|_| unreadable())?;
    if let Err(error) = Format::Png.charge(png) {
        // Legacy records can exceed today's dual-format limit. Publish only a verified
        // original PNG when decoding and duplicating it separately still fit.
        return if error.stage == LIMIT {
            Ok(None)
        } else {
            Err(unreadable())
        };
    }
    let image = decoded.into_rgba8();
    let mut data = Vec::with_capacity(V5_HEADER + image.as_raw().len());
    data.resize(V5_HEADER, 0);
    for (offset, value) in [
        (0, V5_HEADER as u32),
        (4, image.width()),
        (8, image.height()),
        (16, 3), // BI_BITFIELDS
        (20, image.as_raw().len() as u32),
        (56, 0x73524742), // LCS_sRGB
    ] {
        data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    data[12..14].copy_from_slice(&1u16.to_le_bytes());
    data[14..16].copy_from_slice(&32u16.to_le_bytes());
    for (mask, value) in data[40..56].chunks_exact_mut(4).zip(BGRA_MASKS) {
        mask.copy_from_slice(&value.to_le_bytes());
    }
    // Positive height for older Chromium readers, bottom row first, unmodified alpha.
    for p in image.rows().rev().flatten() {
        data.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
    }
    Ok(Some(data))
}
