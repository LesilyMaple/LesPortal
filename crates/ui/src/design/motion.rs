//! Shared motion for Kit views and native passive hints.
use super::{
    CARD_PADDING, GROUP_GAP, OpacityToken, SCROLL_GUTTER, SpacingToken, TYPE_DIALOG_TAB,
    TypographyToken,
};
use gpui_kit::{
    App, Div, ElementId, ParentElement, SharedString, Styled, Window,
    base::motion::{Easing, Presence, Transition},
    component::{ActiveTheme, button::Button, tab::Tab},
    div,
};
use std::time::Duration;

/// A native popup has no GPUI frame clock. Sample the Kit curves by elapsed
/// time and wake only at transition boundaries while the message is still.
#[cfg(windows)]
#[derive(Clone, Copy)]
pub(crate) struct HintMotion {
    enter: Duration,
    exit: Duration,
    interval: Duration,
    duration: Duration,
    from: f32,
}

#[cfg(windows)]
impl HintMotion {
    pub(crate) fn new(
        cx: &mut App,
        display: gpui_kit::DisplayId,
        duration: Duration,
        from: f32,
    ) -> Self {
        gpui_kit::base::apply_system_reduce_motion(cx);
        let interval = cx
            .find_display(display)
            .and_then(|screen| screen.refresh_interval())
            .filter(|interval| !interval.is_zero())
            .unwrap_or(Duration::from_secs_f64(1. / 60.));
        let expand = if cx.reduce_motion() {
            Duration::ZERO
        } else {
            cx.theme().motion_tokens().duration_fast.min(duration / 2)
        };
        Self {
            enter: if from < 1. { expand } else { Duration::ZERO },
            exit: expand * 2 / 3,
            interval,
            duration,
            from,
        }
    }

    pub(crate) fn animated(&self) -> bool {
        !self.enter.is_zero() || !self.exit.is_zero()
    }

    pub(crate) fn resting_until(&self) -> Duration {
        self.duration - self.exit
    }

    /// Anchor every frame to the start, skipping missed ticks rather than
    /// carrying scheduler and upload delays into subsequent frames.
    pub(crate) fn sample(&self, elapsed: Duration) -> (f32, Duration) {
        let frame = self.interval * ((elapsed.as_nanos() / self.interval.as_nanos()) as u32 + 1);
        let fade = self.resting_until();
        if elapsed < self.enter {
            // The standard fly-in curve front-loads most of its travel. Scale
            // more gradually so the expansion remains visible around the center.
            let t = gpui_kit::base::Easing::EaseOut.sample(elapsed.div_duration_f32(self.enter));
            let progress = self.from + (1. - self.from) * t;
            return (super::runtime::progress(progress), frame.min(self.enter));
        }
        if elapsed < fade || self.exit.is_zero() {
            return (1., fade);
        }
        let t = gpui_kit::base::Easing::EaseIn.sample((elapsed - fade).div_duration_f32(self.exit));
        (super::runtime::progress(1. - t), frame.min(self.duration))
    }
}

pub enum PanelEntrance {
    Commands,
    Actions,
    Preview(PanelFade),
}

/// Only shared motion samples can supply a panel's opacity.
#[derive(Clone, Copy)]
pub struct PanelFade {
    progress: f32,
}

impl PanelEntrance {
    pub fn reveal<T: Styled>(self, value: T, window: &mut Window, cx: &mut App) -> T {
        let sample = match self {
            Self::Commands => Self::panel("show-commands", 160, window, cx),
            Self::Actions => Self::panel("show-command-actions", 120, window, cx),
            Self::Preview(layer) => layer,
        };
        value.opacity(OpacityToken::panel(sample.progress).value())
    }

    fn panel(key: &'static str, millis: u64, window: &mut Window, cx: &mut App) -> PanelFade {
        let sample = Presence::new(key, true)
            .transition(Transition::new(Duration::from_millis(millis)))
            .sample(window, cx);
        PanelFade {
            progress: 0.72 + 0.28 * sample.progress,
        }
    }
}

/// The shell owns visibility. Replacing its contents must never restart the
/// entrance, fade the background twice or change the size of the pointer bridge.
#[derive(Clone, Copy)]
pub struct PreviewMotion {
    shell: PanelFade,
    mix: f32,
    entering: bool,
}

impl PreviewMotion {
    /// Keep the shell id stable and supply a fresh content id only when swapping.
    /// An absent shell has finished fading and can release its images.
    pub fn sample(
        shell: ElementId,
        swap: Option<ElementId>,
        present: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Self> {
        let transition = if present {
            Transition::new(Duration::from_millis(140)).easing(Easing::CubicBezier {
                x1: 0.215,
                y1: 0.61,
                x2: 0.355,
                y2: 1.,
            })
        } else {
            Transition::new(Duration::from_millis(80)).easing(Easing::EaseIn)
        };
        let sample = Presence::new(shell, present)
            .transition(transition)
            .sample(window, cx);
        if !sample.should_render() {
            return None;
        }
        let mix = swap.map_or(1., |id| {
            Presence::new(id, true)
                .transition(Transition::new(Duration::from_millis(100)).easing(Easing::Linear))
                .sample(window, cx)
                .progress
        });
        Some(Self {
            shell: PanelFade {
                progress: sample.progress,
            },
            mix,
            entering: present,
        })
    }

    pub fn shell(self) -> PanelEntrance {
        PanelEntrance::Preview(self.shell)
    }

    pub fn incoming(self) -> PanelEntrance {
        PanelEntrance::Preview(PanelFade { progress: self.mix })
    }

    pub fn outgoing(self) -> PanelEntrance {
        PanelEntrance::Preview(PanelFade {
            progress: 1. - self.mix,
        })
    }

    pub fn follow(self) -> f32 {
        Easing::EaseOut.sample(self.mix)
    }

    pub fn zoom(self) -> DialogZoom {
        if self.entering {
            DialogZoom(Some(0.97 + 0.03 * self.shell.progress))
        } else {
            DialogZoom::FULL
        }
    }
}

/// A dialog measures its final size before its content becomes visible.
/// The shell and its contents must use the same sample.
#[derive(Clone, Copy)]
pub struct DialogReveal {
    progress: f32,
    elapsed_fraction: f32,
}

impl DialogReveal {
    /// Composited dialogs always use the resting layout, even before first paint.
    pub const COMPLETE: Self = Self {
        progress: 1.,
        elapsed_fraction: 1.,
    };

    pub fn sample(id: ElementId, window: &mut Window, cx: &mut App) -> Self {
        let duration = cx.theme().motion_tokens().duration_normal;
        // Sample one clock. A clip and a whole-dialog zoom have different
        // velocity profiles and must not apply one easing on top of the other.
        let elapsed = Presence::new(id, true)
            .transition(Transition::new(duration).easing(Easing::Linear))
            .sample(window, cx)
            .progress;
        let elapsed_fraction = super::runtime::progress(elapsed);
        Self {
            progress: 1. - (1. - elapsed_fraction).powi(3),
            elapsed_fraction,
        }
    }

    pub fn progress(self) -> f32 {
        self.progress
    }

    pub fn zoom(self) -> DialogZoom {
        let progress = Easing::EaseInOut.sample(self.elapsed_fraction);
        DialogZoom(Some(0.72 + 0.28 * super::runtime::progress(progress)))
    }

    pub fn reveal<T: Styled>(self, value: T) -> T {
        value.opacity(OpacityToken::dialog(self.progress).value())
    }
}

/// Opt-in zoom for dialog content that can lay out at every intermediate size.
/// Keep the window DPI, system text scale and other views untouched.
#[derive(Clone, Copy)]
pub struct DialogZoom(Option<f32>);

impl DialogZoom {
    /// Lay out at the resting size during a transparent measurement frame.
    pub const MEASURE: Self = Self(None);
    pub const FULL: Self = Self(Some(1.));

    pub fn measuring(self) -> bool {
        self.0.is_none()
    }

    pub fn factor(self) -> f32 {
        self.0.unwrap_or(1.)
    }

    pub fn text<T: Styled>(self, value: T, role: TypographyToken, text_scale: f32) -> T {
        super::text(value, role.dialog(self), text_scale)
    }

    pub fn group(self) -> Div {
        super::group().gap(SpacingToken::dialog(GROUP_GAP, self))
    }

    pub fn column(self) -> Div {
        self.group().p(SpacingToken::dialog(CARD_PADDING, self))
    }

    pub fn divided_group(self, cx: &App) -> Div {
        let gap = SpacingToken::dialog(GROUP_GAP, self);
        super::divided_group(cx).gap(gap).pt(gap)
    }

    pub fn form_row(self) -> Div {
        super::form_row().gap(SpacingToken::dialog(GROUP_GAP, self))
    }

    pub fn scroll_gutter<T: Styled>(self, value: T) -> T {
        value.pr(SpacingToken::dialog(SCROLL_GUTTER, self))
    }

    /// Kit's default medium button and underline tab share text-sm at 1.25
    /// leading. A measured button already includes its horizontal padding.
    pub fn button_label(self, button: Button, label: impl Into<SharedString>) -> Button {
        let label = label.into();
        if self.factor() == 1. {
            return button.label(label);
        }
        button.p_0().accessibility_label(label.clone()).child(
            self.text(div(), TYPE_DIALOG_TAB, 1.)
                .min_w_0()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(label),
        )
    }

    pub fn tab(self, label: impl Into<SharedString>) -> Tab {
        let label = label.into();
        if self.factor() == 1. {
            return super::tab(label, false);
        }
        // Kit fixes the underline tab's own text size and inter-tab gap.
        // Supply a scaled child and compensate for the unscaled gap.
        super::tab("", false)
            .aria_label(label.clone())
            .mr(SpacingToken::dialog(CARD_PADDING, self).pixels() - CARD_PADDING.pixels())
            .child(self.text(div(), TYPE_DIALOG_TAB, 1.).child(label))
    }
}
