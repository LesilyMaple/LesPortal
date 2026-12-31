use crate::{
    bridge::{FileChoice, Status, UiAction, UiEvent},
    data::{CleanPlan, Fault, History, Payload, Res, search::Step},
    native::{Clipboard, FileCheck, FileState, check_files},
    preferences::{Preferences, history_dir},
};
use async_channel::Sender;
use lesportal_protocol::{
    Message,
    clipboard::{CleanScope, ClipboardRequest, ClipboardSettings, Stats},
};
use serde_json::json;
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex, Weak,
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
        let directory = history_dir().map_err(|e| Fault::io("定位便携历史目录失败", &e))?;
        let prefs =
            Preferences::load(&directory).map_err(|e| Fault::io("设置无法读取，已保护原件", &e))?;
        let history = History::open()?;
        history.set_capture_rules(&prefs.privacy);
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
        let old = &state.prefs;
        let updated = Preferences {
            paused: pause.unwrap_or(old.paused),
            auto_paste: automatic.unwrap_or(old.auto_paste),
            privacy: old.privacy.clone(),
        };
        if pause == Some(true) {
            state.listening = false;
            state.prefs.paused = true;
            let stopped = self.clipboard.set_recording(false);
            updated
                .save(&self.directory)
                .map_err(|e| Fault::io("未能保存重启偏好，请重试", &e))?;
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
    Settings(u64, ClipboardRequest),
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
            row_images: None,
            wire,
            input: input.clone(),
            host_pid,
            active: None,
            cleanup: None,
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

#[derive(Clone)]
struct UseRequest {
    block_cloud: bool,
    ids: Vec<i64>,
    copy_only: bool,
    hwnd: u64,
}
struct PendingFiles {
    request: UseRequest,
    revision: u64,
    checks: Option<Arc<[FileCheck]>>,
}

struct RowImage {
    execution: String,
    seq: u64,
    id: i64,
    request: Weak<()>,
    active: Arc<AtomicBool>,
    width: u32,
    height: u32,
}

impl RowImage {
    fn wanted(&self) -> bool {
        self.request.strong_count() != 0 && self.active.load(Ordering::Acquire)
    }

    fn finish(self, events: &Sender<UiEvent>, result: Option<Vec<u8>>) {
        if self.wanted() {
            let _ = events.try_send(UiEvent::RowImage {
                execution: self.execution,
                seq: self.seq,
                id: self.id,
                result,
            });
        }
    }

    // One decoder and one replaceable waiting request. A failed thread start
    // drops the receiver, so submissions fall back to the small thumbnail.
    fn worker(history: History, events: Sender<UiEvent>) -> Sender<Self> {
        let (tx, rx) = async_channel::bounded::<Self>(1);
        let _ = thread::Builder::new()
            .name("clipboard-row-image".into())
            .spawn(move || {
                while let Ok(job) = rx.recv_blocking() {
                    let image = history.row_image(job.id, job.width, job.height, || job.wanted());
                    job.finish(&events, image);
                }
            });
        tx
    }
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
    row_images: Option<Sender<RowImage>>,
    wire: mpsc::Sender<Message>,
    input: mpsc::Sender<Work>,
    host_pid: u32,
    active: Option<Ticket>,
    cleanup: Option<CleanPlan>,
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
                    Work::Settings(request_id, request) => {
                        let result = self.settings(request);
                        self.send(Message::ClipboardSettingsResult { request_id, result });
                    }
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
                        revision,
                    });
                }
                if let Some((sequence, error)) = self.services.history.last_fault()
                    && self.fault_sequence != Some(sequence)
                {
                    self.fault_sequence = Some(sequence);
                    self.emit(UiEvent::RecordingNotice {
                        execution: t.id.clone(),
                        text: format!("上次记录异常：{error}"),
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
    fn diagnostic(&self, id: &str, error: &Fault) -> String {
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
        error.to_string()
    }
    fn error(&self, id: &str, error: &Fault) {
        self.emit(UiEvent::Notice {
            execution: id.into(),
            text: self.diagnostic(id, error),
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

    // Settings run on the same queue as panel commands, but never acquire an
    // execution ticket or change the foreground/paste target.
    fn apply_settings(&mut self, request: &ClipboardRequest) -> Res<Option<(CleanPlan, Stats)>> {
        let history = &self.services.history;
        let pending = self.cleanup.take();
        match request {
            ClipboardRequest::Read => {}
            ClipboardRequest::Pause(paused) => {
                let changed = self.services.preferences(Some(*paused), None);
                self.show_status();
                self.send(Message::BackgroundState {
                    enabled: self.services.status().listening,
                });
                changed?;
            }
            ClipboardRequest::AutoPaste(enabled) => {
                self.services.preferences(None, Some(*enabled))?;
                self.show_status();
            }
            ClipboardRequest::Privacy(_) => return Err(Fault::new("不支持此设置")),
            ClipboardRequest::Preview(scope) => {
                let plan = history.plan(*scope);
                return Ok(Some((plan, history.plan_stats(plan)?)));
            }
            ClipboardRequest::Clean(scope, revision) => {
                let plan = pending
                    .filter(|p| p.scope == *scope && p.revision == *revision)
                    .ok_or_else(|| Fault::new("预览已过期，请重新确认清理范围"))?;
                if self.active.is_some() {
                    return Err(Fault::new("请先关闭剪贴板浮窗，再重新确认清理范围"));
                }
                history.clean(plan)?;
            }
        }
        Ok(None)
    }

    fn settings(&mut self, request: ClipboardRequest) -> Result<ClipboardSettings, String> {
        request.validate(false)?;
        let preview = self.apply_settings(&request).map_err(|error| {
            error.log(None);
            if let ClipboardRequest::Pause(paused) = request {
                let status = self.services.status();
                if paused || !status.paused {
                    // The runtime gate or the persisted preference already changed.
                    let state = if paused {
                        "本次已暂停记录"
                    } else {
                        "已取消暂停，未能恢复记录"
                    };
                    return format!("CLIPBOARD_STATE_CHANGED · {state}。{error}。请刷新核对。");
                }
            }
            error.to_string()
        })?;
        let history = &self.services.history;
        let status = self.services.status();
        let stats = match preview {
            Some((plan, stats)) if plan.scope == CleanScope::All => stats,
            _ => history.stats(CleanScope::All).map_err(|error| {
                error.log(None);
                // v1 requires real totals on success. Older hosts display the advice
                // after the code, newer hosts also retire the stale settings snapshot.
                let done = match request {
                    ClipboardRequest::Pause(true) => "已暂停记录",
                    ClipboardRequest::Pause(false) if status.listening => "已恢复记录",
                    ClipboardRequest::Pause(false) => "已取消暂停，后台记录尚未启动",
                    ClipboardRequest::AutoPaste(true) => "已开启回贴到原窗口",
                    ClipboardRequest::AutoPaste(false) => "已关闭回贴到原窗口",
                    ClipboardRequest::Clean(..) => "已完成历史清理",
                    ClipboardRequest::Read
                    | ClipboardRequest::Preview(_)
                    | ClipboardRequest::Privacy(_) => {
                        return error.to_string();
                    }
                };
                format!("CLIPBOARD_STATS_UNAVAILABLE · {done}。历史占用统计未更新，请刷新核对。")
            })?,
        };
        if let Some((plan, _)) = preview {
            // Both the scope and total statistics must describe the same revision.
            history.validate_preview(plan).map_err(|e| e.to_string())?;
        }
        self.cleanup = preview.map(|(plan, _)| plan);
        Ok(ClipboardSettings {
            authorized: status.authorized,
            listening: status.listening,
            paused: status.paused,
            auto_paste: status.auto_paste,
            privacy: None,
            stats,
            preview: preview.map(|(_, stats)| stats),
            revision: self
                .cleanup
                .map_or_else(|| history.revision(), |p| p.revision),
        })
    }

    fn action(&mut self, id: &str, action: UiAction) -> Res<()> {
        let history = &self.services.history;
        match action {
            UiAction::Search {
                execution,
                seq,
                pending,
                valid,
            } => {
                let Some(mut search) = pending.take(seq) else {
                    return Ok(());
                };
                if !valid.load(Ordering::Acquire) {
                    return Ok(());
                }
                self.emit(UiEvent::Listed {
                    execution,
                    seq,
                    result: {
                        let step = search.query(history, &valid);
                        if !valid.load(Ordering::Acquire) || !self.current(id) {
                            return Ok(());
                        }
                        match step {
                            Ok(Step::Continue) => {
                                // Queue the continuation behind settings, use and close.
                                if pending.put(seq, search, &valid) {
                                    let _ = self.input.send(Work::Action(UiAction::Search {
                                        execution: id.to_owned(),
                                        seq,
                                        pending,
                                        valid,
                                    }));
                                }
                                return Ok(());
                            }
                            Ok(Step::Changed) => Ok(None),
                            Ok(Step::Ready(page)) => Ok(Some(page)),
                            Err(e) => Err(self.diagnostic(id, &e)),
                        }
                    },
                });
            }
            UiAction::Thumbnails {
                execution,
                seq,
                ids,
                valid,
            } => {
                if !valid.load(Ordering::Acquire) {
                    return Ok(());
                }
                let result = history.thumbnails(&ids);
                if !valid.load(Ordering::Acquire) || !self.current(id) {
                    return Ok(());
                }
                self.emit(UiEvent::Thumbnails {
                    execution,
                    seq,
                    result: result.map_err(|e| self.diagnostic(id, &e)),
                });
            }
            UiAction::RowImage {
                execution,
                seq,
                id,
                request,
                width,
                height,
            } => {
                let Some(ticket) = &self.active else {
                    return Ok(());
                };
                let job = RowImage {
                    execution,
                    seq,
                    id,
                    request,
                    active: ticket.active.clone(),
                    width,
                    height,
                };
                if job.wanted() {
                    let worker = self.row_images.get_or_insert_with(|| {
                        RowImage::worker(history.clone(), self.events.clone())
                    });
                    match worker.force_send(job) {
                        Ok(None) => {}
                        Ok(Some(skipped)) | Err(async_channel::SendError(skipped)) => {
                            skipped.finish(&self.events, None);
                        }
                    }
                }
            }
            UiAction::Details {
                execution,
                id: item,
                request,
            } => {
                if request.strong_count() == 0 {
                    return Ok(());
                }
                let result = history.preview(item);
                if request.strong_count() == 0 || !self.current(id) {
                    return Ok(());
                }
                self.emit(UiEvent::Detail {
                    execution,
                    id: item,
                    request,
                    result: result.map_err(|e| self.diagnostic(id, &e)),
                });
            }
            UiAction::Pin { id, revision, .. } => {
                history.pin_at_revision(id, revision)?;
            }
            UiAction::Delete { id, revision, .. } => {
                history.delete_at_revision(id, revision)?;
            }
            UiAction::Use {
                ids,
                revision: shown,
                plain,
                copy_only,
                hwnd,
                ..
            } if self.paste == PasteState::Idle => {
                let revision = history.revision();
                let (payload, block_cloud) = history.prepare_for_write(&ids, plain, shown)?;
                let request = UseRequest {
                    block_cloud,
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
                                input.send(Work::Checked(execution, serial, check_files(paths)));
                        })
                        .map_err(|e| Fault::io("启动文件检查失败", &e))?;
                    self.files = Some(PendingFiles {
                        request,
                        revision,
                        checks: None,
                    });
                } else {
                    self.write(id, request, payload)?;
                }
            }
            UiAction::FilesChoice { choice, hwnd, .. } => {
                if choice == FileChoice::Cancel {
                    self.files = None;
                    return Ok(());
                }
                // Keep the original choice and checks on failure so an explicit
                // retry works and copying paths never changes a later paste.
                let pending = self
                    .files
                    .as_ref()
                    .ok_or_else(|| Fault::new("条目已移除，请重新选择"))?;
                let checks = pending
                    .checks
                    .as_ref()
                    .ok_or_else(|| Fault::new("请等待文件检查完成"))?;
                let mut request = pending.request.clone();
                request.hwnd = hwnd;
                let payload = match choice {
                    FileChoice::Cancel => unreachable!(),
                    FileChoice::Paths => {
                        request.copy_only = true;
                        Payload::Text {
                            text: checks
                                .iter()
                                .map(|v| v.path.as_str())
                                .collect::<Vec<_>>()
                                .join("\r\n"),
                            html: None,
                            rtf: None,
                        }
                    }
                    FileChoice::Available => {
                        let paths: Vec<_> = checks
                            .iter()
                            .filter(|v| v.state == FileState::Available)
                            .map(|v| v.path.clone())
                            .collect();
                        if paths.is_empty() {
                            return Err(Fault::new("没有可粘贴的文件"));
                        }
                        Payload::Files(paths)
                    }
                };
                request.block_cloud |= history.recheck_files(&request.ids, pending.revision)?;
                self.write(id, request, payload)?;
                self.files = None;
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
            pending.request.block_cloud |= self
                .services
                .history
                .recheck_files(&pending.request.ids, pending.revision)?;
            self.write(id, pending.request, payload)
        } else {
            let checks: Arc<[FileCheck]> = checks.into();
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
        let seq = self.services.clipboard.write(
            &payload,
            request.block_cloud,
            request.hwnd,
            ticket.active.clone(),
        )?;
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
