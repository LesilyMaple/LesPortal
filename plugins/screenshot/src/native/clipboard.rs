use crate::ipc::Ticket;
use gpui_kit::{AsyncApp, Window};
use image::{
    ImageEncoder, RgbaImage,
    codecs::png::{CompressionType, FilterType, PngEncoder},
};
use std::{io, os::windows::ffi::OsStrExt, ptr::null_mut, sync::atomic::Ordering, time::Duration};
use windows_sys::Win32::{
    Foundation::{GetLastError, GlobalFree, HGLOBAL, HWND, NO_ERROR},
    Graphics::Gdi::{BI_RGB, BITMAPINFOHEADER},
    System::{
        DataExchange::{
            CloseClipboard, EmptyClipboard, GetClipboardSequenceNumber, OpenClipboard,
            RegisterClipboardFormatW, SetClipboardData,
        },
        Memory::{GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock},
        Ole::{CF_DIB, CF_HDROP, CF_UNICODETEXT},
    },
    UI::Shell::DROPFILES,
};

// Each format has its own allocation. Only successful SetClipboardData calls
// transfer ownership, even if another format or CloseClipboard later fails.
struct Block {
    format: u32,
    memory: HGLOBAL,
}

// SAFETY: A completed Block uniquely owns unlocked process-global memory.
// The worker never passes a locked pointer or a window handle to another thread.
unsafe impl Send for Block {}

impl Drop for Block {
    fn drop(&mut self) {
        if !self.memory.is_null() {
            unsafe { GlobalFree(self.memory) };
        }
    }
}

impl Block {
    fn new(format: u32, len: usize, fill: impl FnOnce(&mut [u8])) -> Result<Self, String> {
        let memory = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, len) };
        if memory.is_null() {
            return Err(format!(
                "无法分配剪贴板内存 · {}",
                io::Error::last_os_error()
            ));
        }
        let block = Self { format, memory };
        let data = unsafe { GlobalLock(memory) }.cast::<u8>();
        if data.is_null() {
            return Err(format!(
                "无法锁定剪贴板内存 · {}",
                io::Error::last_os_error()
            ));
        }
        fill(unsafe { std::slice::from_raw_parts_mut(data, len) });
        if unsafe { GlobalUnlock(memory) == 0 && GetLastError() != NO_ERROR } {
            return Err(format!(
                "无法解锁剪贴板内存 · {}",
                io::Error::last_os_error()
            ));
        }
        Ok(block)
    }

    fn publish(mut self) -> Result<(), String> {
        if unsafe { SetClipboardData(self.format, self.memory) }.is_null() {
            return Err(format!("写入剪贴板失败 · {}", io::Error::last_os_error()));
        }
        self.memory = null_mut();
        Ok(())
    }
}

fn encode_png(img: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    PngEncoder::new_with_quality(&mut bytes, CompressionType::Fast, FilterType::Up)
        .write_image(
            img.as_raw(),
            img.width(),
            img.height(),
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| format!("编码剪贴板 PNG 失败 · {e}"))?;
    Ok(bytes)
}

fn png(img: &RgbaImage) -> Result<Block, String> {
    let format = unsafe { RegisterClipboardFormatW(windows_sys::w!("PNG")) };
    if format == 0 {
        return Err(format!(
            "无法注册 PNG 格式 · {}",
            io::Error::last_os_error()
        ));
    }
    let bytes = encode_png(img)?;
    Block::new(format, bytes.len(), |data| data.copy_from_slice(&bytes))
}

fn write_dib(img: &RgbaImage, data: &mut [u8]) {
    // Older Chromium readers reject negative biHeight. A positive-height DIB
    // stores the last scanline first, with pixels still ordered left to right.
    let header = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: img.width() as i32,
        biHeight: img.height() as i32,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        biSizeImage: img.as_raw().len() as u32,
        ..Default::default()
    };
    let (info, pixels) = data.split_at_mut(header.biSize as usize);
    unsafe {
        info.as_mut_ptr()
            .cast::<BITMAPINFOHEADER>()
            .write_unaligned(header)
    };
    let stride = img.width() as usize * 4;
    if stride == 0 {
        return;
    }
    // Reverse at row boundaries so each channel swap walks a contiguous span.
    for (dst, src) in pixels.chunks_exact_mut(stride).zip(img.rows().rev()) {
        for (out, pixel) in dst.chunks_exact_mut(4).zip(src) {
            out.copy_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
        }
    }
}

pub struct ClipboardImage {
    png: Option<Block>,
    dib: Option<Block>,
}

impl ClipboardImage {
    pub fn prepare(img: &RgbaImage, ticket: &Ticket) -> Result<Self, String> {
        if ticket.cancelled.load(Ordering::Acquire) {
            return Err("截图任务已取消".into());
        }
        // Very long captures can reach 512 MiB. Avoid another full encoder buffer
        // beyond the clipboard history plugin's 256 MiB image budget.
        let png = if img.as_raw().len() > 256 * 1024 * 1024 {
            ticket.diagnostic("info", "CLIPBOARD_PNG_SKIPPED_SIZE");
            None
        } else {
            png(img)
                .inspect_err(|e| ticket.error("CLIPBOARD_PNG_PREPARE_FAILED", e))
                .ok()
        };
        if ticket.cancelled.load(Ordering::Acquire) {
            return Err("截图任务已取消".into());
        }
        let len = size_of::<BITMAPINFOHEADER>() + img.as_raw().len();
        let dib = Block::new(CF_DIB.into(), len, |data| write_dib(img, data))
            .inspect_err(|e| ticket.error("CLIPBOARD_DIB_PREPARE_FAILED", e));
        if png.is_none()
            && let Err(e) = dib
        {
            return Err(e);
        }
        Ok(Self { png, dib: dib.ok() })
    }

    pub fn sequence() -> u32 {
        unsafe { GetClipboardSequenceNumber() }
    }

    fn check_sequence(expected: u32, ticket: &Ticket) -> Result<(), String> {
        let current = Self::sequence();
        if expected == 0 || current == 0 {
            ticket.diagnostic("error", "CLIPBOARD_SEQUENCE_UNAVAILABLE");
            return Err("无法确认剪贴板状态，未写入图片。请重试或另存".into());
        }
        if current != expected {
            ticket.diagnostic("error", "CLIPBOARD_SEQUENCE_CHANGED");
            return Err("剪贴板已有新内容，未覆盖。请重新复制或另存".into());
        }
        Ok(())
    }

    pub async fn publish(
        self,
        owner: HWND,
        ticket: &Ticket,
        expected: u32,
        cx: &mut AsyncApp,
        current: impl Fn() -> bool,
    ) -> Result<(), String> {
        if owner.is_null() {
            return Err("无法取得剪贴板所属窗口".into());
        }
        let mut retries = 4;
        loop {
            if !current() {
                return Err("截图任务已取消".into());
            }
            Self::check_sequence(expected, ticket)?;
            if unsafe { OpenClipboard(owner) } != 0 {
                break;
            }
            if retries == 0 {
                ticket.error(
                    "CLIPBOARD_OPEN_FAILED",
                    &io::Error::last_os_error().to_string(),
                );
                return Err("剪贴板被占用，请重试或另存".into());
            }
            retries -= 1;
            cx.background_executor()
                .timer(Duration::from_millis(12))
                .await;
        }
        // Keep the window thread and the open clipboard until the synchronous
        // commit completes. Never retry after EmptyClipboard.
        write_and_close(Some(ticket), Some(expected), || {
            let png = self.png.map(|block| {
                block
                    .publish()
                    .inspect_err(|e| ticket.error("CLIPBOARD_PNG_WRITE_FAILED", e))
            });
            let dib = self.dib.map(|block| {
                block
                    .publish()
                    .inspect_err(|e| ticket.error("CLIPBOARD_DIB_WRITE_FAILED", e))
            });
            match (png, dib) {
                (Some(Ok(())), Some(Ok(()))) => Ok("CLIPBOARD_PNG_DIB_READY"),
                (Some(Ok(())), _) => Ok("CLIPBOARD_PNG_ONLY"),
                (_, Some(Ok(()))) => Ok("CLIPBOARD_DIB_ONLY"),
                _ => Err("剪贴板已清空，图片写入失败。请重试或另存".into()),
            }
        })
        .map(|stage| ticket.diagnostic("info", stage))
    }
}

pub fn copy_file(
    window: &Window,
    path: &mut tempfile::TempPath,
    ticket: &Ticket,
) -> Result<(), String> {
    let name: Vec<_> = path.as_os_str().encode_wide().collect();
    if !path.is_absolute() || name.contains(&0) {
        return Err("剪贴板文件路径无效".into());
    }
    // CF_HDROP holds a double-NUL terminated list of absolute UTF-16 paths.
    let offset = size_of::<DROPFILES>();
    let len = offset + (name.len() + 2) * size_of::<u16>();
    let block = Block::new(CF_HDROP.into(), len, |data| {
        let (header, names) = data.split_at_mut(offset);
        header[..4].copy_from_slice(&(offset as u32).to_le_bytes());
        header[std::mem::offset_of!(DROPFILES, fWide)] = 1;
        for (bytes, unit) in names.chunks_exact_mut(2).zip(name) {
            bytes.copy_from_slice(&unit.to_le_bytes());
        }
        // GlobalAlloc zeroes the remaining header fields and both terminators.
    })?;
    replace(super::hwnd(window), Some(ticket), || {
        block.publish()?;
        // Windows now references this file, even if CloseClipboard later fails.
        path.disable_cleanup(true);
        Ok(())
    })
}

pub fn copy_text(window: &Window, text: &str) -> Result<(), String> {
    if text.contains('\0') {
        return Err("文字包含无法写入剪贴板的空字符".into());
    }
    let bytes: Vec<_> = text
        .encode_utf16()
        .chain(Some(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    let block = Block::new(CF_UNICODETEXT.into(), bytes.len(), |data| {
        data.copy_from_slice(&bytes)
    })?;
    replace(super::hwnd(window), None, || block.publish())
}

fn replace<T>(
    owner: HWND,
    ticket: Option<&Ticket>,
    publish: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    if owner.is_null() {
        return Err("无法取得剪贴板所属窗口".into());
    }
    let mut attempts = 0;
    while unsafe { OpenClipboard(owner) } == 0 {
        attempts += 1;
        if attempts >= 5 {
            let error = format!("剪贴板正被占用，请重试 · {}", io::Error::last_os_error());
            if let Some(ticket) = ticket {
                ticket.error("CLIPBOARD_OPEN_FAILED", &error);
            }
            return Err(error);
        }
        std::thread::sleep(Duration::from_millis(12));
    }
    write_and_close(ticket, None, publish)
}

fn write_and_close<T>(
    ticket: Option<&Ticket>,
    expected: Option<u32>,
    publish: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let write = || {
        // Another application can copy between the last retry and OpenClipboard.
        if let (Some(expected), Some(ticket)) = (expected, ticket) {
            ClipboardImage::check_sequence(expected, ticket)?;
        }
        if unsafe { EmptyClipboard() } == 0 {
            let error = format!("清空剪贴板失败 · {}", io::Error::last_os_error());
            if let Some(ticket) = ticket {
                ticket.error("CLIPBOARD_EMPTY_FAILED", &error);
            }
            if expected.is_some() {
                return Err("无法清空剪贴板，未写入图片。请重试或另存".into());
            }
            return Err(error);
        }
        publish()
    };
    let result = match ticket {
        Some(ticket) => ticket.commit_if_active(write),
        None => write(),
    };
    if unsafe { CloseClipboard() } == 0 {
        let error = format!("关闭剪贴板失败 · {}", io::Error::last_os_error());
        if let Some(ticket) = ticket {
            ticket.error("CLIPBOARD_CLOSE_FAILED", &error);
        }
        if expected.is_some() {
            result?;
            return Err("图片已写入，未能确认剪贴板关闭。请先检查粘贴结果".into());
        }
        return Err(error);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_formats_preserve_row_order_and_color() {
        // Distinct corners also catch left/right reversal and red/blue swaps.
        let image = RgbaImage::from_raw(
            2,
            2,
            vec![255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 1, 2, 3, 255],
        )
        .unwrap();
        let png = encode_png(&image).unwrap();
        assert_eq!(image::load_from_memory(&png).unwrap().to_rgba8(), image);

        let mut dib = [0; 40 + 16];
        write_dib(&image, &mut dib);
        assert_eq!(&dib[0..4], &40u32.to_le_bytes());
        assert_eq!(&dib[4..8], &2i32.to_le_bytes());
        assert_eq!(&dib[8..12], &2i32.to_le_bytes());
        assert_eq!(&dib[40..48], &[255, 0, 0, 255, 3, 2, 1, 255]);
        assert_eq!(&dib[48..56], &[0, 0, 255, 255, 0, 255, 0, 255]);
    }
}
