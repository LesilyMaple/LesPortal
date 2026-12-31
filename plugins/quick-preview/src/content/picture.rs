use super::{Format, Result, bytes, open};
use image::{
    AnimationDecoder, DynamicImage, Frame, ImageDecoder, ImageFormat, ImageReader, Limits,
    RgbaImage, imageops,
};
use resvg::{tiny_skia, usvg};
use std::{fs::File, io::Cursor};

const PIXELS: u64 = 24 * 1024 * 1024;
pub(super) const INLINE_PIXELS: u64 = 4 * 1024 * 1024;

pub struct Picture {
    pub frames: Vec<Frame>,
    pub width: u32,
    pub height: u32,
    pub page: usize,
    pub pages: usize,
}

impl Picture {
    pub(crate) fn still(image: RgbaImage) -> Self {
        let (width, height) = image.dimensions();
        Self {
            frames: vec![Frame::new(image)],
            width,
            height,
            page: 0,
            pages: 1,
        }
    }

    pub fn rotate(mut self, clockwise: bool) -> Self {
        for frame in &mut self.frames {
            *frame.buffer_mut() = if clockwise {
                imageops::rotate90(frame.buffer())
            } else {
                imageops::rotate270(frame.buffer())
            };
        }
        std::mem::swap(&mut self.width, &mut self.height);
        self
    }
}

pub(super) fn read(file: File, len: u64, format: Format, inline: bool) -> Result<Picture> {
    if matches!(format, Format::Svg) {
        return render_local_svg(&bytes(file, len, 2 << 20)?, inline);
    }
    let data = bytes(file, len, if inline { 8 << 20 } else { 48 << 20 })?;
    raster(&data, inline)
}

pub(super) fn raster(data: &[u8], inline: bool) -> Result<Picture> {
    let format = image::guess_format(data).map_err(|_| "image")?;
    let cap = if inline { INLINE_PIXELS } else { PIXELS };
    let mut limits = Limits::default();
    limits.max_image_width = Some(32768);
    limits.max_image_height = Some(32768);
    limits.max_alloc = Some(cap * 8);

    if format == ImageFormat::Gif && !inline {
        let mut decoder =
            image::codecs::gif::GifDecoder::new(Cursor::new(data)).map_err(|_| "image")?;
        decoder.set_limits(limits).map_err(|_| "oversize")?;
        let (width, height) = decoder.dimensions();
        let pixels = u64::from(width) * u64::from(height);
        if pixels == 0 || pixels > cap {
            return Err("oversize");
        }
        let mut frames = Vec::new();
        let budget = (cap / pixels).min(360) as usize;
        for item in decoder.into_frames().take(budget + 1) {
            // Do not loop a truncated sequence as if it were a complete animation.
            if frames.len() == budget {
                frames.truncate(1);
                break;
            }
            frames.push(item.map_err(|_| "image")?);
        }
        if frames.is_empty() {
            return Err("image");
        }
        return Ok(Picture {
            frames,
            width,
            height,
            page: 0,
            pages: 1,
        });
    }
    if !matches!(
        format,
        ImageFormat::Png
            | ImageFormat::Jpeg
            | ImageFormat::Gif
            | ImageFormat::Bmp
            | ImageFormat::WebP
            | ImageFormat::Ico
    ) {
        return Err("image");
    }
    let mut reader = ImageReader::with_format(Cursor::new(data), format);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|_| "image")?;
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > cap || decoder.total_bytes() > cap * 8 {
        return Err("oversize");
    }
    let orientation = decoder.orientation().ok();
    let mut image = DynamicImage::from_decoder(decoder).map_err(|_| "image")?;
    if let Some(orientation) = orientation {
        image.apply_orientation(orientation);
    }
    Ok(Picture::still(image.into_rgba8()))
}

fn load_svg_fonts(options: &mut usvg::Options<'_>) {
    // Resolve only known Windows fonts. Never follow the document's URL, scan
    // registry font locations (which can be remote), or map untrusted files.
    let Some(root) = std::env::var_os("SystemRoot") else {
        return;
    };
    let directory = std::path::Path::new(&root).join("Fonts");
    let fonts = options.fontdb_mut();
    for name in ["segoeui.ttf", "segoeuib.ttf", "consola.ttf", "msyh.ttc"] {
        if let Ok((file, length)) = open(&directory.join(name))
            && let Ok(data) = bytes(file, length, 32 << 20)
        {
            fonts.load_font_data(data);
        }
    }
    fonts.set_serif_family("Segoe UI");
    fonts.set_sans_serif_family("Segoe UI");
    fonts.set_monospace_family("Consolas");
}

fn render_local_svg(bytes: &[u8], inline: bool) -> Result<Picture> {
    // Parse only plain XML. No compressed SVG, DTD expansion, embedded raster
    // recursion, external resources or linked files on the preview worker.
    let xml = std::str::from_utf8(bytes).map_err(|_| "image")?;
    let document = usvg::roxmltree::Document::parse_with_options(
        xml,
        usvg::roxmltree::ParsingOptions {
            nodes_limit: 20_000,
            ..Default::default()
        },
    )
    .map_err(|_| "image")?;
    if document
        .descendants()
        .any(|node| node.ancestors().nth(96).is_some())
    {
        return Err("oversize");
    }
    let mut options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    if document.descendants().any(|node| node.has_tag_name("text")) {
        load_svg_fonts(&mut options);
    }
    let tree = usvg::Tree::from_xmltree(&document, &options).map_err(|_| "image")?;
    let size = tree.size();
    let side = if inline { 1200.0 } else { 2400.0 };
    let scale = (side / size.width().max(size.height())).min(4.0);
    let width = (size.width() * scale).round().max(1.) as u32;
    let height = (size.height() * scale).round().max(1.) as u32;
    let mut pixmap = tiny_skia::Pixmap::new(width, height).ok_or("oversize")?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let mut rgba = pixmap.take();
    // tiny-skia's bytes are premultiplied; the shared texture adapter takes straight RGBA.
    for p in rgba.chunks_exact_mut(4) {
        let alpha = u32::from(p[3]);
        if alpha > 0 && alpha < 255 {
            for channel in &mut p[..3] {
                *channel = ((u32::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    Ok(Picture::still(
        RgbaImage::from_raw(width, height, rgba).ok_or("image")?,
    ))
}
