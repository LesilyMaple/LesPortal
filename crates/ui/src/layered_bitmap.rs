//! Top-down BGRA surfaces for per-pixel alpha composition on Win32.
use std::{mem::size_of, ptr::null_mut, slice};
use windows::{
    Win32::Foundation::E_INVALIDARG,
    core::{Error, Result},
};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, SIZE},
    Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
        CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP, HDC,
        HGDIOBJ, SelectObject,
    },
    UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow},
};

/// Owns a top-down 32-bit DIB and its memory DC on the creating thread.
pub struct LayeredBitmap {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut u32,
    size: SIZE,
    source_alpha: u8,
    len: usize,
}

impl LayeredBitmap {
    /// Allocate a transparent surface in physical pixels.
    pub fn new(side: i32) -> Result<Self> {
        Self::rectangular(side, side)
    }

    pub(crate) fn rectangular(width: i32, height: i32) -> Result<Self> {
        // The DIB byte size is a DWORD; the Rust slice size must also fit isize.
        let bytes = u32::try_from(width)
            .ok()
            .and_then(|w| w.checked_mul(u32::try_from(height).ok()?))
            .and_then(|pixels| pixels.checked_mul(size_of::<u32>() as u32))
            .filter(|&n| n > 0 && n as usize <= isize::MAX as usize)
            .ok_or_else(|| Error::from(E_INVALIDARG))?;
        let dc = unsafe { CreateCompatibleDC(null_mut()) };
        if dc.is_null() {
            return Err(Error::from_thread());
        }
        let mut image = Self {
            dc,
            bitmap: null_mut(),
            previous: null_mut(),
            bits: null_mut(),
            size: SIZE {
                cx: width,
                cy: height,
            },
            source_alpha: u8::MAX,
            len: bytes as usize / size_of::<u32>(),
        };
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: bytes,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = null_mut();
        image.bitmap =
            unsafe { CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0) };
        if image.bitmap.is_null() || bits.is_null() {
            return Err(Error::from_thread());
        }
        let previous = unsafe { SelectObject(dc, image.bitmap) };
        if previous.is_null() || previous as isize == -1 {
            return Err(Error::from_thread());
        }
        image.previous = previous;
        image.bits = bits.cast();
        unsafe { image.bits.write_bytes(0, image.len) };
        Ok(image)
    }

    pub fn side(&self) -> i32 {
        debug_assert_eq!(self.size.cx, self.size.cy);
        self.size.cx
    }

    pub(crate) fn size(&self) -> SIZE {
        self.size
    }

    /// Modulate the whole premultiplied surface without rasterizing it again.
    pub(crate) fn set_source_alpha(&mut self, alpha: u8) {
        self.source_alpha = alpha;
    }

    /// Borrow the memory DC for GDI calls. Keep its DIB selected, end all pixel
    /// borrows before drawing and flush the thread's GDI batch before accessing pixels.
    pub(crate) fn dc(&self) -> HDC {
        self.dc
    }

    /// Rows start at the top. For upload, store premultiplied 0xAARRGGBB.
    /// After drawing with GDI, call GdiFlush on the drawing thread before borrowing.
    pub fn pixels_mut(&mut self) -> &mut [u32] {
        unsafe { slice::from_raw_parts_mut(self.bits, self.len) }
    }

    /// Present the complete surface at a physical screen position.
    pub fn upload(&self, hwnd: HWND, dest: POINT) -> Result<()> {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: self.source_alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        if unsafe {
            UpdateLayeredWindow(
                hwnd,
                null_mut(),
                &dest,
                &self.size,
                self.dc,
                &POINT::default(),
                0,
                &blend,
                ULW_ALPHA,
            )
        } == 0
        {
            return Err(Error::from_thread());
        }
        Ok(())
    }
}

impl Drop for LayeredBitmap {
    fn drop(&mut self) {
        unsafe {
            if !self.previous.is_null() {
                SelectObject(self.dc, self.previous);
            }
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
            DeleteDC(self.dc);
        }
    }
}
