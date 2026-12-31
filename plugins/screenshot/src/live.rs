mod frame;
mod long;
mod player;
mod record;
mod scroll;

pub use record::cancel;

use crate::{
    editor::{Run, popup},
    geometry::{Area, Pt},
    native,
};
use gpui_kit::*;
use lesportal_ui::design;
use std::{borrow::Cow, rc::Rc, sync::mpsc};
use windows_sys::Win32::{
    Foundation::POINT,
    Graphics::{
        Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute},
        Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint},
    },
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        WindowsAndMessaging::*,
    },
};

pub fn open(
    tool: Option<crate::media::Ffmpeg>,
    selected: Area,
    monitors: &[Area],
    displays: &[crate::media::RecordingDisplay],
    run: Rc<Run>,
    cx: &mut App,
) -> Result<(), String> {
    let (monitor, clipped) = monitors
        .iter()
        .filter_map(|m| selected.intersect(*m).map(|r| (*m, r)))
        .max_by_key(|(_, r)| i64::from(r.w) * i64::from(r.h))
        .ok_or("选区未覆盖可用显示器")?;
    let recording = tool.is_some();
    let region = if recording {
        Area::new(clipped.x, clipped.y, clipped.w & !1, clipped.h & !1)
    } else {
        selected
    };
    if (recording && (region.w < 8 || region.h < 8))
        || (!recording && (region.w < 32 || region.h < 64))
    {
        return Err("选区过小，请扩大选区后重试".into());
    }
    let monitor = if recording {
        monitor
    } else {
        let center = Pt::new(region.x + region.w / 2, region.y + region.h / 2);
        monitors
            .iter()
            .copied()
            .find(|m| m.has(center))
            .unwrap_or(monitor)
    };
    let surface = Surface {
        region,
        monitor,
        monitors: Cow::Borrowed(monitors),
        recording,
    };
    if let Some(tool) = tool {
        let display = displays.iter().find(|d| d.bounds == monitor).cloned();
        record::open(&surface, display, tool, run, cx)
    } else {
        long::open(&surface, run, cx)
    }
}

pub(super) struct Surface<'a> {
    region: Area,
    monitor: Area,
    monitors: Cow<'a, [Area]>,
    recording: bool,
}

pub(crate) fn scale(m: Area) -> f32 {
    let monitor = unsafe {
        MonitorFromPoint(
            POINT {
                x: m.x + m.w / 2,
                y: m.y + m.h / 2,
            },
            MONITOR_DEFAULTTONEAREST,
        )
    };
    let (mut x, mut y) = (96, 96);
    if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) } < 0 {
        return 1.;
    }
    x as f32 / 96.
}

pub(crate) fn work_area(m: Area) -> Area {
    let monitor = unsafe {
        MonitorFromPoint(
            POINT {
                x: m.x + m.w / 2,
                y: m.y + m.h / 2,
            },
            MONITOR_DEFAULTTONEAREST,
        )
    };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(monitor, &mut info) } != 0 {
        let r = info.rcWork;
        if let Some(work) =
            m.intersect(Area::new(r.left, r.top, r.right - r.left, r.bottom - r.top))
        {
            return work;
        }
    }
    m
}

impl Surface<'_> {
    fn owned(&self) -> Surface<'static> {
        Surface {
            region: self.region,
            monitor: self.monitor,
            monitors: Cow::Owned(self.monitors.to_vec()),
            recording: self.recording,
        }
    }

    fn bounds(&self, width: f32, height: f32) -> Area {
        let (r, main, screens) = (self.region, self.monitor, self.monitors.as_ref());
        let mut fallback = main;
        for m in std::iter::once(main).chain(screens.iter().copied().filter(|m| *m != main)) {
            let s = scale(m);
            let work = work_area(m);
            let gap = (8. * s).round() as i32;
            let (w, h) = (
                ((width * s).ceil() as i32).min(work.w),
                ((height * s).round() as i32).min(work.h),
            );
            let clamp = |x: i32, y: i32| {
                Area::new(
                    x.clamp(work.x, work.right() - w),
                    y.clamp(work.y, work.bottom() - h),
                    w,
                    h,
                )
            };
            let below = clamp(r.x, r.bottom() + gap);
            let above = clamp(r.x, r.y - h - gap);
            let preferred = if r.bottom() + gap + h > work.bottom() {
                above
            } else {
                below
            };
            if m == main {
                fallback = preferred;
            }
            for a in [
                preferred,
                if preferred == below { above } else { below },
                clamp(r.right() + gap, r.y),
                clamp(r.x - w - gap, r.y),
            ] {
                if a.intersect(r).is_none() {
                    return a;
                }
            }
        }
        fallback
    }

    fn popup<V: Render>(
        &self,
        bar: Area,
        capture_bar: Area,
        run: &Rc<Run>,
        cx: &mut App,
        build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
    ) -> mpsc::Receiver<()> {
        let (presented, ready) = mpsc::channel();
        let options = WindowOptions {
            kind: WindowKind::PopUp,
            window_background: WindowBackgroundAppearance::Transparent,
            ..popup::options(bar)
        };
        let opening = cx.open_window(options, move |window, cx| {
            let view = build(window, cx);
            cx.new(|cx| design::media::overlay_root(gpui_kit::base::Root::new(view, window, cx)))
        });
        let recording = self.recording;
        let thickness = design::capture_outline_width(scale(self.monitor));
        let region = self.region;
        let monitors = self.monitors.to_vec();
        let run = run.clone();
        // SetWindowPos delivers WM_SIZE, WM_MOVE and potentially WM_DPICHANGED
        // synchronously. GPUI must be free to update the viewport and swap chain.
        cx.spawn(async move |cx| {
            let handle: AnyWindowHandle = match opening.await {
                Ok(window) => window.into(),
                Err(e) => {
                    cx.update(|cx| run.finish(Err(e.to_string()), cx));
                    return;
                }
            };
            if run.ended.get() {
                let _ = handle.update(cx, |_, w, _| w.remove_window());
                return;
            }
            run.views.borrow_mut().push(handle);
            if !cx.update(|cx| bar_active(&run, handle, cx)) {
                return;
            }
            let hwnd = match handle.update(cx, |_, w, _| native::hwnd(w)) {
                Ok(hwnd) => hwnd,
                Err(e) => {
                    cx.update(|cx| run.finish(Err(e.to_string()), cx));
                    return;
                }
            };
            let result: Result<(), String> = async {
                let staged = popup::Staged::place(&run, handle, hwnd, bar, cx)?;
                native::protect(hwnd);
                if capture_bar.intersect(region).is_some() && !excluded_from_capture(hwnd) {
                    return Err("本机无法从画面排除控制条，请缩小选区以留出控制空间".into());
                }
                let windows = [(handle, hwnd)];
                popup::paint(&run, &windows, cx).await?;
                staged.show(&run, cx)?;
                // The outline has its own top-level HWNDs, outside the bar's mask.
                if !recording {
                    frame::show(
                        hwnd,
                        region,
                        &monitors,
                        design::CaptureOutline::Scrolling,
                        thickness,
                    )?;
                }
                // Present once more while exposed before capture or countdown.
                popup::paint(&run, &windows, cx).await
            }
            .await;
            if !cx.update(|cx| bar_active(&run, handle, cx)) {
                return;
            }
            if let Err(e) = result {
                cx.update(|cx| run.finish(Err(e), cx));
                return;
            }
            native::flush();
            let _ = presented.send(());
        })
        .detach();
        ready
    }
}

fn bar_active(run: &Run, handle: AnyWindowHandle, cx: &mut App) -> bool {
    if run.ended.get() || !run.views.borrow().contains(&handle) {
        return false;
    }
    if run
        .ticket
        .cancelled
        .load(std::sync::atomic::Ordering::Acquire)
    {
        run.finish(Ok(None), cx);
        return false;
    }
    true
}

fn place_bar(hwnd: windows_sys::Win32::Foundation::HWND, bar: Area) -> Result<(), String> {
    native::popup(hwnd, bar, false)
}

pub(crate) fn cloak(hwnd: windows_sys::Win32::Foundation::HWND, enabled: bool) -> bool {
    let value = i32::from(enabled);
    unsafe { DwmSetWindowAttribute(hwnd, DWMWA_CLOAK as u32, (&raw const value).cast(), 4) >= 0 }
}

fn excluded_from_capture(hwnd: windows_sys::Win32::Foundation::HWND) -> bool {
    let mut affinity = 0;
    lesportal_ui::windows_build_number() >= 19041
        && unsafe { GetWindowDisplayAffinity(hwnd, &mut affinity) } != 0
        && affinity == WDA_EXCLUDEFROMCAPTURE
}
