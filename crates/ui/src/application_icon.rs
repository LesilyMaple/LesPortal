use crate::LayeredBitmap;
use gpui_kit::RenderImage;
use std::{mem::size_of, os::windows::ffi::OsStrExt, path::Path, ptr, sync::Arc};
use windows_sys::Win32::{
    Graphics::Gdi::GdiFlush,
    System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
    UI::{
        Shell::{SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW},
        WindowsAndMessaging::{DI_NORMAL, DestroyIcon, DrawIconEx, HICON},
    },
};

pub type IconError = (&'static str, Option<u32>);

/// Only the shell loader may turn a texture into an application icon.
#[derive(Clone)]
pub struct ApplicationIcon(Arc<RenderImage>);

impl ApplicationIcon {
    pub fn into_image(self) -> Arc<RenderImage> {
        self.0
    }
}

/// The shell may read icon resources from disk. Load once per executable on a worker.
pub fn load(path: &Path) -> Result<ApplicationIcon, IconError> {
    let image = load_pixels(path)?;
    Ok(ApplicationIcon(Arc::new(RenderImage::new(vec![
        image::Frame::new(image),
    ]))))
}

pub(crate) fn load_pixels(path: &Path) -> Result<image::RgbaImage, IconError> {
    let initialized = unsafe { CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32) };
    if initialized < 0 && initialized as u32 != 0x80010106 {
        return Err(("ICON_COM_INIT", Some(initialized as u32)));
    }
    let result = read_shell_icon(path);
    if initialized >= 0 {
        unsafe { CoUninitialize() };
    }
    result
}

fn read_shell_icon(path: &Path) -> Result<image::RgbaImage, IconError> {
    let path: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut info = SHFILEINFOW::default();
    let found = unsafe {
        SHGetFileInfoW(
            path.as_ptr(),
            0,
            &mut info,
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        )
    };
    if found == 0 || info.hIcon.is_null() {
        return Err(("ICON_LOOKUP", None));
    }
    let result = render_icon(info.hIcon);
    unsafe { DestroyIcon(info.hIcon) };
    result
}

fn render_icon(icon: HICON) -> Result<image::RgbaImage, IconError> {
    const SIDE: i32 = 32;
    let mut dib = LayeredBitmap::new(SIDE).map_err(|e| ("ICON_BITMAP", Some(e.code().0 as u32)))?;
    // Compositing on black and white recovers straight alpha for both modern
    // alpha icons and legacy icons whose transparency is stored in an AND mask.
    let mut draw = |background: u32| -> Result<Vec<u32>, IconError> {
        dib.pixels_mut().fill(background);
        let drawn = unsafe {
            DrawIconEx(
                dib.dc(),
                0,
                0,
                icon,
                SIDE,
                SIDE,
                0,
                ptr::null_mut(),
                DI_NORMAL,
            )
        };
        if drawn == 0 {
            return Err((
                "ICON_DRAW",
                std::io::Error::last_os_error()
                    .raw_os_error()
                    .map(|n| n as u32),
            ));
        }
        if unsafe { GdiFlush() } == 0 {
            return Err(("ICON_FLUSH", None));
        }
        Ok(dib.pixels_mut().to_vec())
    };
    let black = draw(0xff000000)?;
    let white = draw(0xffffffff)?;
    let mut pixels = Vec::with_capacity(black.len() * 4);
    for (black, white) in black.into_iter().zip(white) {
        let channels = black.to_le_bytes();
        let alpha = 255 - white.to_le_bytes()[0].saturating_sub(channels[0]);
        // GPUI's Windows sprite atlas accepts straight BGRA bytes.
        for &c in &channels[..3] {
            pixels.push(if alpha == 0 {
                0
            } else {
                (u16::from(c) * 255 / u16::from(alpha)).min(255) as u8
            });
        }
        pixels.push(alpha);
    }
    let image = image::RgbaImage::from_raw(SIDE as u32, SIDE as u32, pixels)
        .expect("one BGRA pixel per DIB pixel");
    Ok(image)
}
