// This file is also the exact source of the UI crate's generated runtime.rs.
// The build gate and the renderer consume the same metric and state tables.
// Keep the contract independent of GPUI, Cargo and any particular monitor.

pub const SPACE: [f32; 7] = [2., 4., 8., 12., 16., 20., 24.];
pub const LIST_INSET: f32 = SPACE[2];
pub const ROW_GAP: f32 = SPACE[2];
pub const ROW_RADIUS: f32 = SPACE[1];
pub const ROW_X: f32 = SPACE[3];
pub const ROW_Y: f32 = SPACE[2];
pub const CONTROL: f32 = 36.;
pub const ROW_MIN: f32 = 56.;
pub const CATALOG: f32 = 60.;
pub const PANEL_MIN: f32 = 48.;
pub const FOCUS: f32 = SPACE[0];
pub const STROKE: f32 = 1.;
pub const PRESSED_ALPHA: f32 = 0.1;

#[derive(Clone, Copy)]
pub struct RowState {
    pub selected: bool,
    pub interactive: bool,
    pub hover: bool,
}

const STATES: [RowState; 4] = [
    RowState {
        selected: false,
        interactive: true,
        hover: true,
    },
    RowState {
        selected: true,
        interactive: true,
        hover: false,
    },
    RowState {
        selected: false,
        interactive: false,
        hover: false,
    },
    RowState {
        selected: true,
        interactive: false,
        hover: false,
    },
];

pub fn row_state(selected: bool, disabled: bool) -> RowState {
    STATES[usize::from(selected) + 2 * usize::from(disabled)]
}

/// Check the entire deployed spacing scale and state matrix. A change to a
/// token must preserve the frame contract even on builds that never open UI.
pub fn validate() -> Result<(), &'static str> {
    if SPACE != [2., 4., 8., 12., 16., 20., 24.]
        || CONTROL != 36.
        || PANEL_MIN != CONTROL + ROW_X
        || ROW_MIN != PANEL_MIN + ROW_Y
        || CATALOG != ROW_MIN + ROW_RADIUS
        || LIST_INSET != 8.
        || ROW_GAP != LIST_INSET
        || ROW_X != ROW_Y + ROW_RADIUS
        || ROW_Y != LIST_INSET
        || ROW_RADIUS * 2. != LIST_INSET
        || FOCUS * 2. != ROW_RADIUS
        || STROKE * 2. != FOCUS
        || !unit(PRESSED_ALPHA)
        || PRESSED_ALPHA != 0.10
    {
        return Err("UI018 · 列表内缩、圆角、描边或状态层令牌不符合交互规范");
    }
    for selected in [false, true] {
        for disabled in [false, true] {
            let state = row_state(selected, disabled);
            if state.selected != selected
                || state.interactive == disabled
                || state.hover != (!disabled && !selected)
            {
                return Err("UI018 · 列表状态会覆盖选中底色或允许禁用交互");
            }
        }
    }
    Ok(())
}

pub fn unit(value: f32) -> bool {
    (0.0..=1.0).contains(&value)
}

/// Logical, unclipped bounds in the current frame, before painting. The
/// interactive Kit list item itself owns the fill and pointer listeners.
#[derive(Clone, Copy)]
pub struct Rect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Rect {
    fn visible(self) -> bool {
        [self.left, self.top, self.right, self.bottom]
            .into_iter()
            .all(f32::is_finite)
            && self.right > self.left
            && self.bottom > self.top
    }
}

/// Compare edges in device pixels. Rounding the two edges independently can
/// account for one pixel; clipping by a scroller must not count as an inset.
pub fn split_layout(
    frame: Rect,
    primary: Rect,
    actions: Option<Rect>,
    stacked: bool,
    dpi: f32,
) -> bool {
    if !frame.visible() || !primary.visible() || !dpi.is_finite() || dpi <= 0. {
        return false;
    }
    let matches =
        |actual: f32, expected: f32| actual > 0. && (actual - expected).abs() * dpi <= 1.001;
    let inset = |d| matches(d, LIST_INSET);
    let usable = |r: Rect| {
        let meets_minimum = |size: f32| (CONTROL - size) * dpi <= 1.001;
        meets_minimum(r.right - r.left) && meets_minimum(r.bottom - r.top)
    };
    if !usable(primary) || !inset(primary.left - frame.left) || !inset(primary.top - frame.top) {
        return false;
    }
    let Some(actions) = actions else {
        return inset(frame.right - primary.right) && inset(frame.bottom - primary.bottom);
    };
    if !actions.visible()
        || !usable(actions)
        || !inset(frame.right - actions.right)
        || !inset(frame.bottom - actions.bottom)
    {
        return false;
    }
    if stacked {
        inset(frame.right - primary.right)
            && inset(actions.left - frame.left)
            && matches(actions.top - primary.bottom, ROW_GAP)
    } else {
        inset(frame.bottom - primary.bottom)
            && inset(actions.top - frame.top)
            && matches(actions.left - primary.right, ROW_GAP)
    }
}
