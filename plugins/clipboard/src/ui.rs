mod history_row;
mod hover;
mod paging;
mod panel;
mod placement;
mod presentation;
mod preview;
mod row_images;

use crate::{
    bridge::{FileChoice, PendingSearch, Status, UiAction, UiEvent},
    data::{
        Fault, Item, Kind, Payload, Terms,
        search::{Load, Results, Search},
    },
    native::FileCheck,
};
use gpui_kit::{
    component::input::{InputEvent, InputState},
    prelude::*,
    *,
};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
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
                        match event {
                            UiEvent::Open {
                                execution,
                                status,
                                handoff,
                            } => {
                                if handoff.as_ref().is_some_and(|active| {
                                    !active.load(std::sync::atomic::Ordering::Acquire)
                                }) {
                                    continue;
                                }
                                if let Some((old, view)) = open.take() {
                                    if cx.update(|cx| view.read(cx).execution == execution)
                                        && old
                                            .update(cx, |_, w, _| {
                                                if handoff.is_none() {
                                                    w.activate_window();
                                                }
                                            })
                                            .is_ok()
                                    {
                                        open = Some((old, view));
                                        continue;
                                    }
                                    let _ = old.update(cx, |_, w, cx| {
                                        view.update(cx, |view, _| view.closing = true);
                                        w.remove_window();
                                    });
                                }
                                let opening = cx.update(|cx| {
                                    let opts = WindowOptions {
                                        focus: handoff.is_none(),
                                        window_min_size: Some(size(px(380.), px(300.))),
                                        ..placement::history_options(cx)
                                    };
                                    let execution = execution.clone();
                                    let handoff = handoff.clone();
                                    let tx = tx.clone();
                                    lesportal_ui::open_floating_window(
                                        "剪贴板历史",
                                        opts,
                                        cx,
                                        move |w, cx| {
                                            cx.new(|cx| {
                                                HistoryWindow::new(
                                                    execution, status, handoff, tx, w, cx,
                                                )
                                            })
                                        },
                                    )
                                });
                                let Ok((handle, view)) = opening.await else {
                                    let _ = tx.send(UiAction::Failed {
                                        execution,
                                        stage: "WINDOW_OPEN_FAILED",
                                    });
                                    continue;
                                };
                                if let Some(active) = handoff {
                                    if !active.load(std::sync::atomic::Ordering::Acquire) {
                                        let _ = handle.update(cx, |_, w, _| w.remove_window());
                                        continue;
                                    }
                                    let Ok(hwnd) = handle.update(cx, |_, w, _| placement::hwnd(w))
                                    else {
                                        let _ = tx.send(UiAction::Failed {
                                            execution,
                                            stage: "WINDOW_OPEN_FAILED",
                                        });
                                        continue;
                                    };
                                    let _ = tx.send(UiAction::ForegroundReady { execution, hwnd });
                                }
                                open = Some((handle, view));
                            }
                            UiEvent::Close { execution } => {
                                if open.as_ref().is_some_and(|(_, view)| {
                                    cx.update(|cx| view.read(cx).execution == execution)
                                }) && let Some((handle, view)) = open.take()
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
                        }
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
    sharp: row_images::RowImages,
    cache: std::collections::VecDeque<(i64, Option<Arc<Image>>)>,
    pending: Vec<i64>,
    visible_count: usize,
}

impl Thumbnails {
    fn clear(&mut self, cx: &mut App) {
        self.sharp.clear(cx);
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
        self.visible_count = visible;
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
                .map(|bytes| lesportal_ui::design::clipboard_png(bytes));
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

// Keep the previous frame's data separate from actionable results. Only the
// renderer can see these rows, even during the debounce interval.
struct PreviousList {
    rows: Vec<Item>,
    terms: Arc<Terms>,
    selected: Option<i64>,
}

enum ListRead {
    Loading(Option<Box<PreviousList>>),
    Ready,
    Failed(String),
    Disconnected,
}

impl ListRead {
    fn previous(&self) -> Option<&PreviousList> {
        match self {
            Self::Loading(previous) => previous.as_deref(),
            _ => None,
        }
    }
}

enum Preview {
    // Only the open detail owns a strong reference. Going back or reopening
    // the same id invalidates queued reads as well as late responses.
    Loading(Arc<()>),
    Failed(String),
    Text(SharedString),
    Files(Vec<SharedString>),
    Image(Arc<Image>),
}

enum Page {
    History,
    Details(i64, Preview),
    Files(Arc<[FileCheck]>),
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
    paging: paging::Paging,
    pending_search: PendingSearch,
    valid: Arc<AtomicBool>,
    debounce: Option<Task<()>>,
    list: ListRead,
    result_filtered: bool,
    thumbnail_seq: u64,
    thumbnail_error: Option<String>,
    recording_notice: Option<String>,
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
    held_commands: std::collections::HashSet<String>,
    subpage_focus: FocusHandle,
    scroll: Entity<ScrollHandle>,
    layout: history_row::RowLayout,
    filter_actions: bool,
    hover: hover::Hover,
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
        let query = cx.new(|cx| InputState::new(w, cx).placeholder("搜索剪贴板历史…"));
        cx.subscribe_in(&query, w, |v, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                let text = v.query.read(cx).value().to_string();
                if v.text != text {
                    v.text = text;
                    v.typed(cx);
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
                    v.focus_page(w, cx);
                }
            } else {
                v.held_commands.clear();
                if v.was_active && v.handoff.is_none() && !v.awaiting_host && !v.closing {
                    v.cancel(w, cx);
                }
            }
        })
        .detach();
        let view = cx.weak_entity();
        w.on_window_should_close(cx, move |_, cx| {
            let _ = view.update(cx, |v, _| v.report_close());
            true
        });
        cx.on_release(|view, cx| {
            view.invalidate_search();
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
            paging: paging::Paging::new(""),
            pending_search: PendingSearch::default(),
            valid: Arc::new(AtomicBool::new(false)),
            debounce: None,
            list: ListRead::Loading(None),
            result_filtered: false,
            thumbnail_seq: 0,
            thumbnail_error: None,
            recording_notice: None,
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
            held_commands: Default::default(),
            subpage_focus: cx.focus_handle(),
            scroll: cx.new(|_| ScrollHandle::new()),
            layout: Default::default(),
            filter_actions: false,
            hover: Default::default(),
        };
        state.search(true);
        state
    }

    fn report_close(&mut self) {
        if !self.closing {
            self.closing = true;
            self.invalidate_search();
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
        if let Err(error) = self.tx.send(make(self.execution.clone())) {
            Fault::new("UI_CHANNEL_CLOSED").log(Some(&self.execution));
            self.busy = false;
            self.awaiting_host = false;
            let message = "请重新打开剪贴板历史。";
            match error.0 {
                UiAction::Search { .. } => self.list = ListRead::Disconnected,
                UiAction::Details { id, .. } => {
                    if let Some(content) = self.preview_mut(id) {
                        *content = Preview::Failed(message.into());
                    }
                }
                _ => self.notice = Some(message.into()),
            }
        }
    }

    fn preview_mut(&mut self, id: i64) -> Option<&mut Preview> {
        match &mut self.page {
            Page::Details(current, content) if *current == id => Some(content),
            Page::History => self.hover.content_mut(id),
            _ => None,
        }
    }

    fn release_images(&mut self, cx: &mut App) {
        self.hover.cancel(cx);
        self.thumbnails.clear(cx);
        if let Page::Details(_, Preview::Image(image)) = &self.page {
            ImageSource::Image(image.clone()).remove_asset(cx);
        }
    }

    fn invalidate_search(&mut self) {
        self.thumbnails.sharp.cancel();
        self.valid.store(false, Ordering::Release);
        self.pending_search.clear();
        self.debounce = None;
    }

    fn begin_replacement(&mut self) {
        if self.list.previous().is_none() {
            let previous =
                (!self.rows.is_empty() || matches!(self.list, ListRead::Ready)).then(|| {
                    Box::new(PreviousList {
                        rows: std::mem::take(&mut self.rows),
                        terms: self.paging.terms.clone(),
                        selected: self.selected,
                    })
                });
            self.list = ListRead::Loading(previous);
        }
        self.selected = None;
        self.paging.movement = None;
    }

    fn typed(&mut self, cx: &mut Context<Self>) {
        self.hover.cancel(cx);
        if self.text.trim().is_empty() {
            self.search(true);
            return;
        }
        // Invalidate hits and errors immediately, not when the timer fires.
        self.begin_replacement();
        self.invalidate_search();
        self.seq = self.seq.wrapping_add(1);
        self.thumbnail_seq = self.seq;
        self.notice = None;
        self.thumbnail_error = None;
        let seq = self.seq;
        self.debounce = Some(cx.spawn(async move |owner, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(50))
                .await;
            let _ = owner.update(cx, |view, cx| {
                if !view.closing && view.seq == seq {
                    view.search(true);
                    cx.notify();
                }
            });
        }));
    }

    fn search(&mut self, replace: bool) {
        if replace {
            self.begin_replacement();
            let latest = self.paging.latest;
            self.paging = paging::Paging::new(&self.text);
            self.paging.latest = latest;
            self.notice = None;
        } else if self.list.previous().is_none() {
            self.list = ListRead::Loading(None);
        }
        self.seq = self.seq.wrapping_add(1);
        let seq = self.seq;
        let extending = matches!(self.paging.load, Load::Before(_) | Load::After(_));
        // An adjacent page belongs to the same view. Don't cancel an image
        // requested by the visible rows in the very same render pass.
        if !extending {
            self.invalidate_search();
            self.valid = Arc::new(AtomicBool::new(true));
            self.thumbnail_seq = seq;
            self.thumbnails.pending.clear();
            self.thumbnail_error = None;
        }
        let valid = self.valid.clone();
        let marks = if extending {
            Vec::new()
        } else {
            self.marks.iter().map(|m| m.0).collect()
        };
        let request = Search::new(
            self.paging.terms.clone(),
            self.kind,
            self.pinned_only,
            self.paging.load,
            if extending {
                self.paging.revision
            } else {
                None
            },
            marks,
        );
        let pending = self.pending_search.clone();
        pending.put(seq, request, &valid);
        self.send(|execution| UiAction::Search {
            valid,
            execution,
            seq,
            pending,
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
                let foreground = placement::is_foreground(w);
                if self.handoff.take().is_some() {
                    // The user may have switched away after activation but before Host
                    // acknowledged it. Only a completed handoff can dismiss on blur.
                    if self.was_active && !w.is_window_active() && !foreground {
                        self.cancel(w, cx);
                        return;
                    }
                    self.request_detail();
                }
                if foreground {
                    self.focus_page(w, cx);
                }
            }
            UiEvent::Listed {
                execution,
                seq,
                result,
            } if execution == self.execution && seq == self.seq => match result {
                Err(message) => {
                    self.paging.movement = None;
                    self.list = ListRead::Failed(message);
                }
                Ok(Some(page)) if page.revision >= self.paging.latest => {
                    self.list = ListRead::Ready;
                    self.result_filtered =
                        !self.text.trim().is_empty() || self.pinned_only || self.kind.is_some();
                    self.accept(page, w, cx);
                }
                Ok(_) => self.refresh(cx),
            },
            UiEvent::RowImage {
                execution,
                seq,
                id,
                result,
            } if execution == self.execution => {
                let image = result.map(|bytes| lesportal_ui::design::clipboard_png(bytes));
                self.thumbnails.sharp.receive(seq, id, image, cx);
            }
            UiEvent::Thumbnails {
                execution,
                seq,
                result,
            } if execution == self.execution && seq == self.thumbnail_seq => {
                match result {
                    Ok(images) => {
                        self.thumbnail_error = None;
                        self.thumbnails.receive(images, cx);
                    }
                    // Keep this batch pending so the next frame cannot resubmit it.
                    Err(message) => self.thumbnail_error = Some(message),
                }
            }
            UiEvent::Detail {
                execution,
                id,
                request,
                result,
            } if execution == self.execution => {
                if let Some(content) = self.preview_mut(id)
                    && matches!(content, Preview::Loading(token) if request.ptr_eq(&Arc::downgrade(token)))
                {
                    *content = match result {
                        Err(message) => Preview::Failed(message),
                        Ok(Payload::Text { text, .. }) => Preview::Text(text.into()),
                        Ok(Payload::Files(paths)) => {
                            Preview::Files(paths.into_iter().map(SharedString::from).collect())
                        }
                        Ok(Payload::Image(bytes)) => {
                            Preview::Image(lesportal_ui::design::clipboard_png(bytes))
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
                self.recording_notice = Some(text);
            }
            UiEvent::Refresh {
                execution,
                revision,
            } if execution == self.execution => {
                self.paging.latest = revision;
                if self.paging.revision != Some(revision)
                    && !matches!(self.list, ListRead::Loading(_))
                {
                    self.refresh(cx);
                }
            }
            UiEvent::Files { execution, checks } if execution == self.execution => {
                self.busy = false;
                self.notice = None;
                self.page = Page::Files(checks);
                self.focus_page(w, cx);
            }
            UiEvent::Written { execution } if execution == self.execution => {
                if !w.is_window_active() || !placement::is_foreground(w) {
                    self.cancel(w, cx);
                    return;
                }
                self.busy = true;
                self.awaiting_host = true;
                self.notice = None;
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

    fn toggle_filter_actions(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.filter_actions = !self.filter_actions;
        self.hover.cancel(cx);
        // A collapsed action must not leave an invisible pinned-only filter.
        // Type tabs and the search field remain visible and keep their values.
        if !self.filter_actions && self.pinned_only {
            self.pinned_only = false;
            self.search(true);
        }
        self.query.read(cx).focus_handle(cx).focus(w, cx);
    }

    fn select_kind(&mut self, kind: Option<Kind>, cx: &mut Context<Self>) {
        self.hover.cancel(cx);
        self.kind = kind;
        self.search(true);
    }

    fn set_multi(&mut self, enabled: bool, w: &mut Window, cx: &mut Context<Self>) {
        self.hover.cancel(cx);
        self.multi = enabled;
        if !enabled {
            self.marks.clear();
        }
        self.notice = None;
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
        self.use_items_at(
            plain,
            copy_only,
            w,
            self.paging.revision.unwrap_or_default(),
        );
    }

    fn use_items_at(&mut self, plain: bool, copy_only: bool, w: &Window, revision: u64) {
        if self.busy || self.handoff.is_some() || self.list.previous().is_some() {
            return;
        }
        let combine = self.multi && matches!(self.page, Page::History);
        let ids: Vec<_> = if combine {
            self.marks.iter().map(|m| m.0).collect()
        } else {
            match self.page {
                Page::Details(id, _) => vec![id],
                _ => self.selected.into_iter().collect(),
            }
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
            revision,
            // Keyboard and multi-selection controls must agree even for one marked rich-text item.
            plain: plain || combine,
            copy_only,
            hwnd,
        });
    }

    // The search field is not mounted on subpages. Keep key releases routed
    // through the panel even after F2 or Enter replaces the focused field.
    fn focus_page(&self, w: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.page, Page::History) {
            self.query.read(cx).focus_handle(cx).focus(w, cx);
        } else {
            self.subpage_focus.focus(w, cx);
        }
    }

    fn details(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.selected {
            self.page = Page::Details(id, Preview::Loading(Arc::new(())));
            self.focus_page(w, cx);
            if self.handoff.is_none() {
                self.request_detail();
            }
        }
    }

    // The session drops detail actions before foreground confirmation. Only
    // start a deferred read if the user is still on that loading page.
    fn request_detail(&mut self) {
        if let Page::Details(id, Preview::Loading(token)) = &self.page {
            let id = *id;
            let request = Arc::downgrade(token);
            self.send(|execution| UiAction::Details {
                execution,
                id,
                request,
            });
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
        // The pre-binding interceptor has no KeyDownEvent::is_held. A consumed
        // command stays consumed across page, selection and modifier changes.
        if self.held_commands.contains(&key.key) {
            return true;
        }
        let handled = self.handle_key(key, w, cx);
        if handled && !matches!(key.key.as_str(), "up" | "down") {
            self.held_commands.insert(key.key.clone());
        }
        handled
    }

    fn handle_key(&mut self, key: &Keystroke, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.closing
            || self.query.read(cx).focus_handle(cx).is_focused(w)
                && self
                    .query
                    .update(cx, |i, cx| i.marked_text_range(w, cx).is_some())
        {
            return false;
        }
        let focused = self.query.read(cx).focus_handle(cx).is_focused(w);
        if key.key == "escape" && self.hover.visible() {
            self.hover.cancel(cx);
            cx.notify();
            return true;
        }
        if key.key == "escape" {
            if self.busy {
                return true;
            }
            match self.page {
                Page::Files(_) => {
                    let hwnd = placement::hwnd(w);
                    self.send(|execution| UiAction::FilesChoice {
                        execution,
                        choice: FileChoice::Cancel,
                        hwnd,
                    });
                    self.main_page(w, cx);
                }
                Page::Details(..) => self.main_page(w, cx),
                Page::History if self.multi => self.set_multi(false, w, cx),
                Page::History if !self.text.is_empty() => {
                    self.query.update(cx, |i, cx| i.set_value("", w, cx));
                    self.query.read(cx).focus_handle(cx).focus(w, cx);
                }
                Page::History if self.kind.is_some() || self.pinned_only => {
                    self.filter_actions = false;
                    self.pinned_only = false;
                    self.select_kind(None, cx);
                    self.query.read(cx).focus_handle(cx).focus(w, cx);
                }
                Page::History if self.filter_actions => self.toggle_filter_actions(w, cx),
                Page::History => self.cancel(w, cx),
            }
        } else if !matches!(self.page, Page::History) || self.busy || !focused {
            return false;
        } else {
            match (key.key.as_str(), key.modifiers.control) {
                ("up" | "down", false) if !self.rows.is_empty() => {
                    self.navigate(key.key == "up", w, cx);
                }
                ("enter" | "f2" | "insert", _) | ("space", true)
                    if self.paging.movement.is_some() =>
                {
                    return true;
                }
                ("f2", false) => self.details(w, cx),
                ("enter", plain) => {
                    // Scrolling does not transfer the keyboard selection. Reveal an
                    // offscreen result before allowing Enter to use it.
                    if !self.multi
                        && let Some(i) = self.rows.iter().position(|r| Some(r.id) == self.selected)
                        && !self.layout.in_view(i, self.scroll.read(cx))
                    {
                        lesportal_ui::ScrollContainer::cancel(w, cx);
                        self.layout.reveal(i);
                    } else {
                        self.use_items(plain, false, w);
                    }
                }
                ("insert", false) | ("space", true) => {
                    if let Some(id) = self.selected {
                        self.toggle_mark(id);
                    }
                }
                _ => return false,
            }
        }
        self.hover.cancel(cx);
        cx.notify();
        true
    }
}
