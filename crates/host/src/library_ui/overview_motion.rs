//! Geometry for one opening of the plugin overview. Keep Kit's real controls
//! mounted, including during the transparent measurement frame.
use super::*;
use gpui_kit::{AnyElement, Bounds, Div, ElementId, Pixels, SharedString, StyledText, relative};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Section {
    Overview,
    Identity,
    Status,
    Recording,
}

#[derive(Default)]
struct Measurements {
    rows: HashMap<Section, Vec<Bounds<Pixels>>>,
    lines: HashMap<ElementId, (SharedString, SharedString)>,
    buttons: Vec<Bounds<Pixels>>,
}

pub(super) struct OverviewFrame {
    pub zoom: design::DialogZoom,
    measured: Option<Rc<RefCell<Measurements>>>,
}

impl OverviewFrame {
    pub const FULL: Self = Self {
        zoom: design::DialogZoom::FULL,
        measured: None,
    };

    pub fn update(&mut self, zoom: design::DialogZoom) {
        self.zoom = zoom;
        if zoom.measuring() {
            self.measured = Some(Default::default());
        } else if zoom.factor() == 1. {
            self.measured = None;
        }
    }

    pub fn rows(&self, section: Section) -> Rows<'_> {
        Rows {
            frame: self,
            section,
            children: Vec::new(),
        }
    }

    /// Reuse GPUI's actual soft breaks. Measuring again at intermediate widths
    /// can push a single character onto its own line for just one frame.
    pub fn paragraph(
        &self,
        key: impl Into<ElementId>,
        value: impl Into<SharedString>,
        role: design::TypographyToken,
        scale: f32,
        label: impl FnOnce(SharedString) -> Label,
    ) -> Div {
        let key = key.into();
        let value = value.into();
        let root = div().min_w_0();
        if let Some(measured) = &self.measured {
            if self.zoom.measuring() {
                let text = StyledText::new(value.clone());
                let layout = text.layout().clone();
                let measured = measured.clone();
                return root
                    .child(
                        self.zoom
                            .text(div(), role, scale)
                            .whitespace_normal()
                            .child(text),
                    )
                    .on_children_prepainted(move |_, _, _| {
                        measured
                            .borrow_mut()
                            .lines
                            .insert(key.clone(), (value.clone(), layout.wrapped_text().into()));
                    });
            }
            let mut data = measured.borrow_mut();
            if let Some((original, lines)) = data.lines.get(&key)
                && *original == value
            {
                return root.child(
                    self.zoom
                        .text(label(lines.clone()).id(key), role, scale)
                        .whitespace_nowrap(),
                );
            }
            // Live plugin state changed. Outer sections must also resume
            // normal flow so that the new text can occupy extra lines.
            data.rows.clear();
            data.buttons.clear();
        }
        root.child(
            self.zoom
                .text(label(value).id(key), role, scale)
                .whitespace_normal(),
        )
    }

    pub fn actions(&self) -> Div {
        let actions = self.zoom.form_row().justify_start().flex_wrap();
        if self.zoom.measuring()
            && let Some(measured) = self.measured.clone()
        {
            return actions.on_children_prepainted(move |buttons, _, _| {
                measured.borrow_mut().buttons = buttons;
            });
        }
        actions
    }

    pub fn button(&self, index: usize, button: Button, label: &'static str) -> Button {
        if !self.zoom.measuring()
            && let Some(measured) = &self.measured
            && let Some(bounds) = measured.borrow().buttons.get(index)
        {
            let scale = self.zoom.factor();
            return self.zoom.button_label(
                button
                    .w(bounds.size.width * scale)
                    .h(bounds.size.height * scale),
                label,
            );
        }
        button.label(label)
    }
}

pub(super) struct Rows<'a> {
    frame: &'a OverviewFrame,
    section: Section,
    children: Vec<AnyElement>,
}

impl ParentElement for Rows<'_> {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl IntoElement for Rows<'_> {
    type Element = Div;

    fn into_element(self) -> Div {
        let Self {
            frame,
            section,
            children,
        } = self;
        let group = frame.zoom.group();
        let Some(measured) = &frame.measured else {
            return group.children(children);
        };
        if frame.zoom.measuring() {
            let measured = measured.clone();
            return group
                .children(children)
                .on_children_prepainted(move |rows, _, _| {
                    measured.borrow_mut().rows.insert(section, rows);
                });
        }
        let mut data = measured.borrow_mut();
        if let Some(rows) = data.rows.get(&section)
            && rows.len() == children.len()
            && let (Some(first), Some(last)) = (rows.first(), rows.last())
        {
            let height = last.bottom() - first.top();
            if height > Pixels::ZERO {
                // Percentage offsets avoid adding up independently snapped line
                // heights and gaps. Snap once per row, relative to the section.
                return group
                    .relative()
                    .h(height * frame.zoom.factor())
                    .flex_none()
                    .children(rows.iter().zip(children).map(|(row, child)| {
                        div()
                            .absolute()
                            .top(relative((row.top() - first.top()) / height))
                            .w_full()
                            .child(child)
                    }));
            }
        }
        data.rows.clear();
        group.children(children)
    }
}
