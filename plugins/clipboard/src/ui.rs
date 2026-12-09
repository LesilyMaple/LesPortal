mod history_row;
mod placement;
mod presentation;

use crate::{
    bridge::{FileChoice, Status, UiAction, UiEvent},
    data::{Clean, Item, Kind, Payload, Stats},
    native::FileCheck,
};
use gpui_kit::{
    component::input::{InputEvent, InputState},
    prelude::*,
    *,
};
use std::{
    path::PathBuf,
    sync::{Arc, mpsc::Sender},
};

pub fn run(rx: async_channel::Receiver<UiEvent>, tx: Sender<UiAction>) {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            gpui_kit::init(cx);
            gpui_kit::component::set_locale("zh-CN");
            let appearance = std::env::var_os("LESPORTAL_APPEARANCE_FILE").map(PathBuf::from);
            lesportal_ui::when_appearance_ready(appearance, cx, move |cx| {
                cx.spawn(async move |cx| {
                    let mut open: Option<(AnyWindowHandle, Entity<HistoryWindow>)> = None;
                    while let Ok(event) = rx.recv().await {
                        if matches!(event, UiEvent::Quit) {
                            break;
                        }
                        if let UiEvent::ForegroundProceed {
                            execution,
                            expected,
                        } = event
                        {
                            let prepared = open.as_ref().and_then(|(handle, view)| {
                                handle
                                    .update(cx, |_, w, cx| {
                                        view.update(cx, |v, _| v.prepare_activation(&execution, w))
                                    })
                                    .ok()
                                    .flatten()
                            });
                            if let Some((hwnd, active)) = prepared
                                && active.load(std::sync::atomic::Ordering::Acquire)
                            {
                                // WM_ACTIVATE can synchronously deliver input to GPUI.
                                // The main thread must not hold an App or Window update here.
                                let result =
                                    lesportal_ui::request_window_foreground(hwnd, expected);
                                let _ =
                                    tx.send(UiAction::ForegroundAttempted { execution, result });
                            }
                            continue;
                        }
                        cx.update(|cx| match event {
                            UiEvent::Open {
                                execution,
                                status,
                                handoff,
                            } => {
                                if handoff.as_ref().is_some_and(|active| {
                                    !active.load(std::sync::atomic::Ordering::Acquire)
                                }) {
                                    return;
                                }
                                if let Some((old, view)) = open.take() {
                                    if view.read(cx).execution == execution
                                        && old
                                            .update(cx, |_, w, _| {
                                                if handoff.is_none() {
                                                    w.activate_window();
                                                }
                                            })
                                            .is_ok()
                                    {
                                        open = Some((old, view));
                                        return;
                                    }
                                    let _ = old.update(cx, |_, w, cx| {
                                        view.update(cx, |view, _| view.closing = true);
                                        w.remove_window();
                                    });
                                }
                                let opts = WindowOptions {
                                    focus: handoff.is_none(),
                                    window_bounds: Some(WindowBounds::centered(
                                        size(px(740.), px(548.)),
                                        cx,
                                    )),
                                    window_min_size: Some(size(px(380.), px(300.))),
                                    ..Default::default()
                                };
                                let result = lesportal_ui::open_window(
                                    "剪贴板历史",
                                    opts,
                                    cx,
                                    |w, cx| {
                                        placement::position(w);
                                        cx.new(|cx| {
                                            HistoryWindow::new(
                                                execution.clone(),
                                                status,
                                                handoff.clone(),
                                                tx.clone(),
                                                w,
                                                cx,
                                            )
                                        })
                                    },
                                );
                                match result {
                                    Ok((handle, view)) => {
                                        if handoff.is_some() {
                                            let _ = handle.update(cx, |_, w, _| {
                                                let _ = tx.send(UiAction::ForegroundReady {
                                                    execution,
                                                    hwnd: placement::hwnd(w),
                                                });
                                            });
                                        }
                                        open = Some((handle, view));
                                    }
                                    Err(_) => {
                                        let _ = tx.send(UiAction::Failed {
                                            execution,
                                            stage: "WINDOW_OPEN_FAILED",
                                        });
                                    }
                                }
                            }
                            UiEvent::Close { execution } => {
                                if open
                                    .as_ref()
                                    .is_some_and(|(_, view)| view.read(cx).execution == execution)
                                    && let Some((handle, view)) = open.take()
                                {
                                    let _ = handle.update(cx, |_, w, cx| {
                                        view.update(cx, |view, _| view.closing = true);
                                        w.remove_window();
                                    });
                                }
                            }
                            event => {
                                if let Some((handle, view)) = open.as_ref() {
                                    let _ = handle.update(cx, |_, w, cx| {
                                        view.update(cx, |view, cx| view.receive(event, w, cx));
                                    });
                                }
                            }
                        });
                    }
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
        });
}

/// Keep at most one outstanding read for this view. Missing thumbnails are cached as well:
/// a deleted record or an older entry with no small preview must not schedule a read every frame.
#[derive(Default)]
struct Thumbnails {
    cache: std::collections::VecDeque<(i64, Option<Arc<Image>>)>,
    pending: Vec<i64>,
    visible_count: usize,
}

impl Thumbnails {
    fn clear(&mut self, cx: &mut App) {
        for (_, image) in self.cache.drain(..) {
            if let Some(image) = image {
                ImageSource::Image(image).remove_asset(cx);
            }
        }
        self.pending.clear();
        self.visible_count = 0;
    }

    fn image(&self, id: i64) -> Option<Arc<Image>> {
        self.cache
            .iter()
            .find(|(cached, _)| *cached == id)?
            .1
            .clone()
    }

    fn visible(&mut self, items: &[Item]) -> Vec<i64> {
        let mut missing = Vec::new();
        let mut visible = 0;
        for item in items.iter().filter(|item| item.kind == Kind::Image) {
            visible += 1;
            if let Some(index) = self.cache.iter().position(|entry| entry.0 == item.id) {
                let cached = self.cache.remove(index).expect("index from current cache");
                self.cache.push_back(cached);
            } else if self.pending.is_empty() && missing.len() < 32 {
                missing.push(item.id);
            }
        }
        // GPUI measures a single row before asking for the actual visible range.
        if items.len() > 1 {
            self.visible_count = visible;
        }
        if !missing.is_empty() {
            self.pending.clone_from(&missing);
        }
        missing
    }

    fn receive(&mut self, images: Vec<(i64, Vec<u8>)>, cx: &mut App) {
        let mut images: std::collections::HashMap<_, _> = images.into_iter().collect();
        for id in self.pending.drain(..) {
            let image = images
                .remove(&id)
                .map(|p| Arc::new(Image::from_bytes(ImageFormat::Png, p)));
            self.cache.push_back((id, image));
        }
        let limit = 48.max(self.visible_count + 1);
        while self.cache.len() > limit {
            if let Some((_, Some(image))) = self.cache.pop_front() {
                ImageSource::Image(image).remove_asset(cx);
            }
        }
    }
}

enum Preview {
    Loading,
    Text(String),
    Files(Vec<String>),
    Image(Arc<Image>),
}

enum Page {
    History,
    Details(i64, Preview),
    Settings,
    Cleaning(Clean, Option<Stats>),
    Files(Vec<FileCheck>),
}

struct HistoryWindow {
    execution: String,
    handoff: Option<Arc<std::sync::atomic::AtomicBool>>,
    attempted: bool,
    tx: Sender<UiAction>,
    status: Status,
    query: Entity<InputState>,
    text: String,
    text_scale: f32,
    kind: Option<Kind>,
    pinned_only: bool,
    seq: u64,
    loaded: bool,
    rows: Vec<Item>,
    thumbnails: Thumbnails,
    selected: Option<i64>,
    marks: Vec<(i64, Kind)>,
    multi: bool,
    page: Page,
    notice: Option<String>,
    busy: bool,
    awaiting_host: bool,
    closing: bool,
    was_active: bool,
    stats: Option<Stats>,
    scroll: UniformListScrollHandle,
}

impl HistoryWindow {
    fn new(
        execution: String,
        status: Status,
        handoff: Option<Arc<std::sync::atomic::AtomicBool>>,
        tx: Sender<UiAction>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| InputState::new(w, cx).placeholder("搜索内容、来源应用或文件路径"));
        cx.subscribe_in(&query, w, |v, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                let text = v.query.read(cx).value().to_string();
                if v.text != text {
                    v.text = text;
                    v.selected = None;
                    v.search(true);
                    cx.notify();
                }
            }
        })
        .detach();
        let this = cx.weak_entity();
        let handle = w.window_handle();
        cx.intercept_keystrokes(move |event, w, cx| {
            if w.window_handle() == handle
                && event.input_preference != InputPreference::CharacterInput
            {
                let _ = this.update(cx, |v, cx| {
                    if v.key(&event.keystroke, w, cx) {
                        cx.stop_propagation();
                        w.prevent_default();
                    }
                });
            }
        })
        .detach();
        cx.observe_window_activation(w, |v, w, cx| {
            if w.is_window_active() {
                v.was_active = true;
                let text_scale = lesportal_ui::system_text_scale();
                if text_scale != v.text_scale {
                    v.text_scale = text_scale;
                    cx.notify();
                }
                if v.handoff.is_some() {
                    v.query.read(cx).focus_handle(cx).focus(w, cx);
                }
            } else if v.was_active && !v.awaiting_host && !v.closing {
                v.cancel(w, cx);
            }
        })
        .detach();
        let view = cx.weak_entity();
        w.on_window_should_close(cx, move |_, cx| {
            let _ = view.update(cx, |v, _| v.report_close());
            true
        });
        cx.on_release(|view, cx| {
            view.release_images(cx);
        })
        .detach();
        if handoff.is_none() || placement::is_foreground(w) {
            query.read(cx).focus_handle(cx).focus(w, cx);
        }
        let mut state = Self {
            execution,
            handoff,
            attempted: false,
            tx,
            status,
            query,
            text: String::new(),
            text_scale: lesportal_ui::system_text_scale(),
            kind: None,
            pinned_only: false,
            seq: 0,
            loaded: false,
            rows: vec![],
            thumbnails: Thumbnails::default(),
            selected: None,
            marks: vec![],
            multi: false,
            page: Page::History,
            notice: None,
            busy: false,
            awaiting_host: false,
            closing: false,
            was_active: w.is_window_active(),
            stats: None,
            scroll: UniformListScrollHandle::new(),
        };
        state.search(true);
        state
    }

    fn report_close(&mut self) {
        if !self.closing {
            self.closing = true;
            let _ = self.tx.send(UiAction::Cancel {
                execution: self.execution.clone(),
            });
        }
    }

    fn cancel(&mut self, w: &mut Window, _: &mut Context<Self>) {
        self.report_close();
        w.remove_window();
    }

    fn send(&mut self, make: impl FnOnce(String) -> UiAction) {
        if self.tx.send(make(self.execution.clone())).is_err() {
            self.busy = false;
            self.awaiting_host = false;
            self.notice = Some("插件连接已关闭，请重新打开剪贴板历史。".into());
        }
    }

    fn release_images(&mut self, cx: &mut App) {
        self.thumbnails.clear(cx);
        if let Page::Details(_, Preview::Image(image)) = &self.page {
            ImageSource::Image(image.clone()).remove_asset(cx);
        }
    }

    fn search(&mut self, replace: bool) {
        self.thumbnails.pending.clear();
        if replace {
            self.loaded = false;
            self.rows.clear();
            self.notice = None;
        }
        self.seq = self.seq.wrapping_add(1);
        let (seq, kind, query) = (self.seq, self.kind, self.text.clone());
        self.send(|execution| UiAction::Search {
            execution,
            seq,
            kind,
            query,
        });
    }

    fn prepare_activation(
        &mut self,
        execution: &str,
        w: &Window,
    ) -> Option<(u64, Arc<std::sync::atomic::AtomicBool>)> {
        if self.attempted || self.closing || execution != self.execution {
            return None;
        }
        let active = self.handoff.clone()?;
        self.attempted = true;
        Some((placement::hwnd(w), active))
    }

    fn receive(&mut self, event: UiEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        match event {
            UiEvent::ForegroundConfirmed { execution } if execution == self.execution => {
                self.handoff = None;
                if placement::is_foreground(w) {
                    self.query.read(cx).focus_handle(cx).focus(w, cx);
                }
            }
            UiEvent::Listed {
                execution,
                seq,
                items,
            } if execution == self.execution && seq == self.seq => {
                self.loaded = true;
                self.rows = items
                    .into_iter()
                    .filter(|i| !self.pinned_only || i.pinned)
                    .collect();
                if !self.rows.iter().any(|r| Some(r.id) == self.selected) {
                    self.selected = self.rows.first().map(|r| r.id);
                    if self.selected.is_some() {
                        lesportal_ui::ScrollContainer::cancel(w, cx);
                        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
                    }
                }
            }
            UiEvent::Thumbnails {
                execution,
                seq,
                images,
            } if execution == self.execution && seq == self.seq => {
                self.thumbnails.receive(images, cx);
            }
            UiEvent::Detail {
                execution,
                id,
                payload,
            } if execution == self.execution => {
                if let Page::Details(current, content) = &mut self.page
                    && *current == id
                {
                    *content = match payload {
                        Payload::Text { text, .. } => Preview::Text(text),
                        Payload::Files(paths) => Preview::Files(paths),
                        Payload::Image(bytes) => {
                            Preview::Image(Arc::new(Image::from_bytes(ImageFormat::Png, bytes)))
                        }
                    };
                }
            }
            UiEvent::Status { execution, status } if execution == self.execution => {
                self.status = status;
            }
            UiEvent::Notice { execution, text } if execution == self.execution => {
                self.busy = false;
                self.awaiting_host = false;
                self.notice = Some(text);
            }
            UiEvent::RecordingNotice { execution, text } if execution == self.execution => {
                self.notice = Some(text);
            }
            UiEvent::Refresh { execution } if execution == self.execution => {
                self.search(false);
                match self.page {
                    Page::Settings => self.request_stats(Clean::All),
                    Page::Cleaning(scope, _) => self.request_stats(scope),
                    _ => {}
                }
            }
            UiEvent::Files { execution, checks } if execution == self.execution => {
                self.busy = false;
                self.notice = None;
                self.page = Page::Files(checks);
            }
            UiEvent::Stats {
                execution,
                scope,
                stats,
            } if execution == self.execution => {
                if matches!(scope, Clean::All) {
                    self.stats = Some(stats);
                }
                if let Page::Cleaning(s, value) = &mut self.page
                    && *s == scope
                {
                    *value = Some(stats);
                }
            }
            UiEvent::Written { execution } if execution == self.execution => {
                if !w.is_window_active() || !placement::is_foreground(w) {
                    self.cancel(w, cx);
                    return;
                }
                self.busy = true;
                self.awaiting_host = true;
                self.notice = Some("已写入剪贴板，正在返回原窗口…".into());
                // Arm the activation observer before Host can restore the original window.
                self.send(|execution| UiAction::ReturnFocus { execution });
            }
            _ => return,
        }
        if matches!(self.page, Page::History) && w.is_window_active() && self.busy {
            lesportal_ui::ScrollContainer::cancel(w, cx);
        }
        cx.notify();
    }

    fn request_stats(&mut self, scope: Clean) {
        self.send(|execution| UiAction::Stats { execution, scope });
    }

    fn select_kind(&mut self, kind: Option<Kind>, w: &mut Window, cx: &mut Context<Self>) {
        self.kind = kind;
        self.selected = None;
        self.search(true);
        self.query.read(cx).focus_handle(cx).focus(w, cx);
    }

    fn toggle_mark(&mut self, id: i64) {
        if let Some(i) = self.marks.iter().position(|m| m.0 == id) {
            self.marks.remove(i);
            self.notice = None;
            return;
        }
        let Some(item) = self.rows.iter().find(|r| r.id == id) else {
            return;
        };
        if item.kind == Kind::Image {
            self.notice = Some("图片只能单条使用。".into());
            return;
        }
        if self
            .marks
            .first()
            .is_some_and(|m| (m.1 == Kind::Files) != (item.kind == Kind::Files))
        {
            self.notice = Some("文件与文字需要分别合并。请先取消已选项。".into());
            return;
        }
        self.multi = true;
        self.marks.push((id, item.kind));
        self.notice = None;
    }

    fn use_items(&mut self, plain: bool, copy_only: bool, w: &Window) {
        if self.busy || self.handoff.is_some() {
            return;
        }
        let ids: Vec<_> = if self.multi && matches!(self.page, Page::History) {
            self.marks.iter().map(|m| m.0).collect()
        } else {
            self.selected.into_iter().collect()
        };
        if ids.is_empty() {
            return;
        }
        self.busy = true;
        self.notice = None;
        let hwnd = placement::hwnd(w);
        self.send(|execution| UiAction::Use {
            execution,
            ids,
            plain,
            copy_only,
            hwnd,
        });
    }

    fn details(&mut self) {
        if let Some(id) = self.selected {
            self.page = Page::Details(id, Preview::Loading);
            self.send(|execution| UiAction::Details { execution, id });
        }
    }

    fn main_page(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Page::Details(_, Preview::Image(image)) = &self.page {
            ImageSource::Image(image.clone()).remove_asset(cx);
        }
        self.page = Page::History;
        self.notice = None;
        self.query.read(cx).focus_handle(cx).focus(w, cx);
    }

    fn key(&mut self, key: &Keystroke, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.closing
            || self.query.read(cx).focus_handle(cx).is_focused(w)
                && self
                    .query
                    .update(cx, |i, cx| i.marked_text_range(w, cx).is_some())
        {
            return false;
        }
        let focused = self.query.read(cx).focus_handle(cx).is_focused(w);
        if key.key == "escape" {
            if self.busy {
                return true;
            }
            match self.page {
                Page::Cleaning(_, _) => {
                    self.page = Page::Settings;
                    self.request_stats(Clean::All);
                }
                Page::Files(_) => {
                    let hwnd = placement::hwnd(w);
                    self.send(|execution| UiAction::FilesChoice {
                        execution,
                        choice: FileChoice::Cancel,
                        hwnd,
                    });
                    self.main_page(w, cx);
                }
                Page::Details(..) | Page::Settings => self.main_page(w, cx),
                Page::History if self.multi => {
                    self.multi = false;
                    self.marks.clear();
                    self.notice = None;
                }
                Page::History if !self.text.is_empty() => {
                    self.query.update(cx, |i, cx| i.set_value("", w, cx));
                }
                Page::History => self.cancel(w, cx),
            }
        } else if !matches!(self.page, Page::History) || self.busy || !focused {
            return false;
        } else {
            match (key.key.as_str(), key.modifiers.control) {
                ("up" | "down", false) if !self.rows.is_empty() => {
                    let n = self.rows.len();
                    let i = self
                        .rows
                        .iter()
                        .position(|r| Some(r.id) == self.selected)
                        .unwrap_or(0);
                    let i = if key.key == "up" {
                        (i + n - 1) % n
                    } else {
                        (i + 1) % n
                    };
                    self.selected = Some(self.rows[i].id);
                    lesportal_ui::ScrollContainer::cancel(w, cx);
                    self.scroll.scroll_to_item(i, ScrollStrategy::Nearest);
                }
                ("f2", false) => self.details(),
                ("enter", plain) => self.use_items(plain, false, w),
                ("insert", false) | ("space", true) => {
                    if let Some(id) = self.selected {
                        self.toggle_mark(id);
                    }
                }
                _ => return false,
            }
        }
        cx.notify();
        true
    }
}
