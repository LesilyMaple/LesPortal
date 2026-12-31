mod preview;
mod recording;

use image::RgbaImage;
pub use lesportal_recording_tool::Ffmpeg;
use lesportal_recording_tool::process;
pub use preview::{PREVIEW_FPS, PreviewStream, preview_frame};
pub use recording::{Recording, RecordingDisplay};
use std::{
    io::{Cursor, Read},
    path::PathBuf,
    process::Command,
    sync::atomic::AtomicBool,
    time::Duration,
};

#[derive(Clone, Debug)]
pub struct OcrLine {
    pub text: String,
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
}

fn asset_dir() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe.parent().ok_or("无法定位截图插件目录")?;
    Ok(dir.join("assets").join("media"))
}
fn read_u32(stream: &mut Cursor<Vec<u8>>) -> Result<u32, String> {
    let mut bytes = [0; 4];
    stream
        .read_exact(&mut bytes)
        .map_err(|_| "识别结果被截断")?;
    Ok(u32::from_le_bytes(bytes))
}
fn read_text(stream: &mut Cursor<Vec<u8>>) -> Result<String, String> {
    let n = read_u32(stream)? as usize;
    if n > stream
        .get_ref()
        .len()
        .saturating_sub(stream.position() as usize)
    {
        return Err("无效识别结果长度".into());
    }
    let mut buf = vec![0; n];
    stream.read_exact(&mut buf).map_err(|e| e.to_string())?;
    String::from_utf8(buf).map_err(|e| e.to_string())
}
fn recognize(image: &RgbaImage, ocr: bool, cancel: &AtomicBool) -> Result<Cursor<Vec<u8>>, String> {
    let dir = asset_dir()?;
    let mut cmd = Command::new(dir.join(if ocr {
        "screenshot-ocr.exe"
    } else {
        "screenshot-qr.exe"
    }));
    if ocr {
        cmd.arg(dir.join("models"));
    }
    let width = image.width().to_le_bytes();
    let height = image.height().to_le_bytes();
    process::run_cancellable(
        &cmd,
        &[&width, &height, image.as_raw()],
        16 * 1024 * 1024,
        Duration::from_secs(120),
        Some(cancel),
    )
    .map(Cursor::new)
}
pub fn ocr(image: &RgbaImage, cancel: &AtomicBool) -> Result<Vec<OcrLine>, String> {
    let mut r = recognize(image, true, cancel)?;
    let count = read_u32(&mut r)?;
    if count as usize > r.get_ref().len() / 20 {
        return Err("无效 OCR 行数".into());
    }
    (0..count)
        .map(|_| {
            Ok(OcrLine {
                left: read_u32(&mut r)?,
                top: read_u32(&mut r)?,
                width: read_u32(&mut r)?,
                height: read_u32(&mut r)?,
                text: read_text(&mut r)?,
            })
        })
        .collect()
}
pub fn decode_qr(image: &RgbaImage, cancel: &AtomicBool) -> Result<Option<String>, String> {
    let mut r = recognize(image, false, cancel)?;
    let text = read_text(&mut r)?;
    Ok((!text.is_empty()).then_some(text))
}
