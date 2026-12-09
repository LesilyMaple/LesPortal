use super::{
    Action, Entry, Event,
    editor::{Editor, Navigation},
    fields::{Line, line},
    presentation::{column, hint, row},
    transfer::Transfer,
};
use crate::model::{Script, Source};
use gpui_kit::{
    component::{
        ActiveTheme, Disableable, Sizable,
        button::{Button, ButtonVariants},
        input::InputEvent,
        label::Label,
    },
    prelude::*,
    *,
};
use lesportal_ui::{Input, ScrollContainer};
use std::{
    rc::Rc,
    sync::{atomic::Ordering, mpsc::Sender},
};

pub struct EmbeddedHooks {
    pub run: Rc<dyn Fn(&str, u64, &mut Window, &mut App)>,
    pub shortcut: Rc<dyn Fn(&str, u64, &str, &mut Window, &mut App) -> AnyElement>,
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
    pub(super) fn send(&self, action: Action) -> Result<(), ()> {
        match self {
            Self::Standalone(tx) => tx.send(action).map_err(|_| ()),
            Self::Host(send) => send(action).then_some(()).ok_or(()),
        }
    }
}

pub(super) struct Embedded {
    hooks: EmbeddedHooks,
    pub(super) health: super::source_health::SourceHealth,
    query: Line,
    page: usize,
    keep_page_on_clear: bool,
    list_scroll: Entity<ScrollHandle>,
    text_scale: f32,
    row_focus: FocusHandle,
    pub(super) loaded: bool,
    pub(super) disconnected: bool,
    pub(super) after_save: Option<Navigation>,
    pub(super) save_run: bool,
    pub(super) delete_id: Option<String>,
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
        let query = line("", "按名称搜索脚本", w, cx);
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
            page: 0,
            keep_page_on_clear: false,
            list_scroll: cx.new(|_| ScrollHandle::new()),
            text_scale: lesportal_ui::system_text_scale(),
            row_focus: cx.focus_handle(),
            loaded: false,
            disconnected: false,
            after_save: None,
            save_run: false,
            delete_id: None,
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
                let e = self.embedded.as_mut().unwrap();
                let ack = self.pending
                    && (selected.is_some()
                        || e.delete_id
                            .as_ref()
                            .is_some_and(|id| !entries.iter().any(|entry| entry.id == *id)));
                e.loaded = true;
                self.entries = entries;
                self.profiles = profiles;
                if ack {
                    let run = e.save_run;
                    let deleted = e.delete_id.take().is_some();
                    let nav = e.after_save.take();
                    self.pending = false;
                    let saved = selected
                        .and_then(|id| self.entries.iter().find(|entry| entry.id == id).cloned());
                    if let Some(entry) = saved {
                        if run {
                            self.edit(Some(entry), Script::default(), w, cx);
                        } else {
                            self.selected = Some(entry.id);
                            self.return_to_list(w, cx);
                        }
                    } else if deleted {
                        self.selected = None;
                        self.return_to_list(w, cx);
                    }
                    if let Some(nav) = nav {
                        self.navigate_now(nav, w, cx);
                    }
                    if !deleted {
                        cx.emit(EmbeddedSignal::DraftSaved);
                    }
                } else if self.editing {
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
                            self.return_to_list(w, cx);
                        }
                    }
                }
                self.notice = notice;
                self.purge_runs();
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
                    e.delete_id = None;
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
        self.dirty(cx)
    }

    pub fn is_busy(&self) -> bool {
        self.pending || self.picking || self.transfer.busy()
    }

    pub fn save_draft(&mut self, cx: &mut Context<Self>) {
        self.save(false, cx);
        if !self.pending {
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
        self.active.store(false, Ordering::Release);
        self.pending = false;
        self.picking = false;
        self.confirmation = None;
        self.transfer = Transfer::None;
        self.notice = message;
        cx.emit(EmbeddedSignal::SaveFailed);
        cx.notify();
    }

    pub(super) fn return_to_list(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.clear_editor(w, cx);
        self.refresh_locations(cx);
        if let Some(e) = &mut self.embedded {
            let query = e.query.read(cx).value().trim().to_lowercase();
            let filtered = self
                .entries
                .iter()
                .filter(|item| item.script.name.to_lowercase().contains(&query));
            if let Some(id) = &self.selected {
                let index = filtered
                    .into_iter()
                    .position(|item| item.id == *id)
                    .or_else(|| {
                        let pos = self.entries.iter().position(|item| item.id == *id)?;
                        e.keep_page_on_clear = true;
                        e.query.update(cx, |query, cx| query.set_value("", w, cx));
                        Some(pos)
                    });
                if let Some(i) = index {
                    e.page = i / PAGE_SIZE;
                    // The toolbar is the first child, followed by the visible rows.
                    e.list_scroll.read(cx).scroll_to_item(1 + i % PAGE_SIZE);
                }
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
            let mut content = column().p(px(12.)).child(Label::new(self.notice.clone()));
            if self.editing {
                let draft = self.fields.script(cx);
                content = content
                    .child(Label::new("未保存的草稿").font_weight(FontWeight::SEMIBOLD))
                    .child(super::transfer::preview::facts(&draft, cx))
                    .when(draft.source == Source::Inline, |content| {
                        content.child(Label::new(draft.body.clone()).font_family("Consolas"))
                    })
                    .child(
                        Button::new("copy-disconnected")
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
        if self.confirmation.is_some() {
            return page.child(
                ScrollContainer::vertical(
                    column()
                        .id("embedded-script-confirm")
                        .flex_1()
                        .min_h_0()
                        .child(self.footer(cx)),
                )
                .with_scrollbar(),
            );
        }
        if self.editing {
            let back = row().flex_wrap().child(
                Button::new("script-back")
                    .ghost()
                    .label("返回脚本列表")
                    .tab_stop(true)
                    .disabled(self.is_busy())
                    .on_click(cx.listener(|v, _, w, cx| v.navigate(Navigation::List, w, cx))),
            );
            let form = column()
                .id("embedded-script-form")
                .flex_1()
                .min_h_0()
                .p(px(12.));
            if w.viewport_size().height < px(540.) {
                return page.child(
                    ScrollContainer::vertical(
                        form.child(back).child(self.form(cx)).child(self.footer(cx)),
                    )
                    .with_scrollbar(),
                );
            }
            return page
                .child(back)
                .child(ScrollContainer::vertical(form.child(self.form(cx))).with_scrollbar())
                .child(self.footer(cx));
        }
        self.embedded_list(w, cx)
    }

    fn embedded_list(&self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let e = self.embedded.as_ref().unwrap();
        let query = e.query.read(cx).value().trim().to_lowercase();
        let rows: Vec<_> = self
            .entries
            .iter()
            .filter(|item| item.script.name.to_lowercase().contains(&query))
            .collect();
        let pages = rows.len().div_ceil(PAGE_SIZE);
        let current = e.page.min(pages.saturating_sub(1));
        let disabled = self.is_busy() || self.confirmation.is_some();
        let mut content = column().gap(px(12.)).child(
            row()
                .justify_between()
                .flex_wrap()
                .child(
                    Label::new(format!("我的脚本（{}）", self.entries.len()))
                        .text_size(px(18.) * e.text_scale)
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(
                    row()
                        .flex_wrap()
                        .child(
                            Button::new("new-inline-script")
                                .primary()
                                .label("新建脚本")
                                .tab_stop(true)
                                .disabled(disabled)
                                .on_click(cx.listener(|v, _, w, cx| {
                                    v.navigate(Navigation::New(Source::Inline), w, cx)
                                })),
                        )
                        .child(self.import_button(cx))
                        .when(w.viewport_size().width >= px(840.), |bar| {
                            bar.child(self.export_button(cx))
                        })
                        .when(
                            w.viewport_size().width < px(840.) && !self.entries.is_empty(),
                            |bar| {
                                bar.child(self.choose(
                                    "script-toolbar-more",
                                    "更多",
                                    vec!["导出…".into()],
                                    None,
                                    cx,
                                    |v, _, _, cx| v.open_export(false, cx),
                                ))
                            },
                        ),
                ),
        );
        if self.entries.is_empty() {
            content = content
                .child(hint(
                    "还没有脚本。可以写一条命令，也可以导入已有脚本文件。",
                    cx,
                ))
                .child(
                    row().child(
                        Button::new("new-file-script")
                            .outline()
                            .label("引用已有文件…")
                            .tab_stop(true)
                            .disabled(disabled)
                            .on_click(cx.listener(|v, _, w, cx| {
                                v.navigate(Navigation::New(Source::File), w, cx)
                            })),
                    ),
                );
        } else {
            content = content.child(Input::new(&e.query).aria_label("按名称搜索脚本"));
            if rows.is_empty() {
                content = content.child(hint("没有匹配的脚本。", cx));
            }
        }
        if self.needs_sync {
            content = content.child(row().child(self.retry_sync_button(cx)));
        }
        if !self.notice.is_empty() {
            content = content.child(hint(self.notice.clone(), cx));
        }
        let mut viewport = column()
            .id("embedded-script-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .restrict_scroll_to_axis()
            .track_scroll(e.list_scroll.read(cx))
            .child(content);
        for entry in rows.iter().skip(current * PAGE_SIZE).take(PAGE_SIZE) {
            viewport = viewport.child(self.embedded_row(entry, w, cx));
        }
        if pages > 1 {
            let turn = |id: &'static str, label: &'static str, destination: Option<usize>| {
                Button::new(id)
                    .outline()
                    .small()
                    .label(label)
                    .tab_stop(true)
                    .disabled(destination.is_none())
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if let (Some(e), Some(p)) = (&mut v.embedded, destination) {
                            e.page = p;
                            e.list_scroll.read(cx).scroll_to_item(0);
                            cx.notify();
                        }
                    }))
            };
            viewport = viewport.child(
                row()
                    .flex_wrap()
                    .child(turn("script-prev", "上一页", current.checked_sub(1)))
                    .child(hint(format!("第 {} / {pages} 页", current + 1), cx))
                    .child(turn(
                        "script-next",
                        "下一页",
                        (current + 1 < pages).then_some(current + 1),
                    )),
            );
        }
        column().size_full().min_h_0().child(
            ScrollContainer::tracked(
                "embedded-script-list",
                Axis::Vertical,
                &e.list_scroll,
                viewport,
            )
            .with_scrollbar(),
        )
    }

    fn embedded_row(&self, item: &Entry, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let e = self.embedded.as_ref().unwrap();
        let locked = self.is_busy() || self.confirmation.is_some();
        let id = item.id.clone();
        let script = &item.script;
        let mut meta = vec![script.source.label()];
        if script.source != Source::Program {
            meta.push(script.interpreter.label());
        }
        meta.push(script.mode.label());
        if script.elevated {
            meta.push("管理员");
        }
        let mut issues = item.pending.clone();
        if let Some(reasons) = e.health.issues.get(&id) {
            for why in reasons {
                if !issues.contains(why) {
                    issues.push(why.clone());
                }
            }
        }
        let restricted = issues.iter().any(|why| why == super::TRUNCATED_DEFINITION);
        if !issues.is_empty() {
            meta.push(if restricted { "只读" } else { "待配置" });
        }
        let focus = self.selected.as_ref() == Some(&id);
        let title = Button::new(format!("edit-script-{id}"))
            .ghost()
            .tab_stop(true)
            .min_w_0()
            .max_w_full()
            .justify_start()
            .accessibility_label(format!("编辑 {}", script.name))
            .disabled(locked || restricted)
            .when(focus, |b| b.track_focus(&e.row_focus))
            .child(
                Label::new(script.name.clone())
                    .text_size(px(14.) * e.text_scale)
                    .min_w_0()
                    .whitespace_normal()
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .on_click(cx.listener({
                let id = id.clone();
                move |v, _, w, cx| v.navigate(Navigation::Select(id.clone()), w, cx)
            }));
        let run = self.run_for(&id);
        let active = run.filter(|r| r.active);
        let mut controls = row().flex_wrap();
        if let Some(r) = active {
            let execution = r.execution.clone();
            controls = controls.child(
                Button::new(format!("stop-script-{id}"))
                    .outline()
                    .small()
                    .label("停止")
                    .tab_stop(true)
                    .disabled(locked)
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if v.tx.send(Action::Stop(execution.clone())).is_ok() {
                            v.notice = "已请求停止。".into();
                        }
                        cx.notify();
                    })),
            );
        } else if !issues.is_empty() {
            if !restricted {
                controls = controls.child(
                    Button::new(format!("configure-script-{id}"))
                        .small()
                        .outline()
                        .label("去配置")
                        .tab_stop(true)
                        .disabled(locked)
                        .on_click(cx.listener({
                            let id = id.clone();
                            move |v, _, w, cx| v.navigate(Navigation::Select(id.clone()), w, cx)
                        })),
                );
            }
        } else {
            let invoke = e.hooks.run.clone();
            let revision = item.revision;
            controls = controls.child(
                Button::new(format!("run-script-{id}"))
                    .outline()
                    .small()
                    .label("运行")
                    .tab_stop(true)
                    .disabled(locked)
                    .accessibility_label(format!("运行 {}", script.name))
                    .on_click({
                        let id = id.clone();
                        move |_, w, cx| invoke(&id, revision, w, cx)
                    }),
            );
        }
        controls = controls.child((e.hooks.shortcut)(&id, item.revision, &script.name, w, cx));
        let mut choices = vec!["导出动作包…".to_owned()];
        let native = crate::filenames::native_filename(script).is_some();
        if native {
            choices.push("另存为普通脚本…".into());
        }
        choices.push("删除…".into());
        controls = controls.child(self.choose(
            format!("script-menu-{id}"),
            "更多",
            choices,
            None,
            cx,
            move |view, index, w, cx| {
                if view.is_busy() || !view.ready() {
                    return;
                }
                view.selected = Some(id.clone());
                if index == 0 || (native && index == 1) {
                    view.open_export(index == 1, cx);
                } else {
                    view.revision = view
                        .entries
                        .iter()
                        .find(|entry| entry.id == id)
                        .map_or(0, |entry| entry.revision);
                    view.navigate(Navigation::Delete, w, cx);
                }
            },
        ));
        let mut line = column()
            .py(px(8.))
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                row()
                    .flex_wrap()
                    .min_w_0()
                    .child(title)
                    .child(hint(meta.join(" · "), cx).text_size(px(13.) * e.text_scale)),
            )
            .child(controls);
        for why in issues {
            line = line.child(
                hint(why, cx)
                    .text_size(px(13.) * e.text_scale)
                    .text_color(cx.theme().danger),
            );
        }
        if let Some(r) = run {
            line = line.child(hint(r.summary.clone(), cx));
        }
        line
    }
}
