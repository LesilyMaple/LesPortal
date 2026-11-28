mod long;
mod player;
mod record;
mod scroll;

pub use record::cancel;

use crate::{editor::Run, geometry::Area, native};
use gpui_kit::{component::ActiveTheme, prelude::*, *};
use std::rc::Rc;
use windows_sys::Win32::{
    Foundation::POINT,
    Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint},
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
    let bar = bar_bounds(region, monitor, monitors);
    if recording {
        record::open(region, bar, selected != region, run.clone(), cx)?;
    } else {
        long::open(region, bar, run.clone(), cx)?;
    }
    borders(region, monitors, recording, &run, cx)?;
    Ok(())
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

fn bar_bounds(r: Area, main: Area, screens: &[Area]) -> Area {
    let mut fallback = main;
    for m in std::iter::once(main).chain(screens.iter().copied().filter(|m| *m != main)) {
        let s = scale(m);
        let (w, h) = (((436. * s) as i32).min(m.w), ((164. * s) as i32).min(m.h));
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
    r: Area,
    bar: Area,
    run: &Run,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
) -> Result<Entity<V>, String> {
    let options = WindowOptions {
        show: false,
        focus: false,
        titlebar: None,
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    };
    let (handle, view) = gpui_kit::open_window(options, cx, build).map_err(|e| e.to_string())?;
    run.views.borrow_mut().push(handle);
    handle
        .update(cx, |_, w, _| {
            let hwnd = native::hwnd(w);
            native::popup(hwnd, bar, false)?;
            native::protect(hwnd);
            if bar.intersect(r).is_some() {
                let mut affinity = 0;
                if lesportal_ui::windows_build_number() < 19041
                    || unsafe { GetWindowDisplayAffinity(hwnd, &mut affinity) } == 0
                    || affinity != WDA_EXCLUDEFROMCAPTURE
                {
                    return Err("本机无法从画面排除控制条，请缩小选区以留出控制空间".to_owned());
                }
            }
            Ok(())
        })
        .map_err(|e| e.to_string())??;
    Ok(view)
}

struct Border(bool);
impl Render for Border {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let color = if self.0 {
            cx.theme().danger
        } else {
            cx.theme().success
        };
        div().size_full().bg(color)
    }
}

fn borders(
    r: Area,
    monitors: &[Area],
    recording: bool,
    run: &Run,
    cx: &mut App,
) -> Result<(), String> {
    let n = 2;
    for edge in [
        Area::new(r.x - n, r.y - n, r.w + 2 * n, n),
        Area::new(r.x - n, r.bottom(), r.w + 2 * n, n),
        Area::new(r.x - n, r.y, n, r.h),
        Area::new(r.right(), r.y, n, r.h),
    ]
    .into_iter()
    .flat_map(|edge| monitors.iter().filter_map(move |m| edge.intersect(*m)))
    {
        let (handle, _) = gpui_kit::open_window(
            WindowOptions {
                show: false,
                focus: false,
                titlebar: None,
                is_resizable: false,
                is_minimizable: false,
                ..Default::default()
            },
            cx,
            |_, cx| cx.new(|_| Border(recording)),
        )
        .map_err(|e| e.to_string())?;
        run.views.borrow_mut().push(handle);
        handle
            .update(cx, |_, w, _| {
                let hwnd = native::hwnd(w);
                unsafe {
                    let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
                    SetWindowLongW(
                        hwnd,
                        GWL_EXSTYLE,
                        (ex | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_LAYERED) as i32,
                    );
                }
                native::protect(hwnd);
                native::popup(hwnd, edge, false)
            })
            .map_err(|e| e.to_string())??;
    }
    native::flush();
    Ok(())
}
