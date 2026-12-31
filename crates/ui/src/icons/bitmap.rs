use super::{IconCatalog, IconChoice, MAX_ICON_BYTES};
use image::{DynamicImage, ImageFormat, ImageReader, Limits, RgbaImage, imageops};
use std::{
    fs::File,
    io::{Cursor, Read},
    path::Path,
    sync::Arc,
};
const SIDE: u32 = 96;
const MAX_SOURCE: u64 = 16 * 1024 * 1024;

pub(super) struct Failure(pub &'static str, pub Option<i32>, pub String);

impl IconChoice {
    pub fn from_program(path: &Path) -> Result<Arc<[u8]>, String> {
        program(path).map_err(|e| e.2)
    }
    pub fn png(&self) -> Result<Arc<[u8]>, String> {
        match self {
            Self::Default => Err("当前未选择图标。".into()),
            Self::Png(data) => {
                Self::validate_png(data)?;
                Ok(data.clone())
            }
            Self::Builtin(id) => {
                let data = IconCatalog::svg(id).ok_or("内置图标不存在。")?;
                let tree = resvg::usvg::Tree::from_data(&data, &Default::default())
                    .map_err(|_| "内置图标无法读取。")?;
                let mut pixels =
                    resvg::tiny_skia::Pixmap::new(SIDE, SIDE).ok_or("无法创建图标预览。")?;
                let scale = resvg::tiny_skia::Transform::from_scale(
                    SIDE as f32 / tree.size().width(),
                    SIDE as f32 / tree.size().height(),
                );
                resvg::render(&tree, scale, &mut pixels.as_mut());
                // A receiver without the template treats this as full-colour artwork.
                // Use a mid-tone, legible against light and dark surfaces alike.
                let mut image =
                    RgbaImage::from_raw(SIDE, SIDE, pixels.take()).ok_or("图标大小无效。")?;
                for pixel in image.pixels_mut() {
                    if pixel[3] != 0 {
                        pixel.0 = [80, 107, 189, pixel[3]];
                    }
                }
                encode(image)
            }
        }
    }
    pub fn validate_png(bytes: &[u8]) -> Result<(), String> {
        if bytes.len() > MAX_ICON_BYTES || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Err("图标须为不超过 64 KiB 的 PNG。".into());
        }
        // Check the complete PNG envelope before decoding. In particular, don't
        // let a thumbnail carry an animation, hidden trailing data or large profiles.
        let mut rest = &bytes[8..];
        let invalid = "图标须为 96 × 96 的静态 PNG。";
        loop {
            if rest.len() < 12 {
                return Err(invalid.into());
            }
            let len = u32::from_be_bytes(rest[..4].try_into().unwrap()) as usize;
            if len > rest.len() - 12 {
                return Err(invalid.into());
            }
            match &rest[4..8] {
                b"IEND" if len == 0 && rest.len() == 12 => break,
                b"IHDR" | b"IDAT" | b"PLTE" | b"tRNS" | b"gAMA" | b"sRGB" | b"pHYs" | b"cHRM"
                | b"sBIT" => (),
                _ => return Err(invalid.into()),
            }
            rest = &rest[12 + len..];
        }
        let image = decode(bytes, ImageFormat::Png, SIDE).map_err(|_| invalid)?;
        if image.width() != SIDE || image.height() != SIDE {
            return Err(invalid.into());
        }
        Ok(())
    }
}

fn decode(bytes: &[u8], format: ImageFormat, side: u32) -> image::ImageResult<DynamicImage> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(side);
    limits.max_image_height = Some(side);
    limits.max_alloc = Some(if side == SIDE {
        4 * 1024 * 1024
    } else {
        192 * 1024 * 1024
    });
    reader.limits(limits);
    reader.decode()
}
fn encode(image: RgbaImage) -> Result<Arc<[u8]>, String> {
    let mut buf = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(image)
        .write_to(&mut buf, ImageFormat::Png)
        .map_err(|_| zh!("host.wheelIcon.encodeFailed"))?;
    let bytes = buf.into_inner();
    IconChoice::validate_png(&bytes)?;
    Ok(bytes.into())
}
fn thumbnail(image: DynamicImage) -> Result<Arc<[u8]>, Failure> {
    let thumb = image
        .resize(SIDE, SIDE, imageops::FilterType::Triangle)
        .into_rgba8();
    let mut square = RgbaImage::new(SIDE, SIDE);
    imageops::replace(
        &mut square,
        &thumb,
        ((SIDE - thumb.width()) / 2).into(),
        ((SIDE - thumb.height()) / 2).into(),
    );
    encode(square).map_err(|reason| Failure("ICON_ENCODE", None, reason))
}

fn program(path: &Path) -> Result<Arc<[u8]>, Failure> {
    if !path.is_absolute()
        || !path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("exe"))
        || !matches!(path.components().next(),Some(std::path::Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
    {
        return Err(Failure(
            "ICON_EXE_PATH",
            None,
            "请选择本机的 EXE 程序。".into(),
        ));
    }
    let mut bgra = crate::application_icon::load_pixels(path).map_err(|(step, code)| {
        Failure(
            step,
            code.map(|n| n as i32),
            "无法提取程序图标，请选择其他程序或图片。".into(),
        )
    })?;
    for pixel in bgra.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    thumbnail(DynamicImage::ImageRgba8(bgra))
}

pub(super) fn import(path: &Path, exe: bool) -> Result<IconChoice, Failure> {
    if exe {
        return program(path).map(IconChoice::Png);
    }
    let read = |e: std::io::Error| {
        Failure(
            "ICON_READ",
            e.raw_os_error(),
            zh!("host.wheelIcon.readFailed").into(),
        )
    };
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(read)?
        .take(MAX_SOURCE + 1)
        .read_to_end(&mut bytes)
        .map_err(read)?;
    if bytes.len() as u64 > MAX_SOURCE {
        return Err(Failure(
            "ICON_SIZE",
            None,
            zh!("host.wheelIcon.tooLarge").into(),
        ));
    }
    let Ok(format @ (ImageFormat::Png | ImageFormat::Jpeg)) = image::guess_format(&bytes) else {
        return Err(Failure(
            "ICON_FORMAT",
            None,
            zh!("host.wheelIcon.format").into(),
        ));
    };
    let image = decode(&bytes, format, 8192).map_err(|_| {
        Failure(
            "ICON_DECODE",
            None,
            zh!("host.wheelIcon.decodeFailed").into(),
        )
    })?;
    thumbnail(image).map(IconChoice::Png)
}
