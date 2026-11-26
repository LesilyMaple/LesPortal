use std::time::{Duration, Instant};

use gpui_kit::base::Easing;

const POSITION_EPSILON: f32 = 0.01;
const MIN_RETARGET_SECONDS: f32 = 0.01;
const X1: f32 = 0.42;
const X2: f32 = 0.58;

// With these y controls, y(s) = s. Kit's Bézier solver therefore returns the
// parameter s whose x matches the elapsed fraction, for both position and slope.
const TIME_TO_PARAMETER: Easing = Easing::CubicBezier {
    x1: X1,
    y1: 1.0 / 3.0,
    x2: X2,
    y2: 2.0 / 3.0,
};

/// A single axis of Chromium 158's mouse-wheel ScrollOffsetAnimationCurve.
/// The viewport supplies bounded targets in logical pixels and owns frame scheduling.
pub(super) struct WheelCurve {
    start: f32,
    target: f32,
    started_at: Instant,
    seconds: f32,
    y1: f32,
}

impl WheelCurve {
    pub(super) fn new(start: f32, target: f32, now: Instant, first_frame: Duration) -> Self {
        let distance = (target - start).abs();
        Self {
            start,
            target,
            started_at: now.checked_sub(first_frame).unwrap_or(now),
            seconds: if distance <= 0.1 {
                0.0
            } else {
                wheel_duration(distance)
            },
            y1: 0.0,
        }
    }

    pub(super) fn target(&self) -> f32 {
        self.target
    }

    pub(super) fn sample(&self, now: Instant) -> (f32, bool) {
        let (position, _, finished) = self.motion_at(now);
        (position, finished)
    }

    pub(super) fn retarget(&mut self, target: f32, now: Instant) {
        if (target - self.target).abs() < POSITION_EPSILON {
            self.target = target;
            return;
        }

        let (position, velocity, _) = self.motion_at(now);
        let remaining = target - position;
        let mut seconds = wheel_duration(remaining.abs());
        if velocity.abs() >= 0.01 && remaining.signum() == velocity.signum() {
            seconds = seconds.min(2.5 * remaining / velocity);
        }

        self.start = position;
        self.target = target;
        self.started_at = now;
        if remaining.abs() < POSITION_EPSILON || seconds < MIN_RETARGET_SECONDS {
            self.seconds = 0.0;
            self.y1 = 0.0;
        } else {
            self.seconds = seconds;
            // On reversal a negative slope lets the old velocity carry forward
            // briefly before the content moves back toward the new target.
            self.y1 = X1 * (velocity * seconds / remaining).clamp(-1000.0, 1000.0);
        }
    }

    fn motion_at(&self, now: Instant) -> (f32, f32, bool) {
        let elapsed = now.saturating_duration_since(self.started_at).as_secs_f32();
        if elapsed >= self.seconds {
            return (self.target, 0.0, true);
        }

        let s = TIME_TO_PARAMETER.sample(elapsed / self.seconds);
        let rest = 1.0 - s;
        let progress = 3.0 * rest * rest * s * self.y1 + 3.0 * rest * s * s + s * s * s;
        let distance = self.target - self.start;
        let position = self.start + distance * progress;
        let slope = bezier_derivative(s, self.y1, 1.0) / bezier_derivative(s, X1, X2);
        let velocity = slope * distance / self.seconds;
        (position, velocity, false)
    }
}

fn wheel_duration(distance: f32) -> f32 {
    // 200 ms through 120 px, falling linearly to 100 ms at 480 px.
    (14.0 - distance / 60.0).clamp(6.0, 12.0) / 60.0
}

fn bezier_derivative(s: f32, first_control: f32, second_control: f32) -> f32 {
    let rest = 1.0 - s;
    3.0 * (rest * rest * first_control
        + 2.0 * rest * s * (second_control - first_control)
        + s * s * (1.0 - second_control))
}
