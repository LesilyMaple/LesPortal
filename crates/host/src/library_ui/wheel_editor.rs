mod choices;
mod draft;
mod index;
mod presentation;

use super::palette::TextEntry;
use super::wheel_board::{
    self, BoardEvent, DIRECTIONS, RINGS, SlotInfo, entry_title, position, scope_name,
    unavailable_title,
};
use super::*;
use crate::catalog::wheel::{WheelBinding, WheelLayout, app_key};
use crate::library::{PanelEntry, WheelCommand};
use draft::{Draft, DropChoice, DropPlan};
use gpui_kit::{
    AnyWindowHandle, App, Axis, Div, FocusHandle, FontWeight, InputPreference, ScrollHandle,
    ScrollStrategy, UniformListScrollHandle, WeakEntity, WindowBounds, WindowOptions, px, size,
    uniform_list,
};
use lesportal_ui::{ReadingSurface, ScrollContainer, zh};
use std::{cell::Cell, rc::Rc};

impl LibraryWindow {
    pub(super) fn open_wheel_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.activity.closing || !self.state.writable {
            return;
        }
        let scope = self.preview_scope.clone();
        let slot = self.preview_slot;
        if let Some((handle, view)) = &self.wheel_editor {
            let located = handle.update(cx, |_, w, app| {
                let result = view.update(app, |editor, cx| {
                    editor.request_location(scope.clone(), slot, w, cx)
                });
                if result.is_ok() {
                    w.activate_window();
                }
                result.is_ok()
            });
            if matches!(located, Ok(true)) {
                return;
            }
        }
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(size(px(1056.), px(674.)), cx)),
            window_min_size: Some(size(px(710.), px(450.))),
            ..Default::default()
        };
        let owner = (cx.weak_entity(), window.window_handle());
        match lesportal_ui::open_window(zh!("wheel.editor"), options, cx, |w, app| {
            app.new(|cx| {
                WheelEditor::new(
                    self.state.clone(),
                    self.commands.clone(),
                    owner,
                    scope,
                    slot,
                    w,
                    cx,
                )
            })
        }) {
            Ok((handle, view)) => self.wheel_editor = Some((handle, view.downgrade())),
            Err(error) => {
                self.local_error = Some(format!(zh!("wheel.openError"), error));
                cx.notify();
            }
        }
    }

    pub(super) fn sync_wheel_editor(&mut self, cx: &mut Context<Self>) {
        if self.state.activity.closing {
            if let Some((handle, _)) = self.wheel_editor.take() {
                let _ = handle.update(cx, |_, w, _| w.remove_window());
            }
            return;
        }
        if let Some((_, view)) = &self.wheel_editor
            && view
                .update(cx, |v, cx| v.sync(self.state.clone(), cx))
                .is_err()
        {
            self.wheel_editor = None;
        }
    }
}

pub(super) struct WheelEditor {
    state: Arc<LibraryState>,
    commands: Sender<Command>,
    owner: (WeakEntity<LibraryWindow>, AnyWindowHandle),
    draft: Draft,
    scope: String,
    selected: u8,
    app_name: Entity<InputState>,
    search: TextEntry,
    candidates: Vec<PanelEntry>,
    matches: Vec<usize>,
    choices_scroll: UniformListScrollHandle,
    choice: Option<WheelBinding>,
    choosing: bool,
    adding_app: bool,
    more: bool,
    list_view: bool,
    narrow_detail: bool,
    close_prompt: bool,
    pending_location: Option<(String, u8)>,
    drop_plan: Option<DropPlan>,
    saving: bool,
    error: Option<String>,
    _keys: gpui_kit::Subscription,
    change_focus: FocusHandle,
    row_focus: [FocusHandle; 24],
    rows_scroll: Entity<ScrollHandle>,
    reveal: Rc<Cell<Option<u8>>>,
}

#[derive(Clone)]
struct Dragged {
    scope: String,
    from: u8,
    binding: WheelBinding,
    label: String,
}
impl Render for Dragged {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .rounded_md()
            .p_2()
            .bg(cx.theme().popover)
            .text_color(cx.theme().popover_foreground)
            .border_1()
            .border_color(cx.theme().border)
            .child(Label::new(self.label.clone()))
    }
}

impl WheelEditor {
    fn new(
        state: Arc<LibraryState>,
        commands: Sender<Command>,
        owner: (WeakEntity<LibraryWindow>, AnyWindowHandle),
        scope: String,
        selected: u8,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let app_name = cx.new(|cx| InputState::new(w, cx).placeholder(zh!("wheel.appField")));
        let search = TextEntry::line(
            cx.new(|cx| InputState::new(w, cx).placeholder(zh!("wheel.targetFilter"))),
        );
        search.on_change(w, cx, |v: &mut Self, w, cx| {
            v.filter(false, cx);
            ScrollContainer::cancel(w, cx);
            cx.notify();
        });
        let own = w.window_handle();
        let view = cx.weak_entity();
        let keys = cx.intercept_keystrokes(move |event, w, app| {
            if w.window_handle() != own
                || event.input_preference == InputPreference::CharacterInput
                || event.keystroke.modifiers != Default::default()
            {
                return;
            }
            let _ = view.update(app, |v: &mut Self, cx| {
                if v.choosing
                    && !v.busy()
                    && v.search.focus_handle(cx).is_focused(w)
                    && !v.search.composing(w, cx)
                    && v.search_key(&event.keystroke.key, w, cx)
                {
                    cx.stop_propagation();
                    w.prevent_default();
                }
            });
        });
        let view = cx.weak_entity();
        w.on_window_should_close(cx, move |_, app| {
            view.update(app, |v: &mut Self, cx| {
                if v.saving {
                    return false;
                }
                if v.draft.dirty() {
                    v.close_prompt = true;
                    cx.notify();
                    return false;
                }
                true
            })
            .unwrap_or(true)
        });
        let candidates = state.entries_for(lesportal_protocol::ActionEntrypoint::Wheel);
        Self {
            draft: Draft::new(&state.wheel),
            state,
            commands,
            owner,
            scope,
            selected,
            app_name,
            search,
            matches: (0..candidates.len()).collect(),
            candidates,
            choice: None,
            choosing: false,
            adding_app: false,
            more: false,
            list_view: false,
            narrow_detail: true,
            close_prompt: false,
            pending_location: None,
            choices_scroll: UniformListScrollHandle::new(),
            drop_plan: None,
            saving: false,
            error: None,
            _keys: keys,
            change_focus: cx.focus_handle(),
            row_focus: std::array::from_fn(|_| cx.focus_handle()),
            rows_scroll: cx.new(|_| ScrollHandle::new()),
            reveal: Rc::new(Cell::new(Some(selected))),
        }
    }

    fn conflict(&self) -> bool {
        !self.saving && self.draft.dirty() && self.state.wheel.revision > self.draft.saved.revision
    }

    fn committed(&self) -> &WheelLayout {
        if self.state.wheel.revision > self.draft.saved.revision {
            &self.state.wheel
        } else {
            &self.draft.saved
        }
    }

    fn busy(&self) -> bool {
        self.saving || self.drop_plan.is_some() || self.close_prompt || !self.state.writable
    }

    fn sync(&mut self, state: Arc<LibraryState>, cx: &mut Context<Self>) {
        let catalog_changed = state.panel_index_changed(&self.state);
        if !self.saving && state.wheel.revision > self.draft.saved.revision && !self.draft.dirty() {
            self.draft = Draft::new(&state.wheel);
            self.drop_plan = None;
        }
        self.state = state;
        if catalog_changed {
            self.candidates = self
                .state
                .entries_for(lesportal_protocol::ActionEntrypoint::Wheel);
            self.filter(true, cx);
        }
        cx.notify();
    }

    fn request_location(
        &mut self,
        scope: String,
        slot: u8,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving || self.drop_plan.is_some() || self.close_prompt {
            self.pending_location = Some((scope, slot));
        } else {
            self.locate(scope, slot, w, cx);
        }
    }

    fn finish_location(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some((scope, slot)) = self.pending_location.take() {
            self.locate(scope, slot, w, cx);
        }
    }

    fn locate(&mut self, scope: String, slot: u8, w: &mut Window, cx: &mut Context<Self>) {
        self.scope = scope;
        self.selected = slot;
        self.choosing = false;
        self.adding_app = false;
        self.more = false;
        self.narrow_detail = true;
        self.error = None;
        self.reveal.set(Some(slot));
        self.change_focus.focus(w, cx);
        cx.notify();
    }

    fn show_positions(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.list_view = true;
        self.narrow_detail = false;
        self.choosing = false;
        self.reveal.set(Some(self.selected));
        self.row_focus[self.selected as usize].focus(w, cx);
        cx.notify();
    }

    fn filter(&mut self, preserve_choice: bool, cx: &App) {
        let needle = self.search.value(cx).trim().to_lowercase();
        self.matches = self
            .candidates
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                needle.is_empty()
                    || [
                        &e.title,
                        &e.action_title,
                        &e.plugin_name,
                        &e.target.plugin,
                        &e.target.action,
                    ]
                    .iter()
                    .any(|s| s.to_lowercase().contains(&needle))
                    || e.target
                        .config
                        .as_ref()
                        .is_some_and(|s| s.to_lowercase().contains(&needle))
            })
            .map(|(i, _)| i)
            .collect();
        if preserve_choice {
            // A renamed configuration can remain callable while disappearing from this search.
            // Keep Enter tied to a visible result, even if the catalogue changed under the cursor.
            if let Some(index) = self.choice.as_ref().and_then(|binding| {
                self.matches
                    .iter()
                    .position(|i| self.candidates[*i].wheel_binding() == *binding)
            }) {
                self.choices_scroll
                    .scroll_to_item(index, ScrollStrategy::Nearest);
            } else {
                self.choice = None;
            }
            return;
        }
        self.choice = self
            .matches
            .first()
            .map(|i| self.candidates[*i].wheel_binding());
        self.choices_scroll.scroll_to_item(0, ScrollStrategy::Top);
    }

    fn start_search(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.choosing = true;
        self.more = false;
        if !self.search.value(cx).is_empty() {
            self.search.clear(w, cx);
        }
        self.filter(false, cx);
        self.search.focus_handle(cx).focus(w, cx);
        cx.notify();
    }

    fn close_search(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.choosing = false;
        self.change_focus.focus(w, cx);
        cx.notify();
    }

    fn search_key(&mut self, key: &str, w: &mut Window, cx: &mut Context<Self>) -> bool {
        match key {
            "escape" => self.close_search(w, cx),
            "up" | "down" => {
                if let Some(last) = self.matches.len().checked_sub(1) {
                    let current = self
                        .matches
                        .iter()
                        .position(|i| Some(self.candidates[*i].wheel_binding()) == self.choice);
                    let row = match (key, current) {
                        ("up", Some(i)) => i.saturating_sub(1),
                        (_, Some(i)) => (i + 1).min(last),
                        ("up", None) => last,
                        _ => 0,
                    };
                    self.choice = Some(self.candidates[self.matches[row]].wheel_binding());
                    self.choices_scroll
                        .scroll_to_item(row, ScrollStrategy::Nearest);
                    cx.notify();
                }
            }
            "enter" => {
                if let Some(binding) = self.choice.clone() {
                    self.bind_choice(&binding, w, cx);
                }
            }
            _ => return false,
        }
        true
    }

    fn bind_choice(&mut self, binding: &WheelBinding, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        match self.state.wheel_entry(binding) {
            Ok(_) => {
                self.draft
                    .set(&self.scope, self.selected, Some(binding.clone()));
                self.error = None;
                self.close_search(w, cx);
            }
            Err(reason) => self.error = Some(reason),
        }
        cx.notify();
    }

    fn open_app(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let raw = self.app_name.read(cx).value();
        let raw = raw.trim();
        let app = app_key(raw);
        if raw
            .chars()
            .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
            || app.is_empty()
            || app == "."
            || app == ".."
            || app.encode_utf16().count() > 255
        {
            self.error = Some(zh!("wheel.appInvalid").into());
            cx.notify();
        } else {
            self.locate(app, self.selected, w, cx);
        }
    }

    fn discard(&mut self, cx: &mut Context<Self>) {
        self.draft = Draft::new(self.committed());
        self.error = None;
        self.drop_plan = None;
        self.choosing = false;
        cx.notify();
    }

    fn save(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy() || self.conflict() || !self.draft.dirty() {
            return;
        }
        let (reply, rx) = async_channel::bounded(1);
        let draft = self.draft.layout.clone();
        if self
            .commands
            .send(Command::Wheel(WheelCommand::Save { draft, reply }))
            .is_err()
        {
            self.error = Some(zh!("wheel.ended").into());
            cx.notify();
            return;
        }
        self.choosing = false;
        self.error = None;
        self.saving = true;
        cx.notify();
        cx.spawn_in(w, async move |view, cx| {
            let result = rx
                .recv()
                .await
                .unwrap_or_else(|_| Err(zh!("wheel.ended").into()));
            let _ = cx.update(|w, app| {
                let _ = view.update(app, |v, cx| {
                    v.saving = false;
                    match result {
                        Ok(revision) => {
                            // A successful reply can reach this window before the published snapshot.
                            v.draft.layout.revision = revision;
                            v.draft = if v.state.wheel.revision >= revision {
                                Draft::new(&v.state.wheel)
                            } else {
                                Draft::new(&v.draft.layout)
                            };
                            v.finish_location(w, cx);
                        }
                        Err(e) => {
                            v.pending_location = None;
                            v.error = Some(e);
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }
}
