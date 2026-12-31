//! The native wheel has its own message loop, separate from the GPUI frame clock.
use super::{Frame, MARKER_TIMER};
use gpui_kit::base::Easing;
use std::time::{Duration, Instant};
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::*};

const DURATION: Duration = Duration::from_millis(120);
const EXPAND: Easing = Easing::CubicBezier {
    x1: 0.2,
    y1: 0.,
    x2: 0.,
    y2: 1.,
};

pub(super) struct MarkerMotion {
    enabled: bool,
    slot: Option<u8>,
    started: Option<Instant>,
}

impl Default for MarkerMotion {
    fn default() -> Self {
        Self {
            enabled: animations_enabled(),
            slot: None,
            started: None,
        }
    }
}

impl MarkerMotion {
    pub(super) fn update_preference(&mut self) {
        self.enabled = animations_enabled();
    }

    pub(super) fn running(&self) -> bool {
        self.started.is_some()
    }

    pub(super) fn reset(&mut self, hwnd: HWND) {
        self.slot = None;
        self.stop(hwnd);
    }

    fn stop(&mut self, hwnd: HWND) {
        if self.started.take().is_some() {
            unsafe { KillTimer(hwnd, MARKER_TIMER) };
        }
    }

    pub(super) fn sample(&mut self, hwnd: HWND, frame: &Frame) -> Option<(u8, f32)> {
        let Some((slot, true)) = frame.selected_sector() else {
            self.reset(hwnd);
            return None;
        };
        // In-disk arcs track the pointer directly. Only the center preview
        // uses the timed entrance animation.
        if slot < 16 {
            self.reset(hwnd);
            let progress = frame.hover.progress;
            return (progress != 0).then_some((slot, f32::from(progress) / f32::from(u8::MAX)));
        }
        // Repaint the same slot without restarting, even after the timer stops.
        if self.slot != Some(slot) {
            self.reset(hwnd);
            self.slot = Some(slot);
            if self.enabled && unsafe { SetTimer(hwnd, MARKER_TIMER, 16, None) } != 0 {
                self.started = Some(Instant::now());
            }
        }
        if self.enabled
            && let Some(started) = self.started
        {
            let elapsed = started.elapsed();
            if elapsed < DURATION {
                return Some((slot, EXPAND.sample(elapsed.div_duration_f32(DURATION))));
            }
        }
        self.stop(hwnd);
        Some((slot, 1.))
    }
}

// Use the same Windows setting as GPUI Kit. Without a preference, show the final arc.
fn animations_enabled() -> bool {
    let mut enabled = 0i32;
    unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut enabled).cast(), 0) != 0
            && enabled != 0
    }
}
