//! Kit's ListItem exposes Styled and mutable interactivity. Keep both behind
//! this boundary so the last writer of geometry and state is the renderer.
use super::*;
use gpui_kit::{
    AnyElement, AnyView, ClickEvent, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseUpEvent, RenderOnce, Role, SharedString, Window,
};

#[derive(IntoElement)]
pub struct ListRow {
    item: ListItem,
    state: runtime::contract::RowState,
    layout: Layout,
}

#[derive(Clone, Copy)]
enum Layout {
    Standard,
    Detail(bool),
    Catalog(f32),
    Candidate(f32),
    Scene(f32),
    History(f32),
    Panel(f32),
    PanelRecord,
    CompactPanelRecord,
}

#[derive(Clone, Copy)]
pub(super) struct RowMetrics {
    pub left: SpacingToken,
    pub right: SpacingToken,
    pub vertical: SpacingToken,
    pub radius: RadiusToken,
    pub height: Option<Pixels>,
    pub minimum: Option<Pixels>,
}

impl Layout {
    fn metrics(self) -> RowMetrics {
        let mut m = RowMetrics {
            left: ROW_PADDING_X,
            right: ROW_PADDING_X,
            vertical: ROW_PADDING_Y,
            radius: ROW_RADIUS,
            height: None,
            minimum: None,
        };
        match self {
            Self::Standard | Self::Detail(_) => m.minimum = Some(CONTROL_HEIGHT.pixels()),
            Self::Scene(scale) => {
                m.left = FIELD_GAP;
                m.right = FIELD_GAP;
                m.vertical = COMPACT_INSET;
                m.minimum = Some(CONTROL_HEIGHT * runtime::text_scale(scale));
            }
            Self::Catalog(scale) => m.height = Some(CATALOG_HEIGHT * runtime::text_scale(scale)),
            Self::Candidate(scale) => {
                m.height = Some(ROW_MIN_HEIGHT * runtime::text_scale(scale));
            }
            Self::History(scale) => {
                m.height = Some(
                    ROW_MIN_HEIGHT.pixels() - AUXILIARY_LINE_HEIGHT - CAPTION_LINE_HEIGHT
                        + AUXILIARY_LINE_HEIGHT * runtime::text_scale(scale)
                        + CAPTION_LINE_HEIGHT * runtime::text_scale(scale),
                );
            }
            Self::PanelRecord | Self::CompactPanelRecord => {
                m.left = space::ZERO;
                m.right = space::ZERO;
                m.vertical = space::ZERO;
                m.radius = PANEL_RADIUS;
                m.minimum = Some(if matches!(self, Self::CompactPanelRecord) {
                    COMPACT_RECORD_MIN_HEIGHT.pixels()
                } else {
                    PANEL_RESULT_HEIGHT.pixels()
                });
            }
            Self::Panel(scale) => {
                m.left = space::ZERO;
                m.right = space::ZERO;
                m.radius = PANEL_RADIUS;
                m.height = Some(panel_row_height(scale).pixels());
            }
        }
        if m.height.is_some() {
            m.vertical = space::ZERO;
        }
        m
    }

    fn style_item(self, item: ListItem) -> ListItem {
        let item = item.min_w_0().rounded(ROW_RADIUS).px(ROW_PADDING_X);
        match self {
            Self::Standard | Self::Detail(_) => item.py(ROW_PADDING_Y).min_h(CONTROL_HEIGHT),
            Self::Scene(scale) => {
                let scale = runtime::text_scale(scale);
                item.px(FIELD_GAP)
                    .py(COMPACT_INSET)
                    .min_h(CONTROL_HEIGHT * scale)
            }
            Self::Catalog(scale) => {
                let scale = runtime::text_scale(scale);
                item.py(space::ZERO).h(CATALOG_HEIGHT * scale)
            }
            Self::Candidate(scale) => {
                let scale = runtime::text_scale(scale);
                item.py(space::ZERO).h(ROW_MIN_HEIGHT * scale)
            }
            Self::History(scale) => {
                let scale = runtime::text_scale(scale);
                item.py(space::ZERO).h(ROW_MIN_HEIGHT.pixels()
                    - AUXILIARY_LINE_HEIGHT
                    - CAPTION_LINE_HEIGHT
                    + AUXILIARY_LINE_HEIGHT * scale
                    + CAPTION_LINE_HEIGHT * scale)
            }
            Self::PanelRecord => item
                .p(space::ZERO)
                .rounded(PANEL_RADIUS)
                .min_h(PANEL_RESULT_HEIGHT),
            Self::CompactPanelRecord => item
                .p(space::ZERO)
                .rounded(PANEL_RADIUS)
                .min_h(COMPACT_RECORD_MIN_HEIGHT),
            Self::Panel(scale) => {
                let scale = runtime::text_scale(scale);
                item.p(space::ZERO)
                    .rounded(PANEL_RADIUS)
                    .h(PANEL_RESULT_HEIGHT
                        .pixels()
                        .max(BODY_LINE_HEIGHT * scale + ROW_PADDING_Y * 2.))
            }
        }
    }
}

impl ListRow {
    pub(super) fn new(item: ListItem, state: runtime::contract::RowState) -> Self {
        Self {
            item,
            state,
            layout: Layout::Standard,
        }
    }

    pub(super) fn detail(mut self, stacked: bool) -> Self {
        self.layout = Layout::Detail(stacked);
        self.state = runtime::contract::row_state(false, !self.state.interactive);
        self
    }

    pub fn catalog(mut self, scale: f32) -> Self {
        self.layout = Layout::Catalog(scale);
        self
    }

    pub fn candidate(mut self, scale: f32) -> Self {
        self.layout = Layout::Candidate(scale);
        self
    }

    pub fn scene(mut self, scale: f32) -> Self {
        self.layout = Layout::Scene(scale);
        self
    }

    /// Use a measured panel face for mixed text and media. The child sizes
    /// the full hit target, with the same minimum and radius as a command.
    pub fn panel_record(mut self) -> Self {
        self.layout = Layout::PanelRecord;
        self
    }

    /// A dense mixed-content list keeps the panel radius and a full-row
    /// hit target. The measured child supplies any extra height it needs.
    pub fn compact_panel_record(mut self) -> Self {
        self.layout = Layout::CompactPanelRecord;
        self
    }

    pub fn history(mut self, scale: f32) -> Self {
        self.layout = Layout::History(scale);
        self
    }

    // Do not forward InteractiveElement. Its listeners bypass Kit's disabled
    // check, and its style callbacks would reopen the underlying item.
    fn enabled(mut self, f: impl FnOnce(ListItem) -> ListItem) -> Self {
        if self.state.interactive {
            self.item = f(self.item);
        }
        self
    }

    pub fn role(mut self, role: Role) -> Self {
        self.item = self.item.role(role);
        self
    }

    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.item = self.item.accessibility_label(label);
        self
    }

    pub fn aria_selected(mut self, selected: bool) -> Self {
        self.item = self.item.aria_selected(selected);
        self
    }

    pub fn aria_position_in_set(mut self, position: usize) -> Self {
        self.item = self.item.aria_position_in_set(position);
        self
    }

    pub fn aria_size_of_set(mut self, size: usize) -> Self {
        self.item = self.item.aria_size_of_set(size);
        self
    }

    pub fn focusable(self) -> Self {
        self.enabled(|item| item.focusable())
    }

    /// Attach a caller-owned focus target for returning to this row after editing.
    pub fn track_focus(self, focus: &gpui_kit::FocusHandle) -> Self {
        self.enabled(|item| item.track_focus(focus))
    }

    pub fn tab_stop(self, enabled: bool) -> Self {
        self.enabled(|item| item.tab_stop(enabled))
    }

    pub fn tooltip(self, f: impl Fn(&mut Window, &mut App) -> AnyView + 'static) -> Self {
        self.enabled(|item| item.tooltip(f))
    }

    pub fn on_click(self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.enabled(|item| item.on_click(f))
    }

    pub fn on_key_down(self, f: impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static) -> Self {
        self.enabled(|item| item.on_key_down(f))
    }

    pub fn on_mouse_down(
        self,
        button: MouseButton,
        f: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.enabled(|item| item.on_mouse_down(button, f))
    }

    pub fn on_mouse_up(
        self,
        button: MouseButton,
        f: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.enabled(|item| item.on_mouse_up(button, f))
    }
}

impl ParentElement for ListRow {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.item.extend(elements)
    }
}

impl RenderOnce for ListRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            item,
            state,
            layout,
        } = self;
        let metrics = layout.metrics();
        let mut item =
            layout.style_item(item.selected(state.selected).disabled(!state.interactive));
        item = match layout {
            Layout::Standard => item,
            Layout::Detail(false) => item.flex_1(),
            Layout::History(_) => current_item(item, state.selected, cx)
                .w_full()
                .overflow_hidden(),
            Layout::Panel(_) | Layout::PanelRecord | Layout::CompactPanelRecord => {
                item.w_full().confirmed(true)
            }
            _ => item.w_full(),
        };
        if !runtime::list_target(&mut item, state.selected, metrics) {
            item = layout
                .style_item(item.selected(state.selected).disabled(!state.interactive))
                .bg(ColorToken::clear(cx));
        }
        let colors = RowColors::new(cx);
        if state.interactive {
            pressed_and_focus(item.cursor_pointer(), colors)
        } else {
            item.when(state.selected, |item| item.bg(colors.selected))
        }
    }
}

/// Panel selection and hover animate inside the fixed-height face. Confirmed
/// suppresses Kit's immediate hover fill without drawing a second check icon.
pub fn panel_option(id: impl Into<ElementId>, scale: f32, disabled: bool, cx: &App) -> ListRow {
    let mut row = list_row(id, false, disabled, cx);
    row.layout = Layout::Panel(scale);
    row
}

/// Whole-row checkboxes retain Kit's keyboard and accessibility behavior.
/// The containing grid owns column width. Only the row owns its state layer.
pub enum CheckLayout {
    Standard,
    Scrolled(f32),
    Rule {
        scale: f32,
        label: Option<&'static str>,
    },
    Export {
        compact: bool,
    },
}

pub struct CheckSurface {
    control: Checkbox,
    interactive: bool,
}

impl CheckSurface {
    pub(super) fn new(control: Checkbox, layout: CheckLayout, interactive: bool) -> Self {
        let control = match layout {
            CheckLayout::Standard => row_padding(control.w_full()).min_h(CONTROL_HEIGHT),
            CheckLayout::Scrolled(scale) => {
                let scale = runtime::text_scale(scale);
                body(
                    row_padding(control.w_full().flex_shrink_0()).min_h(CONTROL_HEIGHT * scale),
                    scale,
                )
            }
            CheckLayout::Rule { scale, label } => {
                let scale = runtime::text_scale(scale);
                let control = auxiliary(control.min_h(CONTROL_HEIGHT * scale), scale);
                if let Some(label) = label {
                    control.px(FIELD_GAP).label(label)
                } else {
                    control.w_full().justify_center()
                }
            }
            CheckLayout::Export { compact } => control
                .flex_1()
                .min_w_0()
                .when(compact, |c| c.min_w(EXPORT_TARGET_MIN_WIDTH).max_w_full())
                .h(ROW_MIN_HEIGHT)
                .px(ROW_PADDING_X),
        };
        Self {
            control,
            interactive,
        }
    }

    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.control = self.control.accessibility_label(label);
        self
    }

    pub fn tooltip(mut self, label: impl Into<SharedString>) -> Self {
        self.control = self.control.tooltip(label);
        self
    }

    pub fn on_change(mut self, f: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        if self.interactive {
            self.control = self.control.on_change(f);
        }
        self
    }
}

impl ParentElement for CheckSurface {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.control.extend(elements)
    }
}

impl IntoElement for CheckSurface {
    type Element = <Checkbox as IntoElement>::Element;
    fn into_element(self) -> Self::Element {
        self.control.into_element()
    }
}
