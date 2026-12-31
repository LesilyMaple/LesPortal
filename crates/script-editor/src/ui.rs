mod editor;
mod embedded;
mod fields;
mod icons;
pub mod import_types;
mod presentation;
mod shortcut;
mod source_health;
mod transfer;

pub use crate::IconHistoryDraft;
use crate::model::{Profile, Script};
pub use editor::Editor as EmbeddedEditor;
use editor::Editor;
pub use embedded::{EmbeddedHooks, EmbeddedSignal};
use gpui_kit::{prelude::*, *};
use import_types::{ImportDecision, ImportRow};
use lesportal_ui::{IconHistory, ScriptIconChange, ScriptIconSnapshot};
use serde::{Deserialize, Serialize};
pub use shortcut::ChordRecorder;
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::Sender,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub revision: u64,
    pub script: Script,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending: Vec<String>,
}

/// A read-only placeholder for an action too large for one editor record.
pub const TRUNCATED_DEFINITION: &str = "此动作的定义过大，编辑页仅支持导出或删除。";

#[derive(Serialize, Deserialize)]
pub enum Event {
    Icons {
        snapshot: ScriptIconSnapshot,
        conflict: bool,
    },
    #[serde(skip)]
    Open {
        execution: String,
        active: Arc<AtomicBool>,
        handoff: bool,
        entries: Vec<Entry>,
        profiles: Vec<Profile>,
    },
    #[serde(skip)]
    Proceed {
        execution: String,
        expected: u64,
    },
    #[serde(skip)]
    Confirmed(String),
    #[serde(skip)]
    Close(String),
    Library {
        entries: Vec<Entry>,
        profiles: Vec<Profile>,
        selected: Option<String>,
        notice: String,
    },
    Notice(String),
    EditFailed(String),
    ImportPreview {
        owner: String,
        token: String,
        rows: Vec<ImportRow>,
    },
    Imported {
        owner: String,
        entries: Vec<Entry>,
        profiles: Vec<Profile>,
        selected: Option<String>,
        notice: String,
    },
    SyncState {
        owner: String,
        needed: bool,
    },
    TransferError {
        owner: String,
        message: String,
    },
    Exported {
        owner: String,
        message: String,
    },
    Run {
        id: String,
        execution: String,
        active: bool,
        summary: String,
        stdout: String,
        stderr: String,
    },
    #[serde(skip)]
    Quit,
}

#[derive(Serialize, Deserialize)]
pub enum Action {
    #[serde(skip)]
    Ready(String, u64),
    #[serde(skip)]
    Attempted(String, Result<(), Option<u32>>),
    #[serde(skip)]
    Opened(String),
    #[serde(skip)]
    Closed(String),
    #[serde(skip)]
    Failed(String, String, Option<u32>),
    #[serde(skip)]
    Report(String, String, Option<u32>),
    Save {
        owner: String,
        id: Option<String>,
        revision: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<ScriptIconChange>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        history: Option<IconHistory>,
        // Local queues carry the exact edits at click time. Across a pipe
        // only the existing full history, based on the last credit, travels.
        #[serde(skip)]
        history_edit: Option<Box<IconHistoryDraft>>,
        script: Script,
        run: bool,
        shell_confirmed: bool,
    },
    Delete {
        owner: String,
        id: String,
        revision: u64,
    },
    Stop(String),
    PreviewImport {
        owner: String,
        paths: Vec<PathBuf>,
    },
    ApplyImport {
        owner: String,
        token: String,
        choices: Vec<ImportDecision>,
    },
    DiscardPreview {
        owner: String,
        token: String,
    },
    Export {
        owner: String,
        destination: PathBuf,
        items: Vec<(String, u64, bool)>,
        plain: bool,
    },
    RetrySync {
        owner: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        use_local: Option<bool>,
    },
}

type OpenWindow = (AnyWindowHandle, Entity<Editor>);

async fn show(
    open: &mut Option<OpenWindow>,
    execution: &str,
    active: Arc<AtomicBool>,
    handoff: bool,
    entries: Vec<Entry>,
    profiles: Vec<Profile>,
    tx: &Sender<Action>,
    cx: &mut AsyncApp,
) -> gpui_kit::Result<()> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, SW_SHOWNOACTIVATE, ShowWindow};
    if !active.load(Ordering::Acquire) {
        return Ok(());
    }
    let execution = execution.to_owned();
    let owner = active.clone();
    let prepare = move |v: &mut Editor, w: &mut Window, cx: &mut Context<Editor>| {
        v.prepare_open(execution, owner, handoff, entries, profiles, w, cx);
    };
    let existing = open.as_ref().and_then(|(handle, view)| {
        handle
            .update(cx, |_, w, cx| {
                (!view.read(cx).closed).then(|| lesportal_ui::foreground_window_handle(w))
            })
            .ok()
            .flatten()
            .map(|hwnd| (handle, view, hwnd))
    });
    if let Some((handle, view, hwnd)) = existing {
        // Restoring the HWND can synchronously send resize messages. Leave the GPUI update first.
        unsafe {
            if IsIconic(hwnd as _) != 0 {
                ShowWindow(hwnd as _, SW_SHOWNOACTIVATE);
            }
        }
        handle.update(cx, |_, w, cx| {
            view.update(cx, |v, cx| {
                prepare(v, w, cx);
                v.finish_open(w, cx);
            });
        })?;
    } else {
        let tx = tx.clone();
        let window = cx
            .update(|cx| {
                let options = WindowOptions {
                    focus: !handoff,
                    window_bounds: Some(WindowBounds::centered(None, size(px(900.), px(660.)), cx)),
                    window_min_size: Some(size(px(560.), px(380.))),
                    ..Default::default()
                };
                lesportal_ui::open_window("脚本动作", options, cx, move |w, cx| {
                    // The first draw must see the same selection and form as later frames.
                    let view = cx.new(|cx| Editor::new(tx, w, cx));
                    view.update(cx, |v, cx| prepare(v, w, cx));
                    view
                })
            })
            .await?;
        if !active.load(Ordering::Acquire) {
            let _ = window.0.update(cx, |_, w, _| w.remove_window());
            return Ok(());
        }
        let (handle, view) = &window;
        handle.update(cx, |_, w, cx| {
            view.update(cx, |v, cx| v.finish_open(w, cx));
        })?;
        *open = Some(window);
    }
    Ok(())
}

async fn deliver(
    open: &mut Option<OpenWindow>,
    event: Event,
    tx: &Sender<Action>,
    cx: &mut AsyncApp,
) {
    match event {
        Event::Open {
            execution,
            active,
            handoff,
            entries,
            profiles,
        } => {
            let result = show(open, &execution, active, handoff, entries, profiles, tx, cx).await;
            if let Err(e) = result {
                let code = e
                    .downcast_ref::<std::io::Error>()
                    .and_then(|e| e.raw_os_error());
                let _ = tx.send(Action::Failed(
                    execution,
                    "WINDOW_OPEN_FAILED".into(),
                    code.map(|c| c as u32),
                ));
            }
        }
        Event::Proceed {
            execution,
            expected,
        } => {
            let target = open.as_ref().and_then(|(handle, view)| {
                handle
                    .update(cx, |_, w, cx| {
                        view.update(cx, |v, _| v.foreground_target(&execution, w))
                    })
                    .ok()
                    .flatten()
            });
            if let Some(hwnd) = target {
                let result = lesportal_ui::request_window_foreground(hwnd, expected);
                let _ = tx.send(Action::Attempted(execution, result));
            }
        }
        Event::Close(execution) => {
            let matches = open
                .as_ref()
                .is_some_and(|(_, view)| cx.update(|cx| view.read(cx).execution == execution));
            if matches && let Some((handle, view)) = open.take() {
                let _ = handle.update(cx, |_, w, cx| {
                    view.update(cx, |v, cx| v.receive(Event::Close(execution), w, cx));
                });
            }
        }
        event => {
            if let Some((handle, view)) = open.as_ref() {
                let _ = handle.update(cx, |_, w, cx| {
                    view.update(cx, |v, cx| {
                        v.receive(event, w, cx);
                    })
                });
            }
        }
    }
}

pub fn run(rx: async_channel::Receiver<Event>, tx: Sender<Action>) {
    // Registration, direct script invocations and SDK inspection do not need a GPUI application.
    let first = loop {
        match rx.recv_blocking() {
            Ok(event @ Event::Open { .. }) => break event,
            Err(_) | Ok(Event::Quit) => return,
            Ok(_) => {}
        }
    };
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            gpui_kit::init(cx);
            gpui_kit::component::set_locale("zh-CN");
            let appearance = std::env::var_os("LESPORTAL_APPEARANCE_FILE").map(Into::into);
            lesportal_ui::when_appearance_ready(appearance, cx, move |cx| {
                cx.spawn(async move |cx| {
                    let mut open = None;
                    deliver(&mut open, first, &tx, cx).await;
                    while let Ok(event) = rx.recv().await {
                        if matches!(event, Event::Quit) {
                            break;
                        }
                        deliver(&mut open, event, &tx, cx).await;
                    }
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
        });
}
