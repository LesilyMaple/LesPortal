use crate::{
    bridge::{FileChoice, Status, UiAction, UiEvent},
    data::{Fault, History, Payload, Res},
    native::{Clipboard, FileCheck, FileState, check_files},
    preferences::{Preferences, history_dir},
};
use async_channel::Sender;
use lesportal_protocol::Message;
use serde_json::json;
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, GetForegroundWindow};

/// Shared only inside the plugin. Revocation is handled by the pipe reader,
/// independently of queries, file checks and the lifetime of the GPUI window.
pub struct Services {
    history: History,
    clipboard: Clipboard,
    directory: PathBuf,
    settings: Mutex<Recording>,
}
struct Recording {
    prefs: Preferences,
    authorized: bool,
    listening: bool,
}
impl Services {
    pub fn open() -> Res<Arc<Self>> {
        let history = History::open()?;
        let directory = history_dir().map_err(|e| Fault::io("定位便携历史目录失败", &e))?;
        let prefs =
            Preferences::load(&directory).map_err(|e| Fault::io("设置无法读取，已保护原件", &e))?;
        let clipboard = Clipboard::new(history.clone())?;
        Ok(Arc::new(Self {
            history,
            clipboard,
            directory,
            settings: Mutex::new(Recording {
                prefs,
                authorized: false,
                listening: false,
            }),
        }))
    }

    pub fn status(&self) -> Status {
        let state = self.settings.lock().unwrap();
        state.prefs.status(state.authorized, state.listening)
    }

    pub fn authorize(&self, enabled: bool) -> Res<bool> {
        let mut state = self.settings.lock().unwrap();
        state.authorized = enabled;
        let listening = enabled && !state.prefs.paused;
        state.listening = false;
        self.clipboard.set_recording(listening)?;
        state.listening = listening;
        Ok(listening)
    }

    fn preferences(&self, pause: Option<bool>, automatic: Option<bool>) -> Res<bool> {
        let mut state = self.settings.lock().unwrap();
        let old = state.prefs;
        let updated = Preferences {
            paused: pause.unwrap_or(old.paused),
            auto_paste: automatic.unwrap_or(old.auto_paste),
        };
        if pause == Some(true) {
            state.listening = false;
            state.prefs.paused = true;
            let stopped = self.clipboard.set_recording(false);
            updated
                .save(&self.directory)
                .map_err(|e| Fault::io("本次已暂停，未能保存重启偏好，请重试", &e))?;
            stopped?;
            return Ok(false);
        }
        updated
            .save(&self.directory)
            .map_err(|e| Fault::io("保存设置失败，请重试", &e))?;
        state.prefs = updated;
        if pause == Some(false) && state.authorized && !state.listening {
            self.clipboard.set_recording(true)?;
            state.listening = true;
        }
        Ok(state.listening)
    }
}

#[derive(Clone)]
pub struct Ticket {
    pub id: String,
    pub active: Arc<AtomicBool>,
    pub foreground: bool,
}

pub enum Work {
    Open(Ticket),
    Action(UiAction),
    Cancel(String),
    Status,
    PasteResult(String, String, Option<u32>),
    Checked(String, u64, Vec<FileCheck>),
    Stop,
}

pub struct Worker {
    pub input: mpsc::Sender<Work>,
    pub wire: mpsc::Receiver<Message>,
    pub services: Arc<Services>,
}

impl Worker {
    pub fn start(events: Sender<UiEvent>, host_pid: u32) -> Res<Self> {
        let services = Services::open()?;
        let (input, jobs) = mpsc::channel();
        let (wire, output) = mpsc::channel();
        let mut app = Controller {
            services: services.clone(),
            events,
            wire,
            input: input.clone(),
            host_pid,
            active: None,
            files: None,
            serial: 0,
            revision: 0,
            fault_sequence: None,
            paste: PasteState::Idle,
        };
        thread::Builder::new()
            .name("clipboard-actions".into())
            .spawn(move || app.run(jobs))
            .map_err(|e| Fault::io("启动剪贴板工作线程失败", &e))?;
        Ok(Self {
            input,
            wire: output,
            services,
        })
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.services.authorize(false);
        let _ = self.input.send(Work::Stop);
    }
}

struct UseRequest {
    ids: Vec<i64>,
    copy_only: bool,
    hwnd: u64,
}
struct PendingFiles {
    request: UseRequest,
    checks: Option<Vec<FileCheck>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PasteState {
    Idle,
    Written { sequence: u32, panel: u64 },
    Requested,
}

struct Controller {
    services: Arc<Services>,
    events: Sender<UiEvent>,
    wire: mpsc::Sender<Message>,
    input: mpsc::Sender<Work>,
    host_pid: u32,
    active: Option<Ticket>,
    files: Option<PendingFiles>,
    serial: u64,
    revision: u64,
    fault_sequence: Option<u64>,
    paste: PasteState,
}
impl Controller {
    fn run(&mut self, jobs: mpsc::Receiver<Work>) {
        loop {
            let job = match jobs.recv_timeout(Duration::from_millis(120)) {
                Ok(Work::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Ok(work) => Some(work),
            };
            if let Some(job) = job {
                match job {
                    Work::Open(ticket) => {
                        let execution = ticket.id.clone();
                        let handoff = ticket.foreground.then(|| ticket.active.clone());
                        self.active = Some(ticket);
                        self.files = None;
                        self.paste = PasteState::Idle;
                        self.revision = self.services.history.revision();
                        self.fault_sequence = None;
                        self.emit(UiEvent::Open {
                            execution,
                            status: self.services.status(),
                            handoff,
                        });
                    }
                    Work::Action(action) if self.current(action.execution()) => {
                        let id = action.execution().to_owned();
                        if let Err(error) = self.action(&id, action) {
                            self.error(&id, &error);
                        }
                    }
                    Work::Status => self.show_status(),
                    Work::Cancel(id) if self.active.as_ref().is_some_and(|t| t.id == id) => {
                        self.finish(&id, None);
                    }
                    Work::Checked(id, serial, checks)
                        if self.current(&id) && self.serial == serial =>
                    {
                        if let Err(error) = self.checked(&id, checks) {
                            self.error(&id, &error);
                        }
                    }
                    Work::PasteResult(id, status, code)
                        if self.current(&id) && self.paste == PasteState::Requested =>
                    {
                        self.paste = PasteState::Idle;
                        if status == "sent" {
                            self.finish(&id, Some("pasteSent"));
                        } else {
                            let stage = match status.as_str() {
                                "clipboardChanged" => "剪贴板已变化，请重新选择",
                                "targetUnavailable" => "原窗口不可用，已复制，请手动粘贴",
                                _ => "无法发送粘贴按键，已复制，请手动粘贴",
                            };
                            Fault {
                                stage,
                                code: code.map(i64::from),
                            }
                            .log(Some(&id));
                            // Host displays a non-activating notification. A used paste target
                            // cannot be reused for another selection or another foreground window.
                            self.finish(
                                &id,
                                Some(if status == "clipboardChanged" {
                                    "clipboardChanged"
                                } else {
                                    "copiedForManualPaste"
                                }),
                            );
                        }
                    }
                    _ => {}
                }
            }
            if let Some(t) = &self.active {
                let revision = self.services.history.revision();
                if self.revision != revision {
                    self.revision = revision;
                    self.emit(UiEvent::Refresh {
                        execution: t.id.clone(),
                    });
                }
                if let Some((sequence, error)) = self.services.history.last_fault()
                    && self.fault_sequence != Some(sequence)
                {
                    self.fault_sequence = Some(sequence);
                    self.emit(UiEvent::RecordingNotice {
                        execution: t.id.clone(),
                        text: format!("后台记录提示：{error}"),
                    });
                }
            }
        }
    }

    fn current(&self, id: &str) -> bool {
        self.active
            .as_ref()
            .is_some_and(|t| t.id == id && t.active.load(Ordering::Acquire))
    }
    fn emit(&self, event: UiEvent) {
        let _ = self.events.send_blocking(event);
    }
    fn send(&self, message: Message) {
        let _ = self.wire.send(message);
    }
    fn error(&self, id: &str, error: &Fault) {
        error.log(Some(id));
        self.send(Message::Diagnostic {
            level: "error".into(),
            code: "CLIPBOARD_STEP_FAILED".into(),
            execution_id: Some(id.into()),
        });
        if let Some(code) = error.code {
            self.send(Message::Diagnostic {
                level: "error".into(),
                code: format!("SYSTEM_{:08X}", code as u32),
                execution_id: Some(id.into()),
            });
        }
        self.emit(UiEvent::Notice {
            execution: id.into(),
            text: error.to_string(),
        });
    }
    fn show_status(&self) {
        if let Some(t) = &self.active {
            self.emit(UiEvent::Status {
                execution: t.id.clone(),
                status: self.services.status(),
            });
        }
    }
    fn finish(&mut self, id: &str, outcome: Option<&str>) {
        if let Some(ticket) = self.active.take() {
            ticket.active.store(false, Ordering::Release);
        }
        self.files = None;
        self.paste = PasteState::Idle;
        self.emit(UiEvent::Close {
            execution: id.into(),
        });
        self.send(match outcome {
            Some(value) => Message::Result {
                execution_id: id.into(),
                output: json!({"outcome":value}),
            },
            None => Message::Cancelled {
                execution_id: id.into(),
            },
        });
    }

    fn action(&mut self, id: &str, action: UiAction) -> Res<()> {
        let history = &self.services.history;
        match action {
            UiAction::Search {
                execution,
                seq,
                kind,
                query,
            } => {
                self.emit(UiEvent::Listed {
                    execution,
                    seq,
                    items: history.query(kind, &query)?,
                });
            }
            UiAction::Thumbnails {
                execution,
                seq,
                ids,
            } => {
                self.emit(UiEvent::Thumbnails {
                    execution,
                    seq,
                    images: history.thumbnails(&ids)?,
                });
            }
            UiAction::Details { execution, id } => self.emit(UiEvent::Detail {
                execution,
                id,
                payload: history.payload(id)?,
            }),
            UiAction::Pin { id, .. } => {
                history.pin(id)?;
            }
            UiAction::Delete { id, .. } => {
                history.delete(id)?;
            }
            UiAction::Stats { execution, scope } => self.emit(UiEvent::Stats {
                execution,
                scope,
                stats: history.stats(scope)?,
            }),
            UiAction::Clean { scope, .. } => {
                self.files = None;
                let count = history.clean(scope)?;
                self.emit(UiEvent::Notice {
                    execution: id.into(),
                    text: format!("已清理 {count} 条历史"),
                });
            }
            UiAction::Pause { paused, .. } => {
                let changed = self.services.preferences(Some(paused), None);
                self.show_status();
                self.send(Message::BackgroundState {
                    enabled: self.services.status().listening,
                });
                changed?;
            }
            UiAction::AutoPaste { enabled, .. } => {
                self.services.preferences(None, Some(enabled))?;
                self.show_status();
            }
            UiAction::Use {
                ids,
                plain,
                copy_only,
                hwnd,
                ..
            } if self.paste == PasteState::Idle => {
                let payload = history.prepare(&ids, plain)?;
                let request = UseRequest {
                    ids,
                    copy_only,
                    hwnd,
                };
                self.files = None;
                if let Payload::Files(paths) = payload {
                    self.serial = self.serial.wrapping_add(1);
                    let serial = self.serial;
                    let input = self.input.clone();
                    let execution = id.to_owned();
                    thread::Builder::new()
                        .name("clipboard-file-check".into())
                        .spawn(move || {
                            let _ =
                                input.send(Work::Checked(execution, serial, check_files(&paths)));
                        })
                        .map_err(|e| Fault::io("启动文件检查失败", &e))?;
                    self.files = Some(PendingFiles {
                        request,
                        checks: None,
                    });
                } else {
                    self.write(id, request, payload)?;
                }
            }
            UiAction::FilesChoice { choice, hwnd, .. } => {
                let Some(mut pending) = self.files.take() else {
                    return Ok(());
                };
                let Some(checks) = pending.checks.take() else {
                    return Ok(());
                };
                pending.request.hwnd = hwnd;
                let payload = match choice {
                    FileChoice::Cancel => return Ok(()),
                    FileChoice::Paths => {
                        pending.request.copy_only = true;
                        Payload::Text {
                            text: checks
                                .into_iter()
                                .map(|v| v.path)
                                .collect::<Vec<_>>()
                                .join("\r\n"),
                            html: None,
                            rtf: None,
                        }
                    }
                    FileChoice::Available => {
                        let paths: Vec<_> = checks
                            .into_iter()
                            .filter(|v| v.state == FileState::Available)
                            .map(|v| v.path)
                            .collect();
                        if paths.is_empty() {
                            return Err(Fault::new("没有可粘贴的文件"));
                        }
                        Payload::Files(paths)
                    }
                };
                self.write(id, pending.request, payload)?;
            }
            UiAction::ReturnFocus { .. } => {
                if let PasteState::Written { sequence, panel } = self.paste {
                    // GPUI has now armed its focus-loss handler for this handoff.
                    // Host independently verifies the foreground HWND and its owning process.
                    unsafe {
                        AllowSetForegroundWindow(self.host_pid);
                    }
                    self.paste = PasteState::Requested;
                    self.send(Message::ClipboardPasteRequest {
                        execution_id: id.into(),
                        sequence,
                        panel_window: panel,
                    });
                }
            }
            UiAction::Authorization { .. } => {
                unsafe {
                    AllowSetForegroundWindow(self.host_pid);
                }
                self.send(Message::OpenBackgroundSettings {
                    execution_id: id.into(),
                });
                self.finish(id, Some("openedSettings"));
            }
            UiAction::ForegroundReady { .. } | UiAction::ForegroundAttempted { .. } => {
                unreachable!("window handoff replies are sent directly by the session")
            }
            UiAction::Cancel { .. } => self.finish(id, None),
            UiAction::Failed { stage, .. } => {
                Fault::new(stage).log(Some(id));
                self.emit(UiEvent::Close {
                    execution: id.into(),
                });
                self.active = None;
                self.send(Message::Error {
                    execution_id: id.into(),
                    namespace: "plugin:org.lesportal.clipboard".into(),
                    code: "WINDOW_UNAVAILABLE".into(),
                    message: Some("打开剪贴板浮窗失败，请查看本地诊断".into()),
                });
            }
            UiAction::Use { .. } => {}
        }
        Ok(())
    }

    fn checked(&mut self, id: &str, checks: Vec<FileCheck>) -> Res<()> {
        let Some(mut pending) = self.files.take() else {
            return Ok(());
        };
        if checks.iter().all(|v| v.state == FileState::Available) && !checks.is_empty() {
            let payload = Payload::Files(checks.into_iter().map(|v| v.path).collect());
            self.write(id, pending.request, payload)
        } else {
            pending.checks = Some(checks.clone());
            self.files = Some(pending);
            self.emit(UiEvent::Files {
                execution: id.into(),
                checks,
            });
            Ok(())
        }
    }

    fn write(&mut self, id: &str, request: UseRequest, payload: Payload) -> Res<()> {
        if !self.current(id)
            || request.hwnd == 0
            || unsafe { GetForegroundWindow() } as usize as u64 != request.hwnd
        {
            return Err(Fault::new("浮窗已失去焦点，请重新选择"));
        }
        let Some(ticket) = &self.active else {
            return Err(Fault::new("本次使用已取消"));
        };
        let seq = self
            .services
            .clipboard
            .write(&payload, request.hwnd, ticket.active.clone())?;
        if request.ids.len() == 1
            && let Err(error) = self.services.history.touch(request.ids[0])
        {
            self.error(id, &error);
        }
        if !self.current(id) {
            return Ok(());
        } else if request.copy_only || !self.services.status().auto_paste {
            self.finish(id, Some("copied"));
        } else {
            self.paste = PasteState::Written {
                sequence: seq,
                panel: request.hwnd,
            };
            self.emit(UiEvent::Written {
                execution: id.into(),
            });
        }
        Ok(())
    }
}
