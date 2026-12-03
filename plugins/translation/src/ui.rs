mod actions;
mod placement;
mod presentation;

use crate::{
    bridge::{Source, UiAction, UiEvent},
    translation::{Direction, MAX_INPUT_UTF16, Translation},
    youdao::{Entry, LookupResult},
};
use gpui_kit::{
    component::input::{InputEvent, TextareaState},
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

type Handoff = Option<Arc<AtomicBool>>;
type OpenWindow = (AnyWindowHandle, Entity<TranslationWindow>);

struct PendingHandoff {
    execution: String,
    active: Arc<AtomicBool>,
    attempted: bool,
}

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
                    let mut open: Option<OpenWindow> = None;
                    while let Ok(event) = rx.recv().await {
                        match event {
                            UiEvent::Quit => break,
                            UiEvent::Open {
                                execution,
                                source,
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
                                cx.update(|cx| {
                                    open_for(&mut open, &tx, execution, source, text, handoff, cx)
                                });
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

fn open_for(
    open: &mut Option<OpenWindow>,
    tx: &Sender<UiAction>,
    execution: String,
    provider: Source,
    text: Option<String>,
    handoff: Handoff,
    cx: &mut App,
) {
    if handoff
        .as_ref()
        .is_some_and(|active| !active.load(Ordering::Acquire))
    {
        return;
    }
    if let Some((handle, view)) = open
        && !view.read(cx).closing
        && handle
            .update(cx, |_, w, cx| {
                view.update(cx, |v, cx| {
                    v.begin_open(
                        execution.clone(),
                        provider,
                        text.as_deref(),
                        handoff.clone(),
                        w,
                        cx,
                    );
                });
            })
            .is_ok()
    {
        return;
    }
    let options = WindowOptions {
        focus: handoff.is_none(),
        window_bounds: Some(WindowBounds::centered(placement::size(), cx)),
        window_min_size: Some(size(px(340.), px(330.))),
        ..Default::default()
    };
    let result = lesportal_ui::open_window("翻译", options, cx, |w, cx| {
        placement::center_on_pointer_display(w);
        cx.new(|cx| TranslationWindow::new(tx.clone(), w, cx))
    });
    let result = result.and_then(|(handle, view)| {
        handle.update(cx, |_, w, cx| {
            view.update(cx, |v, cx| {
                v.begin_open(execution.clone(), provider, text.as_deref(), handoff, w, cx)
            });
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

enum ResultView {
    Idle,
    Loading(u64),
    Ready(Translation),
    Entry(Entry),
    NotFound,
    NoTranslation,
    Error(String),
}

struct OperationNotice {
    message: &'static str,
    failed: bool,
}

fn entry_has_dictionary_data(entry: &Entry) -> bool {
    !entry.meanings.is_empty()
        || !entry.examples.is_empty()
        || entry.uk_phonetic.is_some()
        || entry.us_phonetic.is_some()
        || entry.phonetic.is_some()
}

struct TranslationWindow {
    tx: Sender<UiAction>,
    execution: String,
    provider: Source,
    input: Entity<TextareaState>,
    source: SharedString,
    direction: Direction,
    result: ResultView,
    operation_notice: Option<OperationNotice>,
    sequence: u64,
    handoff: Option<PendingHandoff>,
    auto_submit: bool,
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
        // The active translation and its parent remain attached to this window.
        if handoff {
            self.prepare_handoff(execution.to_owned(), active, w);
        } else {
            w.activate_window();
            self.input.read(cx).focus_handle(cx).focus(w, cx);
            let _ = self.tx.send(UiAction::Refocused {
                execution: execution.to_owned(),
            });
        }
        true
    }

    fn new(tx: Sender<UiAction>, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(w, cx)
                .auto_grow(1, 5)
                .soft_wrap(true)
                .placeholder("输入中文或英文")
        });
        cx.subscribe_in(&input, w, |v, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) && v.sync_source(cx) {
                cx.notify();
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
            provider: Source::Ai,
            input,
            source: SharedString::default(),
            direction: Direction::Auto,
            result: ResultView::Idle,
            operation_notice: None,
            sequence: 0,
            handoff: None,
            auto_submit: false,
            closing: false,
        }
    }

    fn begin_open(
        &mut self,
        execution: String,
        provider: Source,
        text: Option<&str>,
        handoff: Handoff,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.provider != provider
            || (self.execution != execution && matches!(self.result, ResultView::Loading(_)))
        {
            self.invalidate();
        }
        self.auto_submit = false;
        self.execution = execution;
        self.provider = provider;
        self.handoff = None;
        if let Some(text) = text.filter(|s| !s.trim().is_empty()) {
            self.invalidate();
            self.input.update(cx, |field, cx| {
                field.set_value(text.to_owned(), w, cx);
                let end = field.text().len();
                field.set_selected_range(end..end, cx);
            });
            self.source = self.input.read(cx).value();
            self.auto_submit = true;
        }
        if let Some(active) = handoff {
            self.prepare_handoff(self.execution.clone(), active, w);
        } else {
            w.activate_window();
            self.input.read(cx).focus_handle(cx).focus(w, cx);
            self.submit_prefill(cx);
        }
        cx.notify();
    }

    fn prepare_handoff(&mut self, execution: String, active: Arc<AtomicBool>, w: &Window) {
        self.handoff = Some(PendingHandoff {
            execution: execution.clone(),
            active,
            attempted: false,
        });
        let _ = self.tx.send(UiAction::ForegroundReady {
            execution,
            hwnd: lesportal_ui::foreground_window_handle(w),
        });
    }

    fn opening(&self) -> bool {
        self.handoff
            .as_ref()
            .is_some_and(|h| h.execution == self.execution)
    }

    fn submit_prefill(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.auto_submit) {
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
                    self.input.read(cx).focus_handle(cx).focus(w, cx);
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
            } if self.provider == Source::Ai
                && execution == self.execution
                && matches!(self.result, ResultView::Loading(n) if n == request) =>
            {
                if self.sync_source(cx) {
                    cx.notify();
                    return;
                }
                self.result = match result {
                    Ok(value) => ResultView::Ready(value),
                    Err(message) => ResultView::Error(message),
                };
            }
            UiEvent::LookedUp {
                execution,
                request,
                result,
            } if self.provider == Source::Youdao
                && execution == self.execution
                && matches!(self.result, ResultView::Loading(n) if n == request) =>
            {
                if self.sync_source(cx) {
                    cx.notify();
                    return;
                }
                self.result = match result {
                    Ok(LookupResult::Entry(entry)) => ResultView::Entry(entry),
                    Ok(LookupResult::NoTranslation) => ResultView::NoTranslation,
                    Ok(LookupResult::NotFound) => ResultView::NotFound,
                    Err(message) => ResultView::Error(message),
                };
            }
            _ => return,
        }
        cx.notify();
    }

    fn invalidate(&mut self) {
        if let ResultView::Loading(request) = self.result {
            let _ = self.tx.send(UiAction::CancelRequest {
                execution: self.execution.clone(),
                request,
            });
        }
        self.auto_submit = false;
        self.operation_notice = None;
        self.result = ResultView::Idle;
    }

    fn can_recover_lookup(&self) -> bool {
        self.provider == Source::Youdao
            && matches!(
                self.result,
                ResultView::NotFound | ResultView::NoTranslation | ResultView::Error(_)
            )
    }

    fn sync_source(&mut self, cx: &App) -> bool {
        let value = self.input.read(cx).value();
        if value == self.source {
            return false;
        }
        self.source = value;
        self.invalidate();
        true
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.closing || self.opening() {
            return;
        }
        self.sync_source(cx);
        let source = self.source.clone();
        if source.trim().is_empty() {
            return;
        }
        self.invalidate();
        if source.encode_utf16().count() > MAX_INPUT_UTF16 {
            self.result = ResultView::Error(format!(
                "待翻译文本最多可包含 {MAX_INPUT_UTF16} 个 UTF-16 代码单元，请缩短后重试。"
            ));
            let _ = self.tx.send(UiAction::Report {
                execution: self.execution.clone(),
                step: "INPUT_TOO_LONG",
                system_code: None,
            });
        } else {
            self.sequence = self.sequence.wrapping_add(1);
            let request = self.sequence;
            self.result = if self
                .tx
                .send(UiAction::Translate {
                    execution: self.execution.clone(),
                    request,
                    source: source.to_string(),
                    direction: self.direction,
                })
                .is_ok()
            {
                ResultView::Loading(request)
            } else {
                ResultView::Error("插件连接已关闭，请重新打开翻译窗口。".into())
            };
        }
        cx.notify();
    }

    fn close(&mut self) {
        if !self.closing {
            self.closing = true;
            self.invalidate();
            let _ = self.tx.send(UiAction::Close {
                execution: self.execution.clone(),
            });
        }
    }

    fn key(&mut self, key: &Keystroke, w: &mut Window, cx: &mut Context<Self>) -> bool {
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
            self.submit(cx);
        } else {
            self.close();
            w.remove_window();
        }
        true
    }
}
