//! Per-pixel alpha for the four arcs outside the fully covered Win32 window region.
use crate::LayeredBitmap;
use gpui_kit::Rgba;
use std::{
    cell::Cell,
    ptr::{null, null_mut},
};
use windows::core::{Error, Result};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

pub(super) struct Corners {
    panes: Vec<Pane>,
    image: Option<(i32, [Rgba; 2])>,
    placement: Option<[i32; 4]>,
}

impl Corners {
    pub(super) fn new(host: HWND) -> Result<Self> {
        super::register_class()?;
        let mut panes = Vec::with_capacity(4);
        for _ in 0..4 {
            panes.push(Pane::new(host)?);
        }
        Ok(Self {
            panes,
            image: None,
            placement: None,
        })
    }

    pub(super) fn show(&mut self, rect: RECT, radius: i32, colors: [Rgba; 2]) -> Result<()> {
        let radius = radius
            .min(rect.right.saturating_sub(rect.left) / 2)
            .min(rect.bottom.saturating_sub(rect.top) / 2);
        if radius <= 0 {
            self.hide();
            return Ok(());
        }
        let placement = [rect.left, rect.top, rect.right, rect.bottom];
        let repaint = self.image != Some((radius, colors));
        if !repaint && self.placement == Some(placement) {
            return Ok(());
        }
        if let Err(error) = self.place(rect, radius, colors, repaint) {
            // An earlier pane may have accepted the new image or position already.
            self.image = None;
            self.hide();
            return Err(error);
        }
        self.image = Some((radius, colors));
        self.placement = Some(placement);
        Ok(())
    }

    fn place(&self, rect: RECT, radius: i32, colors: [Rgba; 2], repaint: bool) -> Result<()> {
        let mut image = if repaint {
            Some((LayeredBitmap::new(radius)?, coverage(radius)))
        } else {
            None
        };
        for (index, pane) in self.panes.iter().enumerate() {
            let right = index % 2 == 1;
            let bottom = index >= 2;
            let x = if right {
                rect.right - radius
            } else {
                rect.left
            };
            let y = if bottom {
                rect.bottom - radius
            } else {
                rect.top
            };
            let hwnd = pane.handle.get();
            if hwnd.is_null() {
                return Err(Error::from(windows::Win32::Foundation::E_HANDLE));
            }
            if let Some((bitmap, mask)) = &mut image {
                paint(bitmap, mask, colors[usize::from(bottom)], right, bottom);
                bitmap.upload(hwnd, POINT { x, y })?;
            } else if unsafe {
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    x,
                    y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER,
                )
            } == 0
            {
                return Err(Error::from_thread());
            }
        }
        if self.placement.is_none() {
            for pane in &self.panes {
                unsafe { ShowWindow(pane.handle.get(), SW_SHOWNOACTIVATE) };
            }
        }
        Ok(())
    }

    pub(super) fn hide(&mut self) {
        if self.placement.take().is_some() {
            for pane in &self.panes {
                let hwnd = pane.handle.get();
                if !hwnd.is_null() {
                    unsafe { ShowWindow(hwnd, SW_HIDE) };
                }
            }
        }
    }
}

struct Pane {
    // User32 can destroy an owned popup before Rust drops its owner's binding.
    handle: Box<Cell<HWND>>,
}

impl Pane {
    fn new(host: HWND) -> Result<Self> {
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                super::CLASS,
                null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                host,
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            )
        };
        if hwnd.is_null() {
            return Err(Error::from_thread());
        }
        let pane = Self {
            handle: Box::new(Cell::new(hwnd)),
        };
        let state = (&*pane.handle as *const Cell<HWND>) as usize;
        if unsafe { SetWindowSubclass(hwnd, Some(pane_proc), 1, state) } == 0 {
            return Err(Error::from_thread());
        }
        Ok(pane)
    }
}

unsafe extern "system" fn pane_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    state: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        unsafe {
            (*(state as *const Cell<HWND>)).set(null_mut());
            RemoveWindowSubclass(hwnd, Some(pane_proc), id);
        }
    }
    unsafe { DefSubclassProc(hwnd, msg, w, l) }
}

impl Drop for Pane {
    fn drop(&mut self) {
        let hwnd = self.handle.get();
        if !hwnd.is_null() {
            unsafe {
                RemoveWindowSubclass(hwnd, Some(pane_proc), 1);
                DestroyWindow(hwnd);
            }
        }
    }
}

fn coverage(radius: i32) -> Vec<u8> {
    let side = radius as usize;
    let mut mask = vec![0; side * side];
    let r = f64::from(radius);
    // Integrate the exact horizontal span of the quarter circle over each pixel.
    const SLICES: usize = 32;
    for y in 0..radius {
        let left: [f64; SLICES] = std::array::from_fn(|i| {
            let dy = r - (f64::from(y) + (i as f64 + 0.5) / SLICES as f64);
            r - (r * r - dy * dy).max(0.0).sqrt()
        });
        // The host and material HWNDs supply every pixel from the inset onwards.
        for x in 0..super::frame::corner_inset(radius, y) {
            let covered: f64 = left
                .iter()
                .map(|edge| (f64::from(x + 1) - edge).clamp(0.0, 1.0))
                .sum();
            mask[y as usize * side + x as usize] = (covered * 255.0 / SLICES as f64).round() as u8;
        }
    }
    mask
}

fn paint(image: &mut LayeredBitmap, mask: &[u8], color: Rgba, right: bool, bottom: bool) {
    let side = image.side() as usize;
    let pixels = image.pixels_mut();
    for (i, pixel) in pixels.iter_mut().enumerate() {
        let (x, y) = (i % side, i / side);
        let u = if right { side - 1 - x } else { x };
        let v = if bottom { side - 1 - y } else { y };
        let alpha = (f32::from(mask[v * side + u]) * color.a).round();
        *pixel = u32::from_le_bytes([
            (color.b * alpha).round() as u8,
            (color.g * alpha).round() as u8,
            (color.r * alpha).round() as u8,
            alpha as u8,
        ]);
    }
}
