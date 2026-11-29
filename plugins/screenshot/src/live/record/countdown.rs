//! Click-through countdown at the center of the selected physical rectangle.
use crate::{geometry::Area, native};
use image::{GrayImage, imageops};
use lesportal_ui::LayeredBitmap;
use std::ptr::null_mut;
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::*,
    UI::WindowsAndMessaging::*,
};

pub(super) struct Countdown {
    hwnd: HWND,
    owner: HWND,
    region: Area,
    scale: f32,
}

impl Countdown {
    pub fn new(owner: HWND, region: Area, scale: f32) -> Result<Self, String> {
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW
                    | WS_EX_TOPMOST
                    | WS_EX_NOACTIVATE
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT,
                windows_sys::w!("STATIC"),
                null_mut(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                owner,
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        if hwnd.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        native::protect(hwnd);
        Ok(Self {
            hwnd,
            owner,
            region,
            scale,
        })
    }

    pub fn show(&self, second: u8) -> Result<(), String> {
        let side = ((152. * self.scale).ceil() as i32)
            .min(self.region.w)
            .min(self.region.h);
        let mut surface = LayeredBitmap::new(side).map_err(|e| e.to_string())?;
        let dc = surface.dc();
        let height = (120. * self.scale).round().min(side as f32 * 0.85).max(1.) as i32;
        let digit = u16::from(b'0' + second);
        let mut bounds = RECT {
            left: 0,
            top: 0,
            right: side,
            bottom: side,
        };
        unsafe {
            let font = CreateFontW(
                -height,
                0,
                0,
                0,
                FW_BOLD as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET.into(),
                0,
                0,
                ANTIALIASED_QUALITY.into(),
                0,
                windows_sys::w!("Segoe UI"),
            );
            if font.is_null() {
                return Err(std::io::Error::last_os_error().to_string());
            }
            let old = SelectObject(dc, font);
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, 0x00ffffff);
            let drawn = DrawTextW(
                dc,
                &digit,
                1,
                &mut bounds,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
            GdiFlush();
            SelectObject(dc, old);
            DeleteObject(font);
            if drawn == 0 {
                return Err("无法绘制录屏倒计时".into());
            }
        }
        let pixels = surface.pixels_mut();
        let mask = GrayImage::from_fn(side as u32, side as u32, |x, y| {
            image::Luma([pixels[y as usize * side as usize + x as usize] as u8])
        });
        let shadow = imageops::blur(&mask, 5. * self.scale);
        for ((pixel, &white), &black) in pixels.iter_mut().zip(mask.as_raw()).zip(shadow.as_raw()) {
            let value = u32::from(white);
            let alpha = value + u32::from(black) * (255 - value) / 255;
            *pixel = (alpha << 24) | value * 0x010101;
        }
        surface
            .upload(
                self.hwnd,
                POINT {
                    x: self.region.x + (self.region.w - side) / 2,
                    y: self.region.y + (self.region.h - side) / 2,
                },
            )
            .map_err(|e| e.to_string())?;
        unsafe {
            ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
        Ok(())
    }
}

impl Drop for Countdown {
    fn drop(&mut self) {
        unsafe {
            if GetWindow(self.hwnd, GW_OWNER) == self.owner {
                DestroyWindow(self.hwnd);
            }
        }
    }
}
