//! Prepare all capture windows at their final size before exposing any pixels.
use super::Run;
use crate::{
    geometry::{Area, Pt},
    live, native,
};
use gpui_kit::*;
use lesportal_ui::CapturePopupMask;
use std::{cell::Cell, rc::Rc, time::Duration};
use windows_sys::Win32::Foundation::HWND;

pub(crate) fn options(rect: Area) -> WindowOptions {
    let display = native::monitor_at(Pt::new(rect.x, rect.y));
    let scale = live::scale(display.map_or(rect, |(monitor, _)| monitor));
    let bounds = Bounds::new(
        point(px(rect.x as f32 / scale), px(rect.y as f32 / scale)),
        size(px(rect.w as f32 / scale), px(rect.h as f32 / scale)),
    );
    WindowOptions {
        display_id: display.map(|(_, id)| id),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        show: false,
        focus: false,
        titlebar: None,
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    }
}

enum Cover {
    Cloaked,
    Masked(CapturePopupMask),
}

pub(crate) struct Staged {
    handle: AnyWindowHandle,
    hwnd: HWND,
    cover: Cover,
}

impl Staged {
    pub(crate) fn place(
        run: &Run,
        handle: AnyWindowHandle,
        hwnd: HWND,
        rect: Area,
        cx: &mut AsyncApp,
    ) -> Result<Self, String> {
        check(run, handle, hwnd, cx)?;
        let cover = if live::cloak(hwnd, true) {
            Cover::Cloaked
        } else {
            // SAFETY: these are newly created, hidden GPUI capture windows
            // without a custom region. We are outside any GPUI update.
            let mask =
                unsafe { CapturePopupMask::install(hwnd) }.ok_or("无法在绘制前遮蔽截图窗口")?;
            Cover::Masked(mask)
        };
        // SetWindowPos can send synchronous DPI and size changes. Leave the
        // GPUI update first and keep even the legacy active window passive.
        native::popup(hwnd, rect, false)?;
        Ok(Self {
            handle,
            hwnd,
            cover,
        })
    }

    pub(crate) fn show(self, run: &Run, cx: &mut AsyncApp) -> Result<(), String> {
        check(run, self.handle, self.hwnd, cx)?;
        let shown = match self.cover {
            Cover::Cloaked => live::cloak(self.hwnd, false),
            // SAFETY: check verified the original handle and released GPUI.
            Cover::Masked(mask) => unsafe { mask.reveal() },
        };
        shown.then_some(()).ok_or_else(|| "无法显示截图窗口".into())
    }
}

pub(crate) async fn paint(
    run: &Run,
    windows: &[(AnyWindowHandle, HWND)],
    cx: &mut AsyncApp,
) -> Result<(), String> {
    let mut frames = Vec::with_capacity(windows.len());
    for &(handle, hwnd) in windows {
        check(run, handle, hwnd, cx)?;
        let frame = Rc::new(Cell::new(false));
        handle
            .update(cx, |_, w, cx| {
                w.bounds_changed(cx);
                let frame = frame.clone();
                w.on_next_frame(move |w, _| {
                    w.refresh();
                    frame.set(true);
                });
            })
            .map_err(|e| e.to_string())?;
        frames.push((handle, hwnd, frame));
    }

    // The GPUI callback runs BEFORE paint. Only inspect it once the synchronous
    // WM_PAINT has returned. An inactive window may defer a throttled frame.
    const RETRIES: usize = 6;
    for attempt in 0..=RETRIES {
        for (handle, hwnd, frame) in &frames {
            if !frame.get() {
                check(run, *handle, *hwnd, cx)?;
                native::redraw_popup(*hwnd)?;
            }
        }
        if frames.iter().all(|(_, _, frame)| frame.get()) {
            return Ok(());
        }
        if attempt < RETRIES {
            cx.background_executor()
                .timer(Duration::from_millis(16))
                .await;
        }
    }
    Err("截图窗口未能完成首帧绘制".into())
}

pub(crate) async fn reveal(
    run: &Run,
    popups: &[(AnyWindowHandle, HWND, Area)],
    activate: Option<HWND>,
    cx: &mut AsyncApp,
) -> Result<(), String> {
    let mut staged = Vec::with_capacity(popups.len());
    for &(handle, hwnd, rect) in popups {
        staged.push(Staged::place(run, handle, hwnd, rect, cx)?);
    }
    let windows: Vec<_> = staged.iter().map(|p| (p.handle, p.hwnd)).collect();
    paint(run, &windows, cx).await?;
    for popup in staged {
        let hwnd = popup.hwnd;
        popup.show(run, cx)?;
        if activate == Some(hwnd) {
            native::activate_popup(hwnd);
        }
    }
    native::flush();
    Ok(())
}

fn check(run: &Run, handle: AnyWindowHandle, hwnd: HWND, cx: &mut AsyncApp) -> Result<(), String> {
    if !run.owns_window(handle) || handle.update(cx, |_, w, _| native::hwnd(w)).ok() != Some(hwnd) {
        return Err("截图窗口已关闭".into());
    }
    Ok(())
}
