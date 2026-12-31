//! Windows CF_DIB. Assemble the displayed frame on a worker without re-opening
//! a file which could have been replaced since it was previewed.
use gpui_kit::RenderImage;
use std::sync::Arc;
use windows_sys::Win32::{
    Foundation::{GlobalFree, HWND},
    Graphics::Gdi::{BI_RGB, BITMAPINFOHEADER},
    System::{DataExchange::*, Memory::*, Ole::CF_DIB},
};

pub fn sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

pub struct Bitmap(usize);

impl Drop for Bitmap {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                GlobalFree(self.0 as _);
            }
        }
    }
}

pub fn bitmap(width: u32, height: u32, tiles: Vec<(u32, u32, Arc<RenderImage>)>) -> Option<Bitmap> {
    let stride = width as usize * 4;
    let bytes = stride.checked_mul(height as usize)?;
    let header = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width.try_into().ok()?,
        biHeight: height.try_into().ok()?,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        biSizeImage: bytes.try_into().ok()?,
        ..Default::default()
    };
    // Own the entire HGLOBAL until SetClipboardData transfers ownership.
    unsafe {
        let handle = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, size_of_val(&header) + bytes);
        if handle.is_null() {
            return None;
        }
        let bitmap = Bitmap(handle as usize);
        let ptr = GlobalLock(handle);
        if ptr.is_null() {
            return None;
        }
        ptr.cast::<BITMAPINFOHEADER>().write(header);
        let dst = std::slice::from_raw_parts_mut(ptr.cast::<u8>().add(size_of_val(&header)), bytes);
        let valid = tiles.iter().all(|(x, y, tile)| {
            let Some(src) = tile.as_bytes(0) else {
                return false;
            };
            let size = tile.size(0);
            let row = size.width.0 as usize * 4;
            let rows = size.height.0 as usize;
            if row == 0
                || src.len() != row * rows
                || *x as usize * 4 + row > stride
                || *y as usize + rows > height as usize
            {
                return false;
            }
            // A positive DIB height stores rows from bottom to top. GPUI's
            // texture bytes already have the Windows BGRA component order.
            for (i, line) in src.chunks_exact(row).enumerate() {
                let offset = (height as usize - 1 - *y as usize - i) * stride + *x as usize * 4;
                dst[offset..offset + row].copy_from_slice(line);
            }
            true
        });
        GlobalUnlock(handle);
        valid.then_some(bitmap)
    }
}

impl Bitmap {
    pub fn publish(mut self, hwnd: u64, expected: u32) -> bool {
        unsafe {
            if OpenClipboard(hwnd as HWND) == 0 {
                return false;
            }
            let ok = sequence() == expected
                && EmptyClipboard() != 0
                && !SetClipboardData(CF_DIB as u32, self.0 as _).is_null();
            if ok {
                self.0 = 0
            }
            CloseClipboard();
            ok
        }
    }
}
