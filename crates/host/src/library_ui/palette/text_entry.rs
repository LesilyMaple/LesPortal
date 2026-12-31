use super::*;
use gpui_kit::{
    AnyElement, FocusHandle, SharedString,
    component::input::{Rope, TextareaState},
};
use std::{cell::Cell, rc::Rc};

/// Keep ordinary searches and scalar parameters in the shared single-line control.
/// For a declared text route, switch on the first multiline paste, before Kit drops CR/LF.
#[derive(Clone)]
pub(in crate::library_ui) struct TextEntry {
    line: Entity<InputState>,
    paragraphs: Option<Entity<TextareaState>>,
    expanded: Rc<Cell<bool>>,
}

impl TextEntry {
    pub(in crate::library_ui) fn line(line: Entity<InputState>) -> Self {
        Self {
            line,
            paragraphs: None,
            expanded: Rc::default(),
        }
    }

    pub(in crate::library_ui) fn plain<T: 'static>(
        text: &str,
        placeholder: &'static str,
        w: &mut Window,
        cx: &mut Context<T>,
    ) -> Self {
        let expanded = text.contains(['\r', '\n']);
        let line = cx.new(|cx| {
            InputState::new(w, cx)
                .placeholder(placeholder)
                .default_value(if expanded { "" } else { text }.to_owned())
        });
        let paragraphs = cx.new(|cx| {
            TextareaState::new(w, cx)
                .placeholder(placeholder)
                .auto_grow(1, 3)
                .default_value(if expanded { text } else { "" }.to_owned())
        });
        Self {
            line,
            paragraphs: Some(paragraphs),
            expanded: Rc::new(Cell::new(expanded)),
        }
    }

    fn active_paragraphs(&self) -> Option<&Entity<TextareaState>> {
        self.paragraphs.as_ref().filter(|_| self.expanded.get())
    }

    pub(super) fn is_expanded(&self) -> bool {
        self.active_paragraphs().is_some()
    }

    pub(super) fn limit_rows(&self, rows: usize, cx: &mut App) {
        if let Some(editor) = self.active_paragraphs() {
            editor.update(cx, |editor, cx| editor.set_auto_grow(1, rows, cx));
        }
    }

    // Only the plain search query uses this unmasked view. Parameter controls
    // continue to read their formatted values via value().
    pub(super) fn query_text<'a>(&'a self, cx: &'a App) -> &'a Rope {
        self.active_paragraphs()
            .map_or_else(|| self.line.read(cx).text(), |p| p.read(cx).text())
    }

    pub(in crate::library_ui) fn value(&self, cx: &App) -> SharedString {
        self.active_paragraphs()
            .map_or_else(|| self.line.read(cx).value(), |p| p.read(cx).value())
    }

    pub(in crate::library_ui) fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.active_paragraphs().map_or_else(
            || self.line.read(cx).focus_handle(cx),
            |p| p.read(cx).focus_handle(cx),
        )
    }

    pub(in crate::library_ui) fn composing(&self, w: &mut Window, cx: &mut App) -> bool {
        self.focus_handle(cx).is_focused(w)
            && match self.active_paragraphs() {
                Some(p) => p.update(cx, |i, cx| i.marked_text_range(w, cx).is_some()),
                None => self
                    .line
                    .update(cx, |i, cx| i.marked_text_range(w, cx).is_some()),
            }
    }

    pub(in crate::library_ui) fn clear(&self, w: &mut Window, cx: &mut App) {
        // A user edit must emit Change to restore the full list. The paragraph
        // subscription also switches back to the single-line editor on empty.
        if let Some(p) = self.active_paragraphs() {
            p.update(cx, |i, cx| i.clean(w, cx));
        } else {
            self.line.update(cx, |i, cx| i.clean(w, cx));
        }
    }

    pub(in crate::library_ui) fn on_change<T: 'static>(
        &self,
        w: &mut Window,
        cx: &mut Context<T>,
        changed: fn(&mut T, &mut Window, &mut Context<T>),
    ) {
        cx.subscribe_in(&self.line, w, move |owner, _, event: &InputEvent, w, cx| {
            if matches!(event, InputEvent::Change) {
                changed(owner, w, cx);
            }
        })
        .detach();
        if let Some(p) = &self.paragraphs {
            let expanded = self.expanded.clone();
            let line = self.line.downgrade();
            cx.subscribe_in(p, w, move |owner, p, event: &InputEvent, w, cx| {
                if matches!(event, InputEvent::Change) {
                    if expanded.get() && p.read(cx).text().len() == 0 {
                        expanded.set(false);
                        let _ = line.update(cx, |i, cx| {
                            i.set_value("", w, cx);
                            i.focus(w, cx);
                        });
                    }
                    changed(owner, w, cx);
                }
            })
            .detach();
        }
    }

    pub(super) fn search(&self, allow_paragraphs: bool, busy: bool, scale: f32) -> AnyElement {
        let label = lesportal_ui::zh!("palette.queryLabel");
        if let Some(p) = self.active_paragraphs() {
            return design::query_textarea(p, scale)
                .aria_label(label)
                .disabled(busy)
                .into_any_element();
        }
        self.control(label, allow_paragraphs, busy, Some(scale))
    }

    pub(in crate::library_ui) fn control(
        &self,
        label: impl Into<SharedString>,
        allow_paragraphs: bool,
        busy: bool,
        search_scale: Option<f32>,
    ) -> AnyElement {
        let label = label.into();
        if let Some(p) = self.active_paragraphs() {
            return design::textarea(p)
                .aria_label(label)
                .disabled(busy)
                .into_any_element();
        }
        let mut line = design::input(&self.line).aria_label(label).disabled(busy);
        if let Some(scale) = search_scale {
            line = line.command_search(scale);
        }
        if let Some(p) = self
            .paragraphs
            .as_ref()
            .filter(|_| allow_paragraphs)
            .cloned()
        {
            let original = self.line.clone();
            let expanded = self.expanded.clone();
            line = line.on_paste(move |item, w, cx| {
                let Some(text) = item.text().filter(|s| s.contains(['\r', '\n'])) else {
                    return false;
                };
                let current = original.read(cx).value();
                let selected = original.read(cx).selected_range();
                expanded.set(true);
                p.update(cx, |state, cx| {
                    state.set_value(current, w, cx);
                    state.set_selected_range(selected, cx);
                    state.replace_text_in_range(None, &text, w, cx);
                    state.focus(w, cx);
                });
                w.refresh();
                true
            });
        }
        line.into_any_element()
    }
}
