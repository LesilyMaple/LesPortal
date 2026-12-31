//! Verify actual layout, never user content. Diagnostics contain fixed codes only.
use super::*;
use gpui_kit::{Bounds, Window};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeSet, VecDeque},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
};

pub(super) mod contract;
mod stability;
pub use stability::DialogLayout;
pub(crate) use stability::{HeightArea, StableHeight, check_window_rem};
#[cfg(windows)]
pub(crate) use stability::{check_caption_controls, check_caption_icon};

static DIAGNOSTICS: OnceLock<fn(&'static str)> = OnceLock::new();
// Bounded by the once-per-code bitset below. Neither rendering nor installation
// calls into the sink or the session while holding the pending queue.
static PENDING: Mutex<VecDeque<&'static str>> = Mutex::new(VecDeque::new());
static HAS_PENDING: AtomicBool = AtomicBool::new(false);

/// Host logging starts on a worker and may miss the very first frame.
pub fn install_ui_diagnostics(record: fn(&'static str)) {
    if DIAGNOSTICS.set(record).is_ok() {
        // Always acquire the lock. A first reporter can be between checking
        // DIAGNOSTICS and publishing HAS_PENDING on another thread.
        let pending = {
            let mut queue = PENDING.lock().unwrap();
            HAS_PENDING.store(false, Ordering::Release);
            std::mem::take(&mut *queue)
        };
        for code in pending {
            record(code);
        }
    }
}

/// For a standalone plugin's negotiated diagnostics.events session. Only
/// UI018 codes are exported, never the Host's other diagnostic steps.
pub fn take_ui_diagnostic() -> Option<String> {
    if !HAS_PENDING.load(Ordering::Acquire) {
        return None;
    }
    let mut pending = PENDING.lock().unwrap();
    let code = pending.pop_front();
    HAS_PENDING.store(!pending.is_empty(), Ordering::Release);
    drop(pending);
    code.map(str::to_ascii_uppercase)
}

/// Animation frames arrive after the original show call has returned.
#[cfg(windows)]
pub(crate) fn report_hint_frame_failure() {
    if let Some(record) = DIAGNOSTICS.get() {
        record("hint_frame_upload");
    }
}

#[cfg(windows)]
pub(super) fn report_dialog_fallback() {
    if let Some(record) = DIAGNOSTICS.get() {
        record("dialog_composition_fallback");
    }
}

#[derive(Clone, Copy)]
enum Fault {
    Scale,
    Text,
    Motion,
    Theme,
    Frame,
    Target,
    Geometry,
    MainRem,
    WindowRem,
    DialogRem,
    DialogHeading,
    DialogFooter,
    DialogHandoff,
    CaptionControl,
    CaptionIcon,
    InputHeight,
    UniformHeight,
}

fn code(fault: Fault) -> &'static str {
    match fault {
        Fault::Scale => "ui018_text_scale",
        Fault::Text => "ui018_text_metrics",
        Fault::Motion => "ui018_motion",
        Fault::Theme => "ui018_theme",
        Fault::Frame => "ui018_list_frame",
        Fault::Target => "ui018_list_target",
        Fault::Geometry => "ui018_list_geometry",
        Fault::MainRem => "ui018_main_rem",
        Fault::WindowRem => "ui018_window_rem",
        Fault::DialogRem => "ui018_dialog_rem",
        Fault::DialogHeading => "ui018_dialog_heading",
        Fault::DialogFooter => "ui018_dialog_footer",
        Fault::DialogHandoff => "ui018_dialog_handoff",
        Fault::CaptionControl => "ui018_caption_control",
        Fault::CaptionIcon => "ui018_caption_icon",
        Fault::InputHeight => "ui018_input_height",
        Fault::UniformHeight => "ui018_uniform_height",
    }
}

fn report(fault: Fault) {
    // A Release artifact built on CI must still recover on the user's PC.
    let in_ci = std::env::var("CI").is_ok_and(|value| {
        !value.is_empty() && value != "0" && !value.eq_ignore_ascii_case("false")
    });
    if cfg!(any(debug_assertions, test)) || in_ci {
        panic!("UI018 · {}", code(fault));
    }
    note(fault);
}

// Observed shifts can have a legitimate dynamic cause. They are evidence for
// diagnosis, never a reason to change focus, force a redraw or abort a frame.
fn note(fault: Fault) {
    // A bad animation sample or a clipped row must not flood the log.
    static REPORTED: AtomicU32 = AtomicU32::new(0);
    let bit = 1 << (fault as u32);
    if REPORTED.fetch_or(bit, Ordering::Relaxed) & bit != 0 {
        return;
    }
    let step = code(fault);
    if let Some(record) = DIAGNOSTICS.get() {
        return record(step);
    }
    let mut pending = PENDING.lock().unwrap();
    // Serialize the second check with an installer draining the queue.
    if let Some(record) = DIAGNOSTICS.get() {
        drop(pending);
        record(step);
    } else {
        pending.push_back(step);
        HAS_PENDING.store(true, Ordering::Release);
        drop(pending);
        eprintln!("UI018 · {step}");
    }
}

pub(crate) fn check_contract() {
    if contract::validate().is_err() {
        report(Fault::Frame);
    }
}

thread_local! {
    static SCALE: Cell<f32> = const { Cell::new(1.) };
    // A background window can retain its measurements across any number
    // of OS changes. Only actual system samples and their caption caps qualify.
    static OBSERVED: RefCell<BTreeSet<u32>> = const { RefCell::new(BTreeSet::new()) };
}

pub(crate) fn last_system_scale() -> f32 {
    SCALE.get()
}

pub(crate) fn observe_system_scale(value: f32) -> f32 {
    let current = last_system_scale();
    if value < 1. || !(PAGE_TITLE_LINE_HEIGHT.as_f32() * value).is_finite() {
        report(Fault::Scale);
        return current;
    }
    if value != current {
        OBSERVED.with_borrow_mut(|values| {
            values.insert(value.to_bits());
            values.insert(value.min(window_tokens::caption_limit()).to_bits());
        });
        SCALE.set(value);
    }
    value
}

pub(crate) fn text_scale(value: f32) -> f32 {
    let current = last_system_scale();
    if value == 1.
        || value == current
        || OBSERVED.with_borrow(|values| values.contains(&value.to_bits()))
    {
        value
    } else {
        report(Fault::Scale);
        current
    }
}

pub(super) fn progress(value: f32) -> f32 {
    if contract::unit(value) {
        value
    } else {
        report(Fault::Motion);
        // End the transition in the fully visible state.
        1.
    }
}

pub(super) fn window_corner(value: Pixels, expected: Pixels) -> Pixels {
    if value == Pixels::ZERO || value == expected {
        value
    } else {
        report(Fault::Theme);
        expected
    }
}

pub(super) fn theme_color(value: Hsla) -> Hsla {
    if [value.h, value.s, value.l, value.a]
        .into_iter()
        .all(contract::unit)
    {
        value
    } else {
        report(Fault::Theme);
        TRANSPARENT
    }
}

enum Check {
    Text(TypographyToken, f32),
    Frame(ListSegment),
    Target(RowMetrics),
}

// The only read of Styled::style projects to a boolean, never a mutable
// reference. Repairs use typed setters on the original component.
fn snapshot<T: Styled>(element: &mut T, check: Check) -> bool {
    let style = &*element.style();
    let (left, right, y, top, bottom) = match check {
        Check::Text(role, scale) => {
            return role.line_height() >= role.size()
                && role.size() > Pixels::ZERO
                && style.text.font_size == Some((role.size() * scale).into())
                && style.text.line_height == Some((role.line_height() * scale).into());
        }
        Check::Frame(segment) => {
            if style.gap.width != Some(ROW_GAP.into()) || style.gap.height != Some(ROW_GAP.into()) {
                return false;
            }
            (
                LIST_INSET,
                LIST_INSET,
                LIST_INSET,
                if segment.first {
                    CARD_RADIUS
                } else {
                    SQUARE_RADIUS
                },
                if segment.last {
                    CARD_RADIUS
                } else {
                    SQUARE_RADIUS
                },
            )
        }
        Check::Target(metrics) => {
            if style.background.is_some()
                || style.size.height != metrics.height.map(Into::into)
                || style.min_size.height != metrics.minimum.map(Into::into)
            {
                return false;
            }
            (
                metrics.left,
                metrics.right,
                metrics.vertical,
                metrics.radius,
                metrics.radius,
            )
        }
    };
    let pad = &style.padding;
    let corners = &style.corner_radii;
    pad.top == Some(y.into())
        && pad.bottom == Some(y.into())
        && pad.left == Some(left.into())
        && pad.right == Some(right.into())
        && corners.top_left == Some(top.into())
        && corners.top_right == Some(top.into())
        && corners.bottom_left == Some(bottom.into())
        && corners.bottom_right == Some(bottom.into())
}

pub(super) fn typography<T: Styled>(element: &mut T, role: TypographyToken, scale: f32) -> bool {
    let valid = snapshot(element, Check::Text(role, scale));
    if !valid {
        report(Fault::Text);
    }
    valid
}

pub(super) fn list_frame<T: Styled>(element: &mut T, segment: ListSegment) -> bool {
    let valid = snapshot(element, Check::Frame(segment));
    if !valid {
        report(Fault::Frame);
    }
    valid
}

pub(super) fn list_target(row: &mut ListItem, selected: bool, metrics: RowMetrics) -> bool {
    let valid = row.is_selected() == selected && snapshot(row, Check::Target(metrics));
    if !valid {
        report(Fault::Target);
    }
    valid
}

/// A clickable primary action always has independent controls. Directory
/// entries can instead present an informational summary with no actions.
pub enum SplitContent {
    Details {
        row: ListRow,
        controls: Div,
        located: bool,
    },
    Summary {
        content: Div,
        controls: Option<Div>,
    },
}

fn rect(b: &Bounds<Pixels>) -> contract::Rect {
    contract::Rect {
        left: b.origin.x.as_f32(),
        top: b.origin.y.as_f32(),
        right: (b.origin.x + b.size.width).as_f32(),
        bottom: (b.origin.y + b.size.height).as_f32(),
    }
}

/// Consecutive split rows share an edge while remaining separate scroll items.
#[derive(Clone, Copy)]
pub struct ListSegment {
    pub first: bool,
    pub last: bool,
}

impl ListSegment {
    pub(super) const SINGLE: Self = Self {
        first: true,
        last: true,
    };

    fn frame(self, fill: ColorToken, stroke: ColorToken) -> Div {
        let container = group()
            .bg(fill)
            .border_color(stroke.color())
            .border_l(HAIRLINE.pixels())
            .border_r(HAIRLINE.pixels())
            .border_t(HAIRLINE.pixels())
            .when(self.last, |d| d.border_b(HAIRLINE.pixels()));
        let apply = |d: Div| {
            d.p(LIST_INSET)
                .gap(ROW_GAP)
                .rounded_t(if self.first {
                    CARD_RADIUS
                } else {
                    SQUARE_RADIUS
                })
                .rounded_b(if self.last {
                    CARD_RADIUS
                } else {
                    SQUARE_RADIUS
                })
        };
        let mut frame = apply(container);
        if !list_frame(&mut frame, self) {
            return apply(frame);
        }
        frame
    }
}

/// The first child is an absolute, transparent measuring element. GPUI's
/// child bounds are measured before viewport clipping in the same coordinate
/// space as the actual Kit item and its independent action group.
pub fn split_list(
    surfaces: Surfaces,
    content: SplitContent,
    stacked: bool,
    restack: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> gpui_kit::AnyElement {
    split_list_segment(surfaces, content, ListSegment::SINGLE, stacked, restack, cx)
}

/// Place neighboring rows without a gap. The last row closes the outer border.
pub fn split_list_segment(
    surfaces: Surfaces,
    content: SplitContent,
    segment: ListSegment,
    stacked: bool,
    restack: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> gpui_kit::AnyElement {
    let (primary, controls, located) = match content {
        SplitContent::Details {
            row,
            controls,
            located,
        } => (
            row.detail(stacked).into_any_element(),
            Some(controls),
            located,
        ),
        SplitContent::Summary { content, controls } => (
            row_padding(content)
                .when(!stacked, |d| d.flex_1())
                .into_any_element(),
            controls,
            false,
        ),
    };
    let expected_controls = usize::from(controls.is_some());
    segment
        .frame(
            surfaces.card_fill,
            ColorToken::card_stroke(surfaces.glass, cx),
        )
        .when(located, |d| d.border_color(cx.theme().ring))
        .relative()
        .w_full()
        .items_stretch()
        .when(!stacked, |d| d.flex_row())
        .child(
            div()
                .absolute()
                .inset_0()
                .when(located && !segment.last, |d| {
                    d.border_b(HAIRLINE.pixels()).border_color(cx.theme().ring)
                }),
        )
        .child(primary)
        .when_some(controls, |d, actions| {
            d.child(actions.min_h(CONTROL_HEIGHT))
        })
        .on_children_prepainted(move |bounds, window, cx| {
            let [frame, primary, actions @ ..] = &bounds[..] else {
                report(Fault::Geometry);
                return;
            };
            if frame.size.width == Pixels::ZERO && frame.size.height == Pixels::ZERO {
                return;
            }
            if actions.len() != expected_controls
                || !contract::split_layout(
                    rect(frame),
                    rect(primary),
                    actions.first().map(rect),
                    stacked,
                    window.scale_factor(),
                )
            {
                report(Fault::Geometry);
                if !stacked {
                    restack(window, cx);
                }
            }
        })
        .into_any_element()
}
