mod list;

use super::{
    Action, Event,
    editor::{Editor, Navigation, PendingEdit},
    fields::{Line, line},
    transfer::Transfer,
};
use crate::model::{Script, Source};
use gpui_kit::{
    component::{input::InputEvent, label::Label},
    prelude::*,
    *,
};
use lesportal_ui::{
    ScrollContainer,
    design::{self, field as column, hint},
};
use std::{
    rc::Rc,
    sync::{atomic::Ordering, mpsc::Sender},
};

pub(super) const READ_ONLY_HINT: &str =
    "动作内容过大，无法编辑。请从列表行尾的「…」菜单导出或删除。";

pub struct EmbeddedHooks {
    pub supports_icons: bool,
    pub supports_icon_style: bool,
    pub supports_chords: bool,
    pub supports_system_keys: bool,
    pub record_chord: super::ChordRecorder,
    pub run: Rc<dyn Fn(&str, u64, &mut Window, &mut App)>,
    pub content_width: fn(&Window) -> Pixels,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EmbeddedSignal {
    DraftSaved,
    SaveFailed,
}

impl EventEmitter<EmbeddedSignal> for Editor {}

pub(super) enum ActionSink {
    Standalone(Sender<Action>),
    Host(Rc<dyn Fn(Action) -> bool>),
}

impl ActionSink {
    pub(super) fn disconnected(&self, owner: &str, step: &'static str) {
        match self {
            Self::Standalone(_) => crate::diagnostics::record(Some(owner), step, None, None, None),
            Self::Host(send) => {
                // Host handles reports locally even when its command queue is closed.
                send(Action::Report(owner.to_owned(), step.to_owned(), None));
            }
        }
    }

    pub(super) fn send(&self, action: Action) -> Result<(), ()> {
        match self {
            Self::Standalone(tx) => tx.send(action).map_err(|_| ()),
            Self::Host(send) => send(action).then_some(()).ok_or(()),
        }
    }
}

pub(super) struct Embedded {
    pub(super) hooks: EmbeddedHooks,
    pub(super) health: super::source_health::SourceHealth,
    query: Line,
    pending_only: bool,
    stack_through: Option<Pixels>,
    page: usize,
    keep_page_on_clear: bool,
    list_scroll: Entity<ScrollHandle>,
    pub(super) text_scale: f32,
    row_focus: FocusHandle,
    pub(super) editor_focus: FocusHandle,
    pub(super) icon_focus: FocusHandle,
    pub(super) loaded: bool,
    pub(super) disconnected: bool,
    pub(super) after_save: Option<Navigation>,
}

const PAGE_SIZE: usize = 12;

impl Editor {
    pub fn embedded(
        owner: String,
        send: Rc<dyn Fn(Action) -> bool>,
        hooks: EmbeddedHooks,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self::create(ActionSink::Host(send), w, cx);
        let query = line("", "搜索动作名称", w, cx);
        cx.subscribe_in(&query, w, |v, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                if let Some(embedded) = &mut v.embedded {
                    let cleared = embedded.query.read(cx).value().is_empty();
                    if !std::mem::take(&mut embedded.keep_page_on_clear) || !cleared {
                        embedded.page = 0;
                        embedded.list_scroll.read(cx).scroll_to_item(0);
                    }
                }
                cx.notify();
            }
        })
        .detach();
        cx.observe_window_activation(w, |v, w, cx| {
            if w.is_window_active()
                && let Some(e) = &mut v.embedded
            {
                e.text_scale = lesportal_ui::system_text_scale();
                v.refresh_locations(cx);
                cx.notify();
            }
        })
        .detach();
        view.execution = owner;
        view.active.store(true, Ordering::Release);
        view.embedded = Some(Embedded {
            hooks,
            health: Default::default(),
            query,
            pending_only: false,
            stack_through: None,
            page: 0,
            keep_page_on_clear: false,
            list_scroll: cx.new(|_| ScrollHandle::new()),
            text_scale: lesportal_ui::system_text_scale(),
            row_focus: cx.focus_handle(),
            editor_focus: cx.focus_handle().tab_stop(false),
            icon_focus: cx.focus_handle(),
            loaded: false,
            disconnected: false,
            after_save: None,
        });
        view
    }

    pub fn receive_embedded(&mut self, event: Event, w: &mut Window, cx: &mut Context<Self>) {
        if self.embedded.as_ref().is_none_or(|e| e.disconnected) {
            return;
        }
        match event {
            Event::Library {
                entries,
                profiles,
                selected,
                mut notice,
            } => {
                let dirty = self.dirty(cx);
                let ack = self.take_edit_receipt(selected.as_deref(), &entries);
                let e = self.embedded.as_mut().unwrap();
                e.loaded = true;
                self.entries = entries;
                self.profiles = profiles;
                if let Some(edit) = ack {
                    let run = matches!(edit, PendingEdit::Save { run: true, .. });
                    let deleted = matches!(edit, PendingEdit::Delete(_));
                    let mut nav = e.after_save.take();
                    let saved = selected
                        .and_then(|id| self.entries.iter().find(|entry| entry.id == id).cloned());
                    if let Some(entry) = saved {
                        if run {
                            self.edit(Some(entry), Script::default(), w, cx);
                        } else {
                            self.selected = Some(entry.id);
                            nav.get_or_insert(Navigation::List);
                        }
                    } else if deleted {
                        self.selected = None;
                        nav.get_or_insert(Navigation::List);
                    }
                    match nav {
                        Some(Navigation::List) => self.restore_list_view(w, cx),
                        Some(nav) => self.navigate_now(nav, w, cx),
                        None => {}
                    }
                    if !deleted {
                        cx.emit(EmbeddedSignal::DraftSaved);
                    }
                } else if self.editing && (dirty || !self.pending()) {
                    let current = self
                        .selected
                        .as_ref()
                        .and_then(|id| self.entries.iter().find(|entry| &entry.id == id))
                        .cloned();
                    if self.selected.is_some()
                        && current
                            .as_ref()
                            .is_none_or(|entry| entry.revision != self.revision)
                    {
                        if dirty {
                            self.detach_draft();
                            notice.push_str(" 原动作已修改或删除，当前草稿可另存为新动作。");
                        } else if let Some(entry) = current {
                            self.edit(Some(entry), Script::default(), w, cx);
                        } else {
                            self.selected = None;
                            self.restore_list_view(w, cx);
                        }
                    }
                }
                self.notice = notice;
                self.purge_runs();
                // Check the new library once, whether the editor stayed open or returned to the list.
                self.refresh_locations(cx);
                cx.notify();
            }
            Event::Imported {
                owner,
                entries,
                profiles,
                selected,
                notice,
            } if owner == self.execution && !self.dirty(cx) => {
                self.transfer = Transfer::None;
                self.entries = entries;
                self.profiles = profiles;
                self.selected = selected.or_else(|| self.selected.take());
                self.return_to_list(w, cx);
                self.notice = notice;
                cx.notify();
            }
            Event::EditFailed(message) => {
                if let Some(e) = self.embedded.as_mut() {
                    e.after_save = None;
                }
                self.receive(Event::EditFailed(message), w, cx);
                cx.emit(EmbeddedSignal::SaveFailed);
            }
            Event::Open { .. }
            | Event::Proceed { .. }
            | Event::Confirmed(_)
            | Event::Close(_)
            | Event::Quit => {}
            _ => {
                let refresh = matches!(
                    &event,
                    Event::Run { active: false, .. } | Event::Imported { .. }
                );
                self.receive(event, w, cx);
                if refresh {
                    self.refresh_locations(cx);
                }
            }
        }
    }

    pub fn has_unsaved(&self, cx: &App) -> bool {
        self.dirty(cx) || self.has_import_draft(cx)
    }

    pub fn has_import_draft(&self, cx: &App) -> bool {
        matches!(&self.transfer, Transfer::Import(panel) if panel.dirty(cx))
    }

    pub fn is_busy(&self) -> bool {
        self.pending() || self.picking || self.transfer.busy()
    }

    pub fn save_draft(&mut self, cx: &mut Context<Self>) {
        if !self.has_import_draft(cx) {
            self.save(false, cx);
        }
        if !self.pending() {
            cx.emit(EmbeddedSignal::SaveFailed);
        }
    }

    pub fn discard_draft(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.end_transfer();
        self.return_to_list(w, cx);
        cx.notify();
    }

    pub fn disconnect(&mut self, message: String, _w: &mut Window, cx: &mut Context<Self>) {
        if let Some(e) = &mut self.embedded {
            e.disconnected = true;
            e.after_save = None;
        }
        self.recording = None;
        self.icons.picker = None;
        self.active.store(false, Ordering::Release);
        self.pending_edit = None;
        self.picking = false;
        self.confirmation = None;
        if self.has_import_draft(cx) {
            self.transfer_error(message);
        } else {
            self.transfer = Transfer::None;
            self.notice = message;
        }
        cx.emit(EmbeddedSignal::SaveFailed);
        cx.notify();
    }

    pub(super) fn return_to_list(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.restore_list_view(w, cx);
        self.refresh_locations(cx);
    }

    fn restore_list_view(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.clear_editor(w, cx);
        if let Some(e) = &mut self.embedded {
            if let Some(id) = &self.selected
                && let Some(position) = self.entries.iter().position(|entry| &entry.id == id)
            {
                // A repaired entry may leave the pending set. Retain the name query
                // unless it too would hide the saved action.
                let selected = &self.entries[position];
                if e.pending_only && !e.needs_configuration(selected) {
                    e.pending_only = false;
                }
                let mut query = e.query.read(cx).value().trim().to_lowercase();
                if !selected.script.name.to_lowercase().contains(&query) {
                    e.keep_page_on_clear = true;
                    e.query.update(cx, |query, cx| query.set_value("", w, cx));
                    query.clear();
                }
                let index = self.entries[..position]
                    .iter()
                    .filter(|item| e.matches_list(item, &query))
                    .count();
                e.page = index / PAGE_SIZE;
                let offset = usize::from(e.scroll_toolbar(w));
                e.list_scroll
                    .read(cx)
                    .scroll_to_item(offset + index % PAGE_SIZE);
            }
            // Follow a keyboard user back to the same row. A pointer return
            // restores only the scroll position, without arming a row or input.
            if !w.last_input_was_keyboard() || !w.is_window_active() || self.entries.is_empty() {
                e.editor_focus.focus(w, cx);
            } else if self.selected.is_some() {
                e.row_focus.focus(w, cx);
            } else {
                e.query.focus_handle(cx).focus(w, cx);
            }
        }
    }

    pub(super) fn embedded_view(&self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let e = self.embedded.as_ref().unwrap();
        let page = column().size_full().min_h_0().gap_0();
        if e.disconnected {
            let mut content = column()
                .py(design::COMPACT_PADDING)
                .pl(design::COMPACT_PADDING)
                .child(Label::new(self.notice.clone()));
            if self.editing {
                let draft = self.fields.script(cx);
                content = content
                    .child(design::section_title("未保存的草稿", e.text_scale))
                    .child(super::transfer::preview::facts(&draft, cx))
                    .when(draft.source == Source::Inline, |content| {
                        content.child(design::code_text(
                            Label::new(draft.body.clone()),
                            e.text_scale,
                        ))
                    })
                    .child(
                        self.button("copy-disconnected")
                            .outline()
                            .label("复制草稿")
                            .tab_stop(true)
                            .on_click(cx.listener(|v, _, _, cx| {
                                if let Ok(text) = serde_json::to_string_pretty(&v.fields.script(cx))
                                {
                                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                                }
                            })),
                    );
            }
            return page.child(
                ScrollContainer::vertical(
                    div()
                        .id("disconnected-script")
                        .flex_1()
                        .min_h_0()
                        .child(content),
                )
                .with_scrollbar(),
            );
        }
        if !e.loaded {
            return page.child(hint("正在读取脚本动作…", cx));
        }
        let content = if self.editing {
            self.settings_editor(e, w, cx)
        } else {
            self.embedded_list(w, cx)
        };
        content
            .track_focus(&e.editor_focus)
            .max_w(px(1200.) * e.text_scale)
    }
}
