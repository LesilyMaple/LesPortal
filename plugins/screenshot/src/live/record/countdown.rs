//! Click-through countdown at the center of the selected physical rectangle.
use crate::{geometry::Area, native};
use lesportal_ui::design;
use std::ptr::null_mut;
use windows_sys::Win32::{
    Foundation::{HWND, POINT},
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
        let surface =
            design::countdown_surface(second, self.scale, self.region.w.min(self.region.h))?;
        let side = surface.side();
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
