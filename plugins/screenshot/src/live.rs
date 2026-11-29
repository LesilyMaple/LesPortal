mod frame;
mod long;
mod player;
mod record;
mod scroll;

pub use record::cancel;

use crate::{
    editor::Run,
    geometry::{Area, Pt},
    native,
};
use gpui_kit::*;
use std::{borrow::Cow, rc::Rc, sync::mpsc};
use windows_sys::Win32::{
    Foundation::POINT,
    Graphics::{
        Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute},
        Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint},
    },
    UI::{
        HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI},
        WindowsAndMessaging::*,
    },
};

pub fn open(
    id: &'static str,
    selected: Area,
    monitors: &[Area],
    run: Rc<Run>,
    cx: &mut App,
) -> Result<(), String> {
    let (monitor, clipped) = monitors
        .iter()
        .filter_map(|m| selected.intersect(*m).map(|r| (*m, r)))
        .max_by_key(|(_, r)| i64::from(r.w) * i64::from(r.h))
        .ok_or("选区未覆盖可用显示器")?;
    let recording = id == "录屏";
    let region = if recording {
        Area::new(clipped.x, clipped.y, clipped.w & !1, clipped.h & !1)
    } else {
        selected
    };
    if region.w < 32 || region.h < if recording { 32 } else { 64 } {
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
    if recording {
        record::open(&surface, selected != region, run, cx)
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
        build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
    ) -> Result<mpsc::Receiver<()>, String> {
        let (presented, ready) = mpsc::channel();
        let dpi = scale(bar);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(
                size(px(bar.w as f32 / dpi), px(bar.h as f32 / dpi)),
                cx,
            )),
            show: false,
            focus: false,
            titlebar: None,
            kind: WindowKind::PopUp,
            window_background: WindowBackgroundAppearance::Transparent,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        };
        let handle: AnyWindowHandle = cx
            .open_window(options, |window, cx| {
                let view = build(window, cx);
                cx.new(|cx| {
                    let mut root = gpui_kit::base::Root::new(view, window, cx);
                    root.style().background = Some(transparent_black().into());
                    root
                })
            })
            .map_err(|e| e.to_string())?
            .into();
        run.views.borrow_mut().push(handle);
        let hwnd = handle
            .update(cx, |_, w, _| native::hwnd(w))
            .map_err(|e| e.to_string())?;
        let (color, thickness) = if self.recording {
            (rgb(record::RECORDING_COLOR).into(), 2)
        } else {
            (
                rgb(0x43a047).into(),
                (2. * scale(self.monitor)).round().max(1.) as i32,
            )
        };
        let region = self.region;
        let monitors = self.monitors.to_vec();
        let run = run.clone();
        // SetWindowPos delivers WM_SIZE, WM_MOVE and potentially WM_DPICHANGED
        // synchronously. GPUI must be free to update the viewport and swap chain.
        cx.spawn(async move |cx| {
            if !cx.update(|cx| bar_active(&run, handle, cx)) {
                return;
            }
            let cloaked = cloak(hwnd, true);
            let placed = place_bar(hwnd, bar).and_then(|()| {
                native::protect(hwnd);
                if capture_bar.intersect(region).is_some() && !excluded_from_capture(hwnd) {
                    return Err("本机无法从画面排除控制条，请缩小选区以留出控制空间".into());
                }
                frame::show(hwnd, region, &monitors, color, thickness)
            });
            if let Err(e) = placed {
                cx.update(|cx| run.finish(Err(e), cx));
                return;
            }
            let _ = handle.update(cx, |_, w, cx| {
                w.bounds_changed(cx);
                w.on_next_frame(move |w, _| {
                    // Frame callbacks precede painting. Prime at the new DPI, reveal,
                    // and present again while exposed before starting the countdown.
                    w.refresh();
                    w.on_next_frame(move |w, cx| {
                        if !bar_active(&run, handle, cx) {
                            return;
                        }
                        if cloaked && !cloak(native::hwnd(w), false) {
                            run.finish(Err("无法显示采集控制条".into()), cx);
                            return;
                        }
                        w.refresh();
                        w.on_next_frame(move |_, cx| {
                            if bar_active(&run, handle, cx) {
                                native::flush();
                                let _ = presented.send(());
                            }
                        });
                    });
                });
            });
        })
        .detach();
        Ok(ready)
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
    let old_dpi = unsafe { GetDpiForWindow(hwnd) };
    let placed = native::popup(hwnd, bar, false);
    if placed.is_err() && unsafe { GetDpiForWindow(hwnd) } != old_dpi {
        // WM_DPICHANGED can apply its suggested rect inside the first SetWindowPos.
        return native::popup(hwnd, bar, false);
    }
    placed
}

fn cloak(hwnd: windows_sys::Win32::Foundation::HWND, enabled: bool) -> bool {
    let value = i32::from(enabled);
    unsafe { DwmSetWindowAttribute(hwnd, DWMWA_CLOAK as u32, (&raw const value).cast(), 4) >= 0 }
}

fn excluded_from_capture(hwnd: windows_sys::Win32::Foundation::HWND) -> bool {
    let mut affinity = 0;
    lesportal_ui::windows_build_number() >= 19041
        && unsafe { GetWindowDisplayAffinity(hwnd, &mut affinity) } != 0
        && affinity == WDA_EXCLUDEFROMCAPTURE
}
