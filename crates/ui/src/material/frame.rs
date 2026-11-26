//! Keep the system resize styles, but include their invisible bands in the painted client area.
use super::FrameState;
use gpui_kit::{Pixels, Window};
use std::{cell::Cell, ptr::null_mut};
use windows::core::{Error, Result};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::{
        CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, HRGN, RGN_OR, SetRectRgn,
        SetWindowRgn,
    },
    UI::{
        HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
        Shell::{DefSubclassProc, GetWindowSubclass, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

const SUBCLASS: usize = 0x4c504652;

pub(crate) fn extend_client_frame(window: &Window, radius: Pixels) {
    let Some(hwnd) = super::window_hwnd(window) else {
        return;
    };
    let Some(binding) = super::ensure_binding(hwnd) else {
        return;
    };
    binding.corner_radius.set(f32::from(radius));
    let mut data = 0;
    unsafe {
        if GetWindowSubclass(hwnd, Some(frame_proc), SUBCLASS, &mut data) != 0 {
            return;
        }
        let recalc = RegisterWindowMessageW(windows_sys::w!("LesPortal.UI.RecalculateClientFrame"));
        if recalc == 0 || SetWindowSubclass(hwnd, Some(frame_proc), SUBCLASS, recalc as usize) == 0
        {
            return;
        }
        // WM_SIZE calls back into GPUI synchronously. Recalculate outside its window constructor.
        if PostMessageW(hwnd, recalc, 0, 0) == 0 {
            RemoveWindowSubclass(hwnd, Some(frame_proc), SUBCLASS);
        }
    }
}

/// The region belongs to the entire HWND, including the renderer clear color and system accent.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum WindowRegion {
    Unclipped,
    Rounded {
        width: i32,
        height: i32,
        diameter: i32,
    },
    Interior {
        width: i32,
        height: i32,
        radius: i32,
    },
    DiskInterior {
        radius: i32,
    },
    WorkArea {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    },
}

impl WindowRegion {
    pub(super) fn interior(width: i32, height: i32, dpi: u32, radius_dip: f32) -> Self {
        let radius = pixel_radius(width, height, dpi, radius_dip);
        if radius == 0 {
            Self::Unclipped
        } else {
            Self::Interior {
                width,
                height,
                radius,
            }
        }
    }

    pub(super) fn rounded(width: i32, height: i32, dpi: u32, radius: f32) -> Self {
        let diameter = (2.0 * radius * dpi as f32 / 96.0).round() as i32;
        let diameter = diameter.min(width).min(height);
        if diameter < 2 {
            Self::Unclipped
        } else {
            Self::Rounded {
                width,
                height,
                diameter,
            }
        }
    }

    pub(super) fn apply(self, hwnd: HWND, applied: &Cell<Option<Self>>) -> Result<()> {
        if applied.get() == Some(self) {
            return Ok(());
        }
        let region = match self {
            Self::Unclipped => null_mut(),
            Self::Rounded {
                width,
                height,
                diameter,
            } => unsafe {
                // GDI omits the last column and row of the round rectangle's outline.
                CreateRoundRectRgn(0, 0, width + 1, height + 1, diameter, diameter)
            },
            Self::Interior {
                width,
                height,
                radius,
            } => symmetric_region(width, height, radius, |y| corner_inset(radius, y))?,
            Self::DiskInterior { radius } => {
                let side = 2 * radius + 1;
                symmetric_region(side, side, radius + 1, |y| {
                    super::wheel_backdrop_inset(radius, y)
                })?
            }
            Self::WorkArea {
                left,
                top,
                right,
                bottom,
            } => unsafe { CreateRectRgn(left, top, right, bottom) },
        };
        if self != Self::Unclipped && region.is_null() {
            return Err(Error::from_thread());
        }
        // SetWindowRgn synchronously sends WM_WINDOWPOSCHANGED back through the host subclass.
        let previous = applied.replace(Some(self));
        if unsafe { SetWindowRgn(hwnd, region, IsWindowVisible(hwnd)) } == 0 {
            let error = Error::from_thread();
            applied.set(previous);
            if !region.is_null() {
                unsafe { DeleteObject(region) };
            }
            return Err(error);
        }
        // User32 owns the supplied HRGN after a successful call.
        Ok(())
    }
}

pub(super) fn pixel_radius(width: i32, height: i32, dpi: u32, radius_dip: f32) -> i32 {
    let radius = (f64::from(radius_dip) * f64::from(dpi) / 96.).round() as i32;
    radius.clamp(0, width.min(height).max(0) / 2)
}

/// First pixel whose entire square lies inside the arc, measured from the top-left corner.
pub(super) fn corner_inset(radius: i32, y: i32) -> i32 {
    if radius <= 0 || y >= radius {
        return 0;
    }
    let r = i64::from(radius);
    let dy = r - i64::from(y.max(0));
    radius - (r * r - dy * dy).isqrt() as i32
}

fn symmetric_region(
    width: i32,
    height: i32,
    rows: i32,
    inset: impl Fn(i32) -> i32,
) -> Result<HRGN> {
    // With an odd-sized disk the center row is supplied by the loop too.
    let region = unsafe { CreateRectRgn(0, rows, width, (height - rows).max(rows)) };
    if region.is_null() {
        return Err(Error::from_thread());
    }
    let band = unsafe { CreateRectRgn(0, 0, 0, 0) };
    if band.is_null() {
        let error = Error::from_thread();
        unsafe { DeleteObject(region) };
        return Err(error);
    }

    // Each band spans both symmetric ends. Wider inner bands overlap the narrower ones,
    // so consecutive rows with the same inset need only one union and no per-row allocation.
    let mut previous = None;
    for y in 0..rows {
        let left = inset(y);
        if left >= width - left || previous == Some(left) {
            continue;
        }
        previous = Some(left);
        if unsafe { SetRectRgn(band, left, y, width - left, height - y) } == 0
            || unsafe { CombineRgn(region, region, band, RGN_OR) } == 0
        {
            let error = Error::from_thread();
            unsafe {
                DeleteObject(band);
                DeleteObject(region);
            }
            return Err(error);
        }
    }
    unsafe { DeleteObject(band) };
    Ok(region)
}

pub(super) fn sync_host_region(hwnd: HWND, binding: &super::Binding) -> Result<()> {
    if unsafe { IsIconic(hwnd) } != 0 || unsafe { IsWindowVisible(hwnd) } == 0 {
        super::sync_corners(hwnd, binding, None);
        return Ok(());
    }
    if FrameState::of(hwnd) != FrameState::Restored {
        super::sync_corners(hwnd, binding, None);
        return WindowRegion::Unclipped.apply(hwnd, &binding.region);
    }
    let mut rect = RECT::default();
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 || unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
        let error = Error::from_thread();
        super::sync_corners(hwnd, binding, None);
        return Err(error);
    }
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    let radius_dip = binding.corner_radius.get();
    let radius = pixel_radius(width, height, dpi, radius_dip);
    let geometry = (radius > 0).then_some((rect, radius));
    if super::sync_corners(hwnd, binding, geometry) && radius > 0 {
        let interior = WindowRegion::interior(width, height, dpi, radius_dip);
        if interior.apply(hwnd, &binding.region).is_ok() {
            return Ok(());
        }
        super::sync_corners(hwnd, binding, None);
    }
    WindowRegion::rounded(width, height, dpi, radius_dip).apply(hwnd, &binding.region)
}

unsafe extern "system" fn frame_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    recalc: usize,
) -> LRESULT {
    match msg {
        msg if msg == recalc as u32 => {
            unsafe {
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            return 0;
        }
        WM_NCDESTROY => unsafe {
            RemoveWindowSubclass(hwnd, Some(frame_proc), id);
        },
        WM_NCCALCSIZE | WM_NCHITTEST => {
            let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;
            // GPUI clears WS_SYSMENU for fullscreen; maximized frames retain the platform's
            // work-area correction, including its DPI-dependent top inset.
            if style & WS_SYSMENU != 0 && style & (WS_MAXIMIZE | WS_MINIMIZE) == 0 {
                if msg == WM_NCCALCSIZE {
                    // Leaving the proposed window rectangle intact makes all four edges client.
                    return 0;
                }
                if style & WS_THICKFRAME != 0
                    && let Some(edge) = resize_edge(hwnd, l)
                {
                    return edge as LRESULT;
                }
            }
        }
        _ => {}
    }
    unsafe { DefSubclassProc(hwnd, msg, w, l) }
}

fn resize_edge(hwnd: HWND, position: LPARAM) -> Option<u32> {
    let mut rect = RECT::default();
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 || unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
        return None;
    }
    // WM_NCHITTEST packs signed screen coordinates, including monitors left of the primary.
    let x = position as i16 as i32;
    let y = (position >> 16) as i16 as i32;
    if x < rect.left || x >= rect.right || y < rect.top || y >= rect.bottom {
        return None;
    }
    let padding = unsafe { GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) };
    let side = padding + unsafe { GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) };
    let vertical = padding + unsafe { GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) };
    let left = x < rect.left + side;
    let right = x >= rect.right - side;
    let top = y < rect.top + vertical;
    let bottom = y >= rect.bottom - vertical;
    match (left, right, top, bottom) {
        (true, _, true, _) => Some(HTTOPLEFT),
        (_, true, true, _) => Some(HTTOPRIGHT),
        (true, _, _, true) => Some(HTBOTTOMLEFT),
        (_, true, _, true) => Some(HTBOTTOMRIGHT),
        (true, _, _, _) => Some(HTLEFT),
        (_, true, _, _) => Some(HTRIGHT),
        (_, _, true, _) => Some(HTTOP),
        (_, _, _, true) => Some(HTBOTTOM),
        _ => None,
    }
}
