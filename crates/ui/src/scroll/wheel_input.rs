use gpui_kit::{Axis, Window};

const PIXELS_PER_LINE: f32 = 100.0 / 3.0;

fn line_distance(lines: f32, viewport: f32) -> f32 {
    let limit = viewport.max(0.0);
    (lines * PIXELS_PER_LINE).clamp(-limit, limit)
}

#[cfg(not(windows))]
pub(super) fn install(_: &Window) {}

#[cfg(not(windows))]
pub(super) fn raw_delta(_: &Window) -> Option<(Axis, f32)> {
    None
}

#[cfg(not(windows))]
pub(super) fn distance(_: &Window, lines: f32, _: Axis, _: Axis, viewport: f32) -> f32 {
    line_distance(lines, viewport)
}

#[cfg(windows)]
pub(super) use native::{distance, install, raw_delta};

#[cfg(windows)]
mod native {
    use super::{Axis, Window, line_distance};
    use gpui_kit::Along;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::cell::Cell;
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        UI::{
            Input::KeyboardAndMouse::{GetKeyState, VK_SHIFT},
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::{
                SPI_GETWHEELSCROLLCHARS, SPI_GETWHEELSCROLLLINES, SystemParametersInfoW,
                WHEEL_DELTA, WM_MOUSEHWHEEL, WM_MOUSEWHEEL, WM_NCDESTROY,
            },
        },
    };

    const WHEEL_PAGESCROLL: u32 = u32::MAX;
    const SUBCLASS_ID: usize = 0x4c505753;

    #[derive(Clone, Copy)]
    struct WheelMessage {
        hwnd: HWND,
        physical_axis: Axis,
        target_axis: Axis,
        ticks: f32,
    }

    thread_local! {
        // GPUI dispatches ScrollEvent synchronously from its window procedure. Preserve the
        // native delta only until that call returns, including across nested window messages.
        static CURRENT: Cell<Option<WheelMessage>> = const { Cell::new(None) };
    }

    fn hwnd(window: &Window) -> Option<HWND> {
        let RawWindowHandle::Win32(native) = HasWindowHandle::window_handle(window).ok()?.as_raw()
        else {
            return None;
        };
        Some(native.hwnd.get() as HWND)
    }

    pub(crate) fn install(window: &Window) {
        if let Some(hwnd) = hwnd(window) {
            unsafe { SetWindowSubclass(hwnd, Some(wheel_proc), SUBCLASS_ID, 0) };
        }
    }

    unsafe extern "system" fn wheel_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        subclass_id: usize,
        _: usize,
    ) -> LRESULT {
        if msg == WM_NCDESTROY {
            unsafe { RemoveWindowSubclass(hwnd, Some(wheel_proc), subclass_id) };
        }

        let wheel = match msg {
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                let ticks = f32::from((wparam >> 16) as i16) / WHEEL_DELTA as f32;
                let (physical_axis, ticks) = if msg == WM_MOUSEHWHEEL {
                    (Axis::Horizontal, -ticks)
                } else {
                    (Axis::Vertical, ticks)
                };
                // Chromium measures a vertical wheel in system lines (or pages) before
                // applying Shift to redirect that distance along the horizontal axis.
                let target_axis = if unsafe { GetKeyState(i32::from(VK_SHIFT)) } < 0 {
                    Axis::Horizontal
                } else {
                    physical_axis
                };
                Some(WheelMessage {
                    hwnd,
                    physical_axis,
                    target_axis,
                    ticks,
                })
            }
            _ => None,
        };

        let previous = CURRENT.replace(wheel);
        let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
        CURRENT.set(previous);
        result
    }

    fn current(window: &Window) -> Option<WheelMessage> {
        let wheel = CURRENT.get()?;
        (hwnd(window)? == wheel.hwnd).then_some(wheel)
    }

    pub(crate) fn raw_delta(window: &Window) -> Option<(Axis, f32)> {
        current(window).map(|wheel| (wheel.target_axis, wheel.ticks))
    }

    fn page_distance(window: &Window, axis: Axis, viewport: f32, delta: f32) -> f32 {
        if delta == 0.0 {
            return 0.0;
        }
        // Chromium normalizes each dispatched page update to its sign, even for partial
        // or multiple ticks. Its page step leaves one eighth of the visible extent in view.
        let window_extent = f32::from(window.viewport_size().along(axis));
        let step = (0.875 * viewport.min(window_extent)).max(1.0 / window.scale_factor());
        step.copysign(delta)
    }

    /// `lines` is GPUI's delta, which already includes the platform's cached lines per notch.
    /// Only the wheel procedure still has the original (possibly fractional) notch count.
    pub(crate) fn distance(
        window: &Window,
        lines: f32,
        axis: Axis,
        target_axis: Axis,
        viewport: f32,
    ) -> f32 {
        let wheel = current(window).filter(|wheel| wheel.target_axis == axis);
        let physical_axis = wheel.map_or(axis, |wheel| wheel.physical_axis);
        let action = match physical_axis {
            Axis::Vertical => SPI_GETWHEELSCROLLLINES,
            Axis::Horizontal => SPI_GETWHEELSCROLLCHARS,
        };
        let mut units = 0u32;
        let read = unsafe { SystemParametersInfoW(action, 0, (&raw mut units).cast(), 0) } != 0;
        if !read {
            return line_distance(lines, viewport);
        }
        if units == 0 {
            return 0.0;
        }

        let by_page = physical_axis == Axis::Vertical && units == WHEEL_PAGESCROLL;
        if let Some(wheel) = wheel {
            return if by_page {
                page_distance(window, target_axis, viewport, wheel.ticks)
            } else {
                line_distance(wheel.ticks * units as f32, viewport)
            };
        }

        // If the native message was unavailable, a page-mode delta from GPUI contains the
        // sentinel multiplied by the tick count. A synthetic ordinary Lines event does not.
        let smallest_page_delta = WHEEL_PAGESCROLL as f32 / WHEEL_DELTA as f32;
        if by_page && lines.abs() >= smallest_page_delta {
            page_distance(window, target_axis, viewport, lines)
        } else {
            line_distance(lines, viewport)
        }
    }
}
