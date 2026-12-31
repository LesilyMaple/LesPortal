//! A short, passive status message on the monitor containing a physical screen point.
use crate::{
    LayeredBitmap,
    design::{self, window_tokens},
};
use gpui_kit::{App, DisplayId, Pixels, Size, Task};
use std::{
    cell::Cell,
    io,
    ptr::null_mut,
    rc::Rc,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HWND, POINT},
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint},
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE,
            SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_SHOWWINDOW, SetWindowPos, WS_EX_LAYERED,
            WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
        },
    },
};

const VISIBLE_FOR: Duration = Duration::from_millis(1500);
const ATTENTION_FOR: Duration = Duration::from_secs(3);
const MIN_READABLE: Duration = Duration::from_secs(1);
type Completion = Box<dyn FnOnce(Result<(), HintError>)>;

fn presented(since: &Cell<Option<Instant>>) -> bool {
    since.get().is_some_and(|at| at.elapsed() >= MIN_READABLE)
}

/// A failed presentation can be logged separately from the action that already succeeded.
pub struct HintError {
    pub step: &'static str,
    pub system_code: Option<i32>,
}

impl HintError {
    fn last(step: &'static str) -> Self {
        Self {
            step,
            system_code: io::Error::last_os_error()
                .raw_os_error()
                .filter(|code| *code != 0),
        }
    }
}

struct HintWindow {
    hwnd: HWND,
    origin: POINT,
    progress: f32,
}

impl HintWindow {
    /// A new pin can raise its target above a reused hint. Restore the hint's
    /// position in the topmost band once per message, never on animation ticks.
    fn show(self) -> Result<Self, HintError> {
        let flags = SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW;
        if unsafe { SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags) } == 0 {
            return Err(HintError::last("show_window"));
        }
        Ok(self)
    }
}

impl Drop for HintWindow {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.hwnd);
        }
    }
}

#[derive(Default)]
pub struct TransientHint {
    window: Rc<Cell<Option<HintWindow>>>,
    readable_since: Rc<Cell<Option<Instant>>>,
    timer: Option<Task<()>>,
}

impl TransientHint {
    /// Retire synchronously before the compositor barrier for a screen capture.
    pub fn dismiss(&mut self, _cx: &mut App) {
        self.timer = None;
        self.window.take();
        self.readable_since.set(None);
    }

    /// A completed entrance is evidence of presentation, never of user acknowledgement.
    /// Check before dismissing for capture, which cancels the completion callback.
    pub fn attention_presented(&self) -> bool {
        presented(&self.readable_since)
    }

    /// Equivalent to `show`. Kept for callers that explicitly select the top edge.
    pub fn show_at_top(
        &mut self,
        point: [i32; 2],
        text: &'static str,
        cx: &mut App,
    ) -> Result<(), HintError> {
        self.show(point, text, cx)
    }

    /// Replace the message at the top center of the monitor's work area.
    /// The point is in virtual-screen pixels. Each message restarts the timeout.
    pub fn show(
        &mut self,
        point: [i32; 2],
        text: &'static str,
        cx: &mut App,
    ) -> Result<(), HintError> {
        self.show_inner(point, text, cx, None)
    }

    /// One passive action failure. Initial errors are returned synchronously.
    /// Normal retirement and failed entrances settle once through `complete`.
    /// Explicit replacement or dismissal is owned by the caller.
    pub fn show_attention(
        &mut self,
        point: [i32; 2],
        text: &'static str,
        cx: &mut App,
        complete: impl FnOnce(Result<(), HintError>) + 'static,
    ) -> Result<(), HintError> {
        self.show_inner(point, text, cx, Some(Box::new(complete)))
    }

    fn show_inner(
        &mut self,
        point: [i32; 2],
        text: &'static str,
        cx: &mut App,
        complete: Option<Completion>,
    ) -> Result<(), HintError> {
        self.timer = None;
        self.readable_since = Rc::default();
        let previous = self.window.take();
        let scale = crate::system_text_scale();
        let size = window_tokens::hint_size(text);
        let mut placement = Placement::at(point, text, scale, size, cx)?;
        let duration = if complete.is_some() || size.width > window_tokens::HINT_MIN_WIDTH {
            ATTENTION_FOR
        } else {
            VISIBLE_FOR
        };
        // Toggling again on the same screen updates the existing surface in place.
        // Even during exit, resume from its last visible frame rather than flashing.
        let previous = previous
            .filter(|w| w.origin.x == placement.origin.x && w.origin.y == placement.origin.y);
        let from = previous.as_ref().map_or(0., |w| w.progress);
        let motion = design::HintMotion::new(cx, placement.display, duration, from);
        let mut frames = if motion.animated() {
            design::HintFrames::capture(&mut placement.surface)
        } else {
            None
        };
        let (progress, mut next) = if let Some(frames) = &mut frames {
            let (progress, next) = motion.sample(Duration::ZERO);
            frames.render(progress);
            frames.write_to(&mut placement.surface, progress);
            (progress, next)
        } else {
            (1., duration)
        };
        let window = placement.reveal(previous, progress)?.show()?;
        // A late timeout must never destroy a replacement, even if Windows reused its HWND.
        self.window = Rc::new(Cell::new(Some(window)));
        let current = Rc::downgrade(&self.window);
        let start = Instant::now();
        let readable = self.readable_since.clone();
        if progress >= 1. {
            readable.set(Some(start));
        }
        self.timer = Some(cx.spawn(async move |cx| {
            let mut failure = None;
            loop {
                let executor = cx.background_executor();
                // No worker is occupied and no frames are generated while resting.
                if next == duration || next == motion.resting_until() {
                    executor.timer(next.saturating_sub(start.elapsed())).await;
                }
                if next == duration || start.elapsed() >= duration {
                    break;
                }
                let Some(mut buffers) = frames.take() else {
                    break;
                };
                let deadline = start + next;
                // Wait on the worker's high-resolution clock, not a coarse UI timer.
                // Awaiting one frame at a time also bounds the queue on a busy desktop.
                let (buffers, progress, wake) = executor
                    .spawn(async move {
                        let wait = deadline.saturating_duration_since(Instant::now());
                        if !wait.is_zero() {
                            std::thread::sleep(wait);
                        }
                        let (progress, wake) = motion.sample(start.elapsed().min(duration));
                        buffers.render(progress);
                        (buffers, progress, wake)
                    })
                    .await;
                let Some(active) = current.upgrade() else {
                    break;
                };
                let Some(window) = active.take() else { break };
                if start.elapsed() >= duration {
                    break;
                }
                next = wake;
                if window.progress == progress {
                    active.set(Some(window));
                    frames = Some(buffers);
                    continue;
                }
                let entering = progress > window.progress;
                buffers.write_to(&mut placement.surface, progress);
                match placement.reveal(Some(window), progress) {
                    Ok(window) => {
                        if progress >= 1. && readable.get().is_none() {
                            readable.set(Some(Instant::now()));
                        }
                        active.set(Some(window));
                    }
                    Err(_) => {
                        design::runtime::report_hint_frame_failure();
                        // Retry a failed entrance once as a static hint. A failed exit
                        // simply retires the window instead of leaving it translucent.
                        if !entering {
                            break;
                        }
                        buffers.write_to(&mut placement.surface, 1.);
                        match placement.reveal(None, 1.).and_then(HintWindow::show) {
                            Ok(window) => {
                                active.set(Some(window));
                                readable.set(Some(Instant::now()));
                            }
                            Err(error) => {
                                failure = Some(error);
                                break;
                            }
                        }
                        next = duration;
                    }
                }
                frames = Some(buffers);
            }
            if let Some(active) = current.upgrade() {
                active.take();
                if let Some(complete) = complete {
                    if presented(&readable) {
                        complete(Ok(()));
                    } else {
                        readable.set(None);
                        complete(Err(failure.unwrap_or(HintError {
                            step: "hint_no_readable_frame",
                            system_code: None,
                        })));
                    }
                }
            }
        }));
        Ok(())
    }
}

struct Placement {
    display: DisplayId,
    origin: POINT,
    surface: LayeredBitmap,
}

impl Placement {
    fn at(
        [x, y]: [i32; 2],
        text: &str,
        text_scale: f32,
        size: Size<Pixels>,
        cx: &App,
    ) -> Result<Self, HintError> {
        let monitor = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
            return Err(HintError::last("monitor_work_area"));
        }
        let (mut dpi_x, mut dpi_y) = (96, 96);
        let hr = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
        if hr < 0 {
            return Err(HintError {
                step: "monitor_dpi",
                system_code: Some(hr),
            });
        }
        let work = info.rcWork;
        let width = ((size.width.as_f32() * text_scale * dpi_x as f32 / 96.).round() as i32)
            .min(work.right - work.left);
        let height = ((size.height.as_f32() * text_scale * dpi_y as f32 / 96.).round() as i32)
            .min(work.bottom - work.top);
        let dpi_scale = dpi_y as f32 / 96.;
        let gap = (window_tokens::HINT_EDGE_GAP.as_f32() * dpi_scale).round() as i32;
        let gap = gap.min(work.bottom - work.top - height);
        let shadow = window_tokens::hint_shadow(cx, dpi_scale);
        let origin = POINT {
            x: work.left + (work.right - work.left - width) / 2 - shadow.margin,
            y: work.top + gap - shadow.margin,
        };
        let width = width + 2 * shadow.margin;
        let height = height + 2 * shadow.margin;
        let mut surface = LayeredBitmap::rectangular(width, height).map_err(|e| HintError {
            step: "hint_bitmap",
            system_code: Some(e.code().0),
        })?;
        if !design::paint_hint(&mut surface, text, dpi_scale, text_scale, &shadow, cx) {
            return Err(HintError {
                step: "hint_text",
                system_code: None,
            });
        }
        Ok(Self {
            display: DisplayId::from(monitor as usize as u64),
            origin,
            surface,
        })
    }

    fn reveal(
        &mut self,
        previous: Option<HintWindow>,
        progress: f32,
    ) -> Result<HintWindow, HintError> {
        let position = self.origin;
        let mut window = if let Some(window) = previous {
            window
        } else {
            let size = self.surface.size();
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT,
                    windows_sys::w!("STATIC"),
                    null_mut(),
                    WS_POPUP,
                    position.x,
                    position.y,
                    size.cx,
                    size.cy,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            if hwnd.is_null() {
                return Err(HintError::last("create_window"));
            }
            HintWindow {
                hwnd,
                origin: self.origin,
                progress,
            }
        };
        // Keep per-pixel alpha (including the shadow) and global alpha in one upload.
        self.surface
            .set_source_alpha((progress * 255.).round() as u8);
        self.surface
            .upload(window.hwnd, position)
            .map_err(|e| HintError {
                step: "hint_upload",
                system_code: Some(e.code().0),
            })?;
        window.progress = progress;
        Ok(window)
    }
}
