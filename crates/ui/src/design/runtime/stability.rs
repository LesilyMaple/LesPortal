//! Observe the same mounted control across real layouts. A retained subtree
//! may skip any number of frames. Never schedule work to obtain a sample.
use super::{Fault, last_system_scale, note};
use crate::design::{BODY, INDICATOR_ICON_SIZE, window_tokens};
use gpui_kit::{App, Bounds, Pixels, Size, Window, component::ActiveTheme};
use std::cell::Cell;

pub(crate) fn check_window_rem(window: &Window, cx: &App) {
    // Only the main window opts out of Kit's theme rem. Inspect the effective
    // value at the consumer, including when a retained draw skips the root.
    if crate::compact::is_main_window(window) {
        if window.rem_size() != BODY {
            note(Fault::MainRem);
        }
    } else if window.rem_size() != cx.theme().font_size {
        note(Fault::WindowRem);
    }
}

fn shifted(a: Pixels, b: Pixels, dpi: f32) -> bool {
    (a - b).as_f32().abs() * dpi > 1.001
}

#[cfg(windows)]
pub(crate) fn check_caption_controls(
    children: Vec<Bounds<Pixels>>,
    window: &mut Window,
    _: &mut App,
) {
    use gpui_kit::component::TITLE_BAR_HEIGHT;
    let dpi = window.scale_factor();
    // The first child is the flexible drag strip. Controls fill the bar
    // inside its single bottom border.
    let height = TITLE_BAR_HEIGHT - window.pixel_snap(crate::design::HAIRLINE.pixels());
    if children.iter().skip(1).any(|item| {
        shifted(item.size.width, window_tokens::CAPTION_BUTTON_WIDTH, dpi)
            || shifted(item.size.height, height, dpi)
    }) {
        note(Fault::CaptionControl);
    }
}

#[cfg(windows)]
pub(crate) fn check_caption_icon(children: Vec<Bounds<Pixels>>, window: &mut Window, _: &mut App) {
    let expected = INDICATOR_ICON_SIZE.pixels();
    if let [icon] = children.as_slice()
        && (shifted(icon.size.width, expected, window.scale_factor())
            || shifted(icon.size.height, expected, window.scale_factor()))
    {
        note(Fault::CaptionIcon);
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Environment {
    viewport: Size<Pixels>,
    dpi: f32,
    text_scale: f32,
    dark: bool,
}

#[derive(Clone, Copy)]
struct Sample {
    environment: Environment,
    size: Size<Pixels>,
    variant: u64,
}

pub(crate) enum HeightArea {
    Input,
    Uniform,
    Heading,
    Footer,
    Handoff,
}

#[derive(Default)]
pub(crate) struct StableHeight(Cell<Option<Sample>>);

impl StableHeight {
    pub(crate) fn observe(
        &self,
        area: HeightArea,
        size: Option<Size<Pixels>>,
        variant: u64,
        window: &Window,
        cx: &App,
    ) {
        let Some(size) = size.filter(|s| s.width > Pixels::ZERO && s.height > Pixels::ZERO) else {
            self.0.set(None);
            return;
        };
        let environment = Environment {
            viewport: window.viewport_size(),
            dpi: window.scale_factor(),
            text_scale: last_system_scale(),
            dark: cx.theme().mode.is_dark(),
        };
        let current = Sample {
            environment,
            size,
            variant,
        };
        if let Some(last) = self.0.replace(Some(current))
            && last.environment == environment
            && last.variant == variant
            && !shifted(last.size.width, size.width, environment.dpi)
            && shifted(last.size.height, size.height, environment.dpi)
        {
            note(match area {
                HeightArea::Input => Fault::InputHeight,
                HeightArea::Uniform => Fault::UniformHeight,
                HeightArea::Heading => Fault::DialogHeading,
                HeightArea::Footer => Fault::DialogFooter,
                HeightArea::Handoff => Fault::DialogHandoff,
            });
        }
    }
}

/// One observer per opening. Compare the same inner column on both sides
/// of the composition handoff, never the differently bordered outer cards.
#[derive(Default)]
pub struct DialogLayout {
    heading: StableHeight,
    footer: StableHeight,
    body: StableHeight,
    projected: Cell<bool>,
}

#[cfg(windows)]
impl DialogLayout {
    pub fn track(
        self: &std::rc::Rc<Self>,
        column: gpui_kit::Div,
        projection: Option<&crate::design::DialogComposition>,
        heading: bool,
        footer: bool,
    ) -> gpui_kit::Div {
        let projected = projection.is_some_and(|p| p.running());
        let handed_off = projection.is_some_and(|p| p.handed_off());
        let layout = self.clone();
        column.on_children_prepainted(move |children, window, cx| {
            if window.rem_size() != BODY {
                note(Fault::DialogRem);
            }
            let body = usize::from(heading);
            let size = |i| children.get(i).map(|b: &Bounds<Pixels>| b.size);
            if heading {
                layout
                    .heading
                    .observe(HeightArea::Heading, size(0), 0, window, cx);
            }
            if footer {
                layout
                    .footer
                    .observe(HeightArea::Footer, size(body + 1), 0, window, cx);
            }
            // Body content can legitimately grow on interaction or when data
            // arrives. Compare just the last projected and first resting frames.
            let was_projected = layout.projected.replace(projected);
            if projected {
                layout.body.0.set(None);
            }
            if projected || (was_projected && handed_off) {
                layout
                    .body
                    .observe(HeightArea::Handoff, size(body), 0, window, cx);
            }
        })
    }
}
