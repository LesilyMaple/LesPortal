mod actions;
mod placement;
mod presentation;
mod reading;
mod toolbar;

use crate::{
    bridge::{RequestError, Source, UiAction, UiEvent},
    translation::{Direction, Translation, TranslationError, input_too_long},
};
use gpui_kit::{
    component::input::{InputEvent, TextareaState},
    prelude::*,
    *,
};
use lesportal_translation_preferences::{ReadingPalette, ReadingPreferences, Sources};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
};

type Handoff = Option<Arc<AtomicBool>>;
type OpenWindow = (AnyWindowHandle, Entity<TranslationWindow>);

struct PendingHandoff {
    execution: String,
    active: Arc<AtomicBool>,
    attempted: bool,
}

impl PendingHandoff {
    fn new(execution: &str, active: Arc<AtomicBool>) -> Self {
        Self {
            execution: execution.to_owned(),
            active,
            attempted: false,
        }
    }

    fn ready(&self, tx: &Sender<UiAction>, w: &Window) {
        let _ = tx.send(UiAction::ForegroundReady {
            execution: self.execution.clone(),
            hwnd: lesportal_ui::foreground_window_handle(w),
        });
    }
}

pub fn run(rx: async_channel::Receiver<UiEvent>, tx: Sender<UiAction>) {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            gpui_kit::init(cx);
            gpui_kit::component::set_locale("zh-CN");
            // This process owns only the translation window. Its reading palette
            // determines the Kit mode independently of the host's appearance file.
            lesportal_ui::when_appearance_ready(None, cx, move |cx| {
                cx.spawn(async move |cx| {
                    let mut open: Option<OpenWindow> = None;
                    while let Ok(event) = rx.recv().await {
                        match event {
                            UiEvent::Quit => break,
                            UiEvent::Open {
                                execution,
                                text,
                                handoff,
                            } => {
                                if handoff
                                    .as_ref()
                                    .is_some_and(|active| !active.load(Ordering::Acquire))
                                {
                                    continue;
                                }
                                let _ = restore_window(open.as_ref(), None, cx);
                                open_for(&mut open, &tx, execution, text, handoff, cx).await;
                            }
                            UiEvent::Refocus {
                                owner,
                                execution,
                                handoff,
                                active,
                            } => {
                                if !active.load(Ordering::Acquire) {
                                    continue;
                                }
                                let refocused = restore_window(open.as_ref(), Some(&owner), cx)
                                    .is_some_and(|(handle, view)| {
                                        handle
                                            .update(cx, |_, w, cx| {
                                                view.update(cx, |v, cx| {
                                                    v.refocus(&execution, handoff, active, w, cx)
                                                })
                                            })
                                            .unwrap_or(false)
                                    });
                                if !refocused {
                                    let _ = tx.send(UiAction::Failed {
                                        execution,
                                        step: "WINDOW_REFOCUS_FAILED",
                                        system_code: None,
                                    });
                                }
                            }
                            UiEvent::ForegroundProceed {
                                execution,
                                expected,
                            } => {
                                let target = open.as_ref().and_then(|(handle, view)| {
                                    handle
                                        .update(cx, |_, w, cx| {
                                            view.update(cx, |v, _| v.take_target(&execution, w))
                                        })
                                        .ok()
                                        .flatten()
                                });
                                if let Some((hwnd, active)) = target
                                    && active.load(Ordering::Acquire)
                                {
                                    // Activation synchronously delivers window messages. Release the GPUI borrow first.
                                    let result =
                                        lesportal_ui::request_window_foreground(hwnd, expected);
                                    let _ = tx
                                        .send(UiAction::ForegroundAttempted { execution, result });
                                }
                            }
                            UiEvent::Close { execution } => cx.update(|cx| {
                                if open
                                    .as_ref()
                                    .is_some_and(|(_, v)| v.read(cx).execution == execution)
                                    && let Some((handle, view)) = open.take()
                                {
                                    let _ = handle.update(cx, |_, w, cx| {
                                        view.update(cx, |v, _| v.closing = true);
                                        w.remove_window();
                                    });
                                }
                            }),
                            event => {
                                if let Some((handle, view)) = &open {
                                    let _ = handle.update(cx, |_, w, cx| {
                                        view.update(cx, |v, cx| v.receive(event, w, cx));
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

fn restore_window<'a>(
    open: Option<&'a OpenWindow>,
    owner: Option<&str>,
    cx: &mut AsyncApp,
) -> Option<&'a OpenWindow> {
    let window @ (handle, view) = open?;
    let hwnd = handle
        .update(cx, |_, w, cx| {
            let v = view.read(cx);
            (!v.closing && owner.is_none_or(|owner| v.execution == owner))
                .then(|| lesportal_ui::foreground_window_handle(w))
        })
        .ok()??;
    // Restoring can synchronously deliver native resize messages to GPUI.
    placement::restore_if_minimized(hwnd).then_some(window)
}

async fn open_for(
    open: &mut Option<OpenWindow>,
    tx: &Sender<UiAction>,
    execution: String,
    text: Option<String>,
    handoff: Handoff,
    cx: &mut AsyncApp,
) {
    if handoff
        .as_ref()
        .is_some_and(|active| !active.load(Ordering::Acquire))
    {
        return;
    }
    let text = text.map(SharedString::from);
    if let Some((handle, view)) = open
        && handle
            .update(cx, |_, w, cx| {
                view.update(cx, |v, cx| {
                    if v.closing {
                        return false;
                    }
                    v.prepare_open(execution.clone(), text.as_ref(), handoff.clone(), w, cx);
                    v.finish_open(w, cx);
                    true
                })
            })
            .unwrap_or(false)
    {
        return;
    }
    *open = None;
    let result = cx
        .update(|cx| {
            let options = WindowOptions {
                focus: handoff.is_none(),
                window_min_size: Some(size(px(600.), px(480.))),
                ..lesportal_ui::pointer_window_options(
                    size(px(900.), px(700.)),
                    lesportal_ui::PointerPlacement::Center,
                    cx,
                )
            };
            let tx = tx.clone();
            let execution = execution.clone();
            let handoff = handoff.clone();
            lesportal_ui::open_floating_window("翻译", options, cx, move |w, cx| {
                // The window draws before open_window resolves. Its first layout
                // already needs the configured result columns and the input text.
                let view = cx.new(|cx| TranslationWindow::new(tx, w, cx));
                view.update(cx, |v, cx| {
                    v.prepare_open(execution, text.as_ref(), handoff, w, cx)
                });
                view
            })
        })
        .await;
    if handoff
        .as_ref()
        .is_some_and(|active| !active.load(Ordering::Acquire))
    {
        if let Ok((handle, _)) = result {
            let _ = handle.update(cx, |_, w, _| w.remove_window());
        }
        return;
    }
    let result = result.and_then(|(handle, view)| {
        handle.update(cx, |_, w, cx| {
            view.update(cx, |v, cx| v.finish_open(w, cx));
        })?;
        Ok((handle, view))
    });
    match result {
        Ok(window) => *open = Some(window),
        Err(error) => {
            let _ = tx.send(UiAction::Failed {
                execution,
                step: "WINDOW_OPEN_FAILED",
                system_code: error
                    .downcast_ref::<std::io::Error>()
                    .and_then(|e| e.raw_os_error())
                    .map(|n| n as u32),
            });
        }
    }
}

#[derive(Default)]
enum ResultView {
    #[default]
    Idle,
    Loading,
    Ready(Translation),
    Text(String),
    Error(RequestError),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Submission {
    Busy,
    Translate,
    Retry,
    TranslateAgain,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditorMode {
    Editing,
    Preview,
    // Only the disclosure changes these two explicit choices.
    Expanded,
    Folded,
}

impl EditorMode {
    fn compact(self) -> bool {
        matches!(self, Self::Preview | Self::Folded)
    }
}

// A new copy replaces the checkmark and cancels the previous deadline.
struct CopyFeedback {
    provider: Source,
    index: Option<usize>,
    _clear: Task<()>,
}

#[derive(Default)]
struct ResultPanel {
    result: ResultView,
    request: u64,
    notice: Option<&'static str>,
    collapsed: bool,
}

struct TranslationWindow {
    tx: Sender<UiAction>,
    execution: String,
    selected: Sources,
    reading: ReadingPreferences,
    preference_read_failed: bool,
    input: Entity<TextareaState>,
    source: SharedString,
    input_error: Option<&'static str>,
    direction: Direction,
    editor_mode: EditorMode,
    input_hovered: bool,
    input_focus_retained: bool,
    pinned: bool,
    window_error: Option<&'static str>,
    comparison: Option<Source>,
    results_scroll: Entity<ScrollHandle>,
    result_rows: Option<presentation::ResultRows>,
    reading_target: Option<Source>,
    show_ai_help: bool,
    copied: Option<CopyFeedback>,
    hovered_result: Option<Source>,
    panels: [ResultPanel; Source::ALL.len()],
    handoff: Option<PendingHandoff>,
    submit_on_open: bool,
    submit_held: bool,
    closing: bool,
}

impl TranslationWindow {
    fn refocus(
        &mut self,
        execution: &str,
        handoff: bool,
        active: Arc<AtomicBool>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.closing || !active.load(Ordering::Acquire) {
            return false;
        }
        self.refresh_preferences(cx);
        // The active translation and its parent remain attached to this window.
        if handoff {
            let pending = PendingHandoff::new(execution, active);
            pending.ready(&self.tx, w);
            self.handoff = Some(pending);
        } else {
            w.activate_window();
            self.focus_input(w, cx);
            let _ = self.tx.send(UiAction::Refocused {
                execution: execution.to_owned(),
            });
        }
        true
    }

    fn new(tx: Sender<UiAction>, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(w, cx)
                .auto_grow(2, 4)
                .soft_wrap(true)
                .placeholder("输入中文或英文")
        });
        cx.subscribe_in(&input, w, |v, _, event: &InputEvent, w, cx| {
            match event {
                InputEvent::Focus => {
                    if !v.input_focus_retained && v.editor_mode == EditorMode::Preview {
                        v.set_editor_mode(EditorMode::Editing, cx);
                    }
                    v.input_focus_retained = true;
                }
                InputEvent::Blur => {
                    // Deactivating the window can emit Blur without moving the
                    // focus inside it. Retain the user's editing state then.
                    if !v.input.read(cx).focus_handle(cx).is_focused(w) {
                        v.input_focus_retained = false;
                        if !v.all_idle() {
                            v.preview_input(cx);
                        }
                    }
                }
                InputEvent::Change if v.sync_source(cx) => {}
                _ => return,
            }
            cx.notify();
        })
        .detach();
        cx.observe_window_activation(w, |v, w, cx| {
            if !w.is_window_active() {
                v.submit_held = false;
            } else if !v.closing && !v.execution.is_empty() {
                v.refresh_preferences(cx);
            }
        })
        .detach();
        let view = cx.weak_entity();
        let handle = w.window_handle();
        cx.intercept_keystrokes(move |event, w, cx| {
            if w.window_handle() == handle
                && event.input_preference != InputPreference::CharacterInput
            {
                let _ = view.update(cx, |v, cx| {
                    if v.key(&event.keystroke, w, cx) {
                        cx.stop_propagation();
                        w.prevent_default();
                    }
                });
            }
        })
        .detach();
        let view = cx.weak_entity();
        w.on_window_should_close(cx, move |_, cx| {
            let _ = view.update(cx, |v, _| v.close());
            true
        });
        Self {
            tx,
            execution: String::new(),
            selected: Sources::default(),
            reading: ReadingPreferences::default(),
            preference_read_failed: false,
            input,
            source: SharedString::default(),
            input_error: None,
            direction: Direction::Auto,
            editor_mode: EditorMode::Editing,
            input_hovered: false,
            input_focus_retained: false,
            pinned: false,
            window_error: None,
            comparison: None,
            results_scroll: cx.new(|_| ScrollHandle::new()),
            result_rows: None,
            reading_target: None,
            show_ai_help: false,
            copied: None,
            hovered_result: None,
            panels: std::array::from_fn(|_| ResultPanel::default()),
            handoff: None,
            submit_on_open: false,
            submit_held: false,
            closing: false,
        }
    }

    fn prepare_open(
        &mut self,
        execution: String,
        text: Option<&SharedString>,
        handoff: Handoff,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = text.filter(|s| !s.trim().is_empty());
        if self.execution != execution || text.is_some() {
            self.invalidate_all();
        }
        self.submit_on_open = false;
        self.execution = execution;
        self.preference_read_failed = false;
        self.refresh_preferences(cx);
        self.handoff = handoff.map(|active| PendingHandoff::new(&self.execution, active));
        if let Some(text) = text {
            self.preview_input(cx);
            let compact = self.editor_mode.compact();
            self.input.update(cx, |field, cx| {
                field.set_value(text, w, cx);
                // A compact prefill should show the beginning of a long selection.
                let caret = if compact { 0 } else { field.text().len() };
                field.set_selected_range(caret..caret, cx);
            });
            self.input_error = None;
            // Keep the editor authoritative when it normalizes a prefill.
            let input = self.input.read(cx);
            self.set_source(if input.text() == text.as_str() {
                text.clone()
            } else {
                input.value()
            });
            self.submit_on_open = true;
        }
    }

    // Opening with a selection keeps keyboard input ready. Only a user
    // entering the field (Tab, a click or an edit) should expand a preview.
    fn focus_input(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.input_focus_retained = true;
        self.input.read(cx).focus_handle(cx).focus(w, cx);
    }

    // Only acknowledge foreground handoff or submit after the cancellation check.
    fn finish_open(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(pending) = &self.handoff {
            pending.ready(&self.tx, w);
        } else {
            w.activate_window();
            self.focus_input(w, cx);
            self.submit_prefill(cx);
        }
        cx.notify();
    }

    fn opening(&self) -> bool {
        self.handoff
            .as_ref()
            .is_some_and(|h| h.execution == self.execution)
    }

    fn submit_prefill(&mut self, cx: &mut Context<Self>) {
        self.sync_source(cx);
        if std::mem::take(&mut self.submit_on_open) {
            self.submit(cx);
        }
    }

    fn take_target(&mut self, execution: &str, w: &Window) -> Option<(u64, Arc<AtomicBool>)> {
        let handoff = self.handoff.as_mut()?;
        if self.closing || handoff.attempted || handoff.execution != execution {
            return None;
        }
        handoff.attempted = true;
        Some((
            lesportal_ui::foreground_window_handle(w),
            handoff.active.clone(),
        ))
    }

    fn receive(&mut self, event: UiEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        match event {
            UiEvent::ForegroundConfirmed { execution }
                if self
                    .handoff
                    .as_ref()
                    .is_some_and(|h| h.execution == execution) =>
            {
                self.handoff = None;
                if placement::is_foreground(w) {
                    self.focus_input(w, cx);
                }
                if execution == self.execution {
                    self.submit_prefill(cx);
                }
            }
            UiEvent::EndRefocus { execution }
                if self
                    .handoff
                    .as_ref()
                    .is_some_and(|h| h.execution == execution) =>
            {
                self.handoff = None;
            }
            UiEvent::Translated {
                execution,
                request,
                result,
            } if self.accepts(Source::Ai, &execution, request) => {
                if self.sync_source(cx) {
                    cx.notify();
                    return;
                }
                self.panel_mut(Source::Ai).result = match result {
                    Ok(value) => ResultView::Ready(value),
                    Err(message) => ResultView::Error(message),
                };
            }
            UiEvent::LookedUp {
                execution,
                request,
                provider,
                result,
            } if self.accepts(provider, &execution, request) => {
                if self.sync_source(cx) {
                    cx.notify();
                    return;
                }
                self.panel_mut(provider).result = match result {
                    Ok(text) => ResultView::Text(text),
                    Err(message) => ResultView::Error(message),
                };
            }
            _ => return,
        }
        cx.notify();
    }

    fn panel(&self, provider: Source) -> &ResultPanel {
        &self.panels[provider as usize]
    }

    fn panel_mut(&mut self, provider: Source) -> &mut ResultPanel {
        &mut self.panels[provider as usize]
    }

    fn selected(&self, provider: Source) -> bool {
        self.selected.enabled(provider)
    }

    fn accepts(&self, provider: Source, execution: &str, request: u64) -> bool {
        let panel = self.panel(provider);
        self.execution == execution
            && self.selected(provider)
            && panel.request == request
            && matches!(panel.result, ResultView::Loading)
    }

    fn preferences_dir() -> std::io::Result<PathBuf> {
        std::env::var_os("LESPORTAL_PLUGIN_DATA_DIR")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| std::io::Error::other("缺少翻译插件数据目录"))
    }

    fn refresh_preferences(&mut self, cx: &mut Context<Self>) {
        // Keep the last readable palette on a transient read error. A display
        // preference must never select, reset or submit a translation source.
        if let Ok(reading) = Self::preferences_dir().and_then(|dir| ReadingPreferences::load(&dir))
            && self.reading != reading
        {
            self.reading = reading;
            cx.notify();
        }
        let current = lesportal_ui::Appearance::current();
        let appearance = lesportal_ui::Appearance {
            mode: match self.reading.palette {
                ReadingPalette::SoftLight => lesportal_ui::Mode::Light,
                ReadingPalette::SoftDark | ReadingPalette::StandardDark => lesportal_ui::Mode::Dark,
            },
            material: lesportal_ui::MaterialPreference::Solid,
            ..current
        };
        if appearance != current {
            appearance.apply(cx);
        }
        self.refresh_sources(cx);
    }

    fn refresh_sources(&mut self, cx: &mut Context<Self>) {
        let settings = Self::preferences_dir().and_then(|dir| Sources::load(&dir));
        let failed = settings.is_err();
        let selected = match settings {
            Ok(selected) => selected,
            Err(error) => {
                if !self.preference_read_failed {
                    self.report(
                        &self.execution,
                        "PREFS_READ_FAILED",
                        error.raw_os_error().map(|n| n as u32),
                    );
                }
                Sources::NONE
            }
        };
        if selected != self.selected || failed != self.preference_read_failed {
            for provider in Source::ALL {
                if self.selected(provider) && !selected.enabled(provider) {
                    self.invalidate(provider);
                }
            }
            self.selected = selected;
            self.result_rows = None;
            self.reading_target = None;
            if self
                .comparison
                .is_some_and(|provider| !selected.enabled(provider))
            {
                self.comparison = None;
            }
            self.preference_read_failed = failed;
            cx.notify();
        }
    }

    fn invalidate_all(&mut self) {
        self.submit_on_open = false;
        self.result_rows = None;
        for provider in Source::ALL {
            self.invalidate(provider);
        }
    }

    fn invalidate(&mut self, provider: Source) {
        if self.hovered_result == Some(provider) {
            self.hovered_result = None;
        }
        if provider == Source::Ai {
            self.show_ai_help = false;
        }
        if self.reading_target == Some(provider) {
            self.reading_target = None;
        }
        if self
            .copied
            .as_ref()
            .is_some_and(|copy| copy.provider == provider)
        {
            self.copied = None;
        }
        let panel = self.panel(provider);
        if matches!(panel.result, ResultView::Loading) {
            let _ = self.tx.send(UiAction::CancelRequest {
                execution: self.execution.clone(),
                provider,
                request: panel.request,
            });
        }
        let panel = self.panel_mut(provider);
        panel.request = panel.request.wrapping_add(1);
        panel.notice = None;
        panel.collapsed = false;
        panel.result = ResultView::Idle;
    }

    fn can_retry(&self, provider: Source) -> bool {
        self.selected(provider)
            && self.input_error.is_none()
            && matches!(&self.panel(provider).result, ResultView::Error(error) if error.retryable)
    }

    fn set_source(&mut self, value: SharedString) {
        let too_long = input_too_long(&value);
        if too_long && self.input_error.is_none() {
            self.report(&self.execution, "INPUT_TOO_LONG", None);
        }
        self.input_error = too_long.then(|| TranslationError::TooLong.message());
        self.source = value;
    }

    fn sync_source(&mut self, cx: &mut Context<Self>) -> bool {
        // value() materializes the entire rope. Compare borrowed chunks first
        // for unchanged submissions, replies, copies and retries.
        let input = self.input.read(cx);
        if input.text() == self.source.as_str() {
            return false;
        }
        self.set_source(input.value());
        if self.editor_mode == EditorMode::Preview {
            self.set_editor_mode(EditorMode::Editing, cx);
        }
        self.invalidate_all();
        true
    }

    // Input and direction changes invalidate their affected panels. Enabling
    // another source also leaves just that panel idle, so do not send the
    // same text to a completed source a second time to fill the new panel.
    fn submission(&self) -> Submission {
        let mut idle = false;
        let mut retry = false;
        for provider in Source::ALL {
            if self.selected(provider) {
                match self.panel(provider).result {
                    ResultView::Loading => return Submission::Busy,
                    ResultView::Idle => idle = true,
                    _ => retry |= self.can_retry(provider),
                }
            }
        }
        if idle || self.selected == Sources::NONE {
            Submission::Translate
        } else if retry {
            Submission::Retry
        } else {
            Submission::TranslateAgain
        }
    }

    fn all_idle(&self) -> bool {
        Source::ALL
            .into_iter()
            .all(|s| !self.selected(s) || matches!(self.panel(s).result, ResultView::Idle))
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.closing || self.opening() {
            return;
        }
        self.refresh_sources(cx);
        self.sync_source(cx);
        if self.input_error.is_some() {
            cx.notify();
            return;
        }
        let submission = self.submission();
        // Partial fills and retries keep the reader's position in completed results.
        if submission == Submission::TranslateAgain || self.all_idle() {
            self.results_scroll = cx.new(|_| ScrollHandle::new());
            self.result_rows = None;
        }
        for provider in Source::ALL {
            if !self.selected(provider) {
                continue;
            }
            let send = match submission {
                Submission::Busy => return,
                Submission::Translate => matches!(self.panel(provider).result, ResultView::Idle),
                Submission::Retry => self.can_retry(provider),
                Submission::TranslateAgain => true,
            };
            if send {
                self.submit_to(provider);
            }
        }
        // Kit buttons and Ctrl+Enter can submit without blurring the input.
        // Switch once on submission, never when late responses arrive.
        if !self.all_idle() {
            self.preview_input(cx);
        }
        cx.notify();
    }

    fn report(&self, execution: &str, step: &'static str, system_code: Option<u32>) {
        if self
            .tx
            .send(UiAction::Report {
                execution: execution.to_owned(),
                step,
                system_code,
            })
            .is_err()
        {
            crate::session::record_ui_failure(execution, step, system_code);
        }
    }

    fn submit_to(&mut self, provider: Source) {
        if self.input_error.is_some() || self.source.trim().is_empty() {
            return;
        }
        self.invalidate(provider);
        let request = self.panel(provider).request;
        let result = if self
            .tx
            .send(UiAction::Translate {
                execution: self.execution.clone(),
                request,
                provider,
                source: self.source.to_string(),
                direction: self.direction,
            })
            .is_ok()
        {
            ResultView::Loading
        } else {
            crate::session::record_ui_failure(&self.execution, "TRANSLATE_DISCONNECTED", None);
            ResultView::Error(RequestError::new("请重新打开翻译窗口。", false))
        };
        self.panel_mut(provider).result = result;
    }

    fn close(&mut self) {
        if !self.closing {
            self.closing = true;
            self.invalidate_all();
            let _ = self.tx.send(UiAction::Close {
                execution: self.execution.clone(),
            });
        }
    }

    fn key(&mut self, key: &Keystroke, w: &mut Window, cx: &mut Context<Self>) -> bool {
        // Interceptors run before the editor binding and don't expose is_held.
        // Releasing Ctrl before Enter must not turn repeats into new lines.
        if self.submit_held && key.key == "enter" {
            return true;
        }
        let submit = key.key == "enter"
            && key.modifiers.control
            && !key.modifiers.shift
            && !key.modifiers.alt
            && !key.modifiers.platform;
        if self.closing || (!submit && key.key != "escape") {
            return false;
        }
        if self.input.read(cx).focus_handle(cx).is_focused(w)
            && self
                .input
                .update(cx, |v, cx| v.marked_text_range(w, cx).is_some())
        {
            return false;
        }
        if submit {
            self.submit_held = true;
            if w.focused(cx).is_none() {
                self.focus_input(w, cx);
            }
            self.submit(cx);
        } else {
            self.close();
            w.remove_window();
        }
        true
    }
}
