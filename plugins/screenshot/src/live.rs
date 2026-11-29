mod frame;
mod long;
mod player;
mod record;
mod scroll;

pub use record::cancel;

use crate::{editor::Run, geometry::Area, native};
use gpui_kit::{component::ActiveTheme, *};
use std::{rc::Rc, sync::mpsc};
use windows_sys::Win32::{
    Foundation::POINT,
    Graphics::{
        Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute},
        Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint},
    },
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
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
    let surface = Surface {
        region,
        monitor,
        monitors,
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
    monitors: &'a [Area],
    recording: bool,
}

fn scale(m: Area) -> f32 {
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

impl Surface<'_> {
    fn bounds(&self, width: f32, height: f32) -> Area {
        let (r, main, screens) = (self.region, self.monitor, self.monitors);
        let mut fallback = main;
        for m in std::iter::once(main).chain(screens.iter().copied().filter(|m| *m != main)) {
            let s = scale(m);
            let (w, h) = (
                ((width * s).round() as i32).min(m.w),
                ((height * s).round() as i32).min(m.h),
            );
            let clamp = |x: i32, y: i32| {
                Area::new(
                    x.clamp(m.x, m.right() - w),
                    y.clamp(m.y, m.bottom() - h),
                    w,
                    h,
                )
            };
            let preferred = clamp(r.x, r.bottom() + 6);
            if m == main {
                fallback = preferred;
            }
            for a in [
                preferred,
                clamp(r.x, r.y - h - 6),
                clamp(r.right() + 6, r.y),
                clamp(r.x - w - 6, r.y),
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
        let (handle, _) = gpui_kit::open_window(options, cx, build).map_err(|e| e.to_string())?;
        run.views.borrow_mut().push(handle);
        handle
            .update(cx, |_, window, cx| {
                let hwnd = native::hwnd(window);
                // A hidden HWND does not receive WM_PAINT. Keep it visible to GPUI's
                // scheduler but invisible to the compositor until the first frame lands.
                let cloaked = cloak(hwnd, true);
                native::popup(hwnd, bar, false)?;
                native::protect(hwnd);
                if capture_bar.intersect(self.region).is_some() && !excluded_from_capture(hwnd) {
                    return Err("本机无法从画面排除控制条，请缩小选区以留出控制空间".to_owned());
                }
                let color = if self.recording {
                    cx.theme().danger
                } else {
                    cx.theme().success
                };
                frame::show(hwnd, self.region, self.monitors, color)?;
                let run = Rc::downgrade(run);
                window.on_next_frame(move |w, _| {
                    // Callbacks precede presentation. The next callback runs after
                    // this frame has drawn the bar at the target's physical size/DPI.
                    w.refresh();
                    w.on_next_frame(move |w, cx| {
                        let Some(run) = run.upgrade() else { return };
                        if run.ended.get() || !run.views.borrow().contains(&handle) {
                            return;
                        }
                        if run
                            .ticket
                            .cancelled
                            .load(std::sync::atomic::Ordering::Acquire)
                        {
                            run.finish(Ok(None), cx);
                            return;
                        }
                        if cloaked && !cloak(native::hwnd(w), false) {
                            run.finish(Err("无法显示采集控制条".into()), cx);
                            return;
                        }
                        native::flush();
                        let _ = presented.send(());
                    });
                });
                window.refresh();
                Ok(())
            })
            .map_err(|e| e.to_string())??;
        Ok(ready)
    }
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
