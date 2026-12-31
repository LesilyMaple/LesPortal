//! A command palette opens on the pointer's display. While the user searches,
//! resize downwards from the existing header, including after a manual drag.
use super::*;
use gpui_kit::{Pixels, WindowBounds, WindowOptions, size};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow},
    UI::{
        HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI},
        WindowsAndMessaging::{
            GetWindowRect, IsIconic, IsZoomed, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos,
        },
    },
};

fn rows(count: usize) -> f32 {
    (count as f32).clamp(3., DEFAULT_ROWS)
}

fn list_height(header: Pixels, count: f32, scale: f32) -> Pixels {
    header + design::HAIRLINE.pixels() + design::LIST_INSET * 2. + result_row_height(scale) * count
}

pub(super) fn options(candidates: &[Candidate], start: &PaletteStart, cx: &App) -> WindowOptions {
    let display_id = crate::launch_display();
    let height = match start {
        PaletteStart::Edit(_) => DEFAULT_HEIGHT,
        PaletteStart::Normal => list_height(
            surface::HEADER_HEIGHT,
            rows(candidates.partition_point(|c| !c.use_query)),
            lesportal_ui::system_text_scale(),
        ),
    };
    // Create on the correct DPI first. Final work-area placement is applied
    // while the custom frame is still hidden, before the activation handshake.
    WindowOptions {
        show: false,
        focus: false,
        display_id,
        window_bounds: Some(WindowBounds::centered(
            display_id,
            size(DEFAULT_WIDTH, height),
            cx,
        )),
        window_min_size: Some(size(px(360.), px(180.))),
        ..Default::default()
    }
}

#[derive(Default)]
pub(super) struct Placement {
    search_rows: f32,
    requested: Option<Pixels>,
}

impl Palette {
    pub(super) fn target_height(&mut self, window: &Window, extra_height: Pixels) -> Pixels {
        if self.editor.is_some() || self.confirm.is_some() {
            return DEFAULT_HEIGHT;
        }
        let mut count = rows(self.visible.len());
        if !self.needle.is_empty() {
            // The first keystroke must also preserve the rows shown on the home screen.
            count = count.max(self.placement.search_rows);
        }
        self.placement.search_rows = count;
        let multiline = self.query.is_expanded();
        let text = design::DIALOG_TITLE_LINE_HEIGHT * self.text_scale;
        let input = if multiline {
            text * 3. + design::COMPACT_INSET.pixels()
        } else {
            text + design::FIELD_GAP.pixels()
        };
        let header = surface::HEADER_HEIGHT.max(input + design::panel_header_padding(window) * 2.);
        list_height(header, count, self.text_scale) + extra_height
    }

    pub(super) fn sync_height(
        &mut self,
        window: &mut Window,
        extra_height: Pixels,
        cx: &mut Context<Self>,
    ) {
        if self.layer.is_none() || self.handoff.is_some() {
            return;
        }
        let height = self.target_height(window, extra_height);
        if self.placement.requested.replace(height) == Some(height) {
            return;
        }
        let hwnd = lesportal_ui::foreground_window_handle(window) as usize;
        // WM_SIZE can reenter GPUI. Discard obsolete requests before leaving
        // the entity borrow and moving the native frame.
        cx.spawn_in(window, async move |view, cx| {
            if view
                .read_with(cx, |p, _| {
                    p.handoff.is_none() && p.placement.requested == Some(height)
                })
                .unwrap_or(false)
            {
                position(hwnd, height, false);
            }
        })
        .detach();
    }
}

pub(super) fn position(hwnd: usize, height: Pixels, opening: bool) {
    let hwnd = hwnd as HWND;
    let mut rect = RECT::default();
    if hwnd.is_null()
        || unsafe {
            IsIconic(hwnd) != 0 || IsZoomed(hwnd) != 0 || GetWindowRect(hwnd, &mut rect) == 0
        }
    {
        return;
    }
    let current = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let monitor = if opening {
        crate::launch_display().map_or(current, |id| u64::from(id) as _)
    } else {
        current
    };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as _,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        return;
    }
    let work = info.rcWork;
    let (width, room) = (work.right - work.left, work.bottom - work.top);
    let (mut dpi, mut dpi_y) = (0, 0);
    if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y) } < 0 {
        dpi = unsafe { GetDpiForWindow(hwnd) };
    }
    if dpi == 0 || width <= 0 || room <= 0 {
        return;
    }
    let physical = |value: Pixels| (f32::from(value) * dpi as f32 / 96.).ceil() as i32;
    let h = physical(height).min(room);
    let (x, y, w) = if opening {
        let w = physical(DEFAULT_WIDTH).min(width);
        let y = work.top + (room / 5).min((room - h) / 2);
        (work.left + (width - w) / 2, y, w)
    } else {
        (
            rect.left,
            rect.top.clamp(work.top, work.bottom - h),
            rect.right - rect.left,
        )
    };
    let matches = |r: RECT| (r.left, r.top, r.right, r.bottom) == (x, y, x + w, y + h);
    let apply = || unsafe {
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            x,
            y,
            w,
            h,
            SWP_NOACTIVATE | SWP_NOZORDER,
        )
    };
    if matches(rect) || apply() == 0 || monitor == current {
        return;
    }
    // When reusing the panel on another display, GPUI can synchronously
    // apply WM_DPICHANGED's suggested rectangle to our already-scaled size.
    if unsafe { GetWindowRect(hwnd, &mut rect) } != 0 && !matches(rect) {
        apply();
    }
}
