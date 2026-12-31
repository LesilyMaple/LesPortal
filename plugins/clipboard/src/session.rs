use crate::{
    bridge::{UiAction, UiEvent},
    controller::{Ticket, Work, Worker},
    data::{Fault, Res},
};
use async_channel::Sender;
use lesportal_protocol::{
    FOREGROUND_HANDOFF, Frame, Manifest, Message,
    clipboard::{ClipboardRequest, SELECTION_GUARD},
    pipe::{client_has_data, connect_client},
    read_frame, write_frame,
};
use std::{
    collections::VecDeque,
    env,
    fs::File,
    io,
    sync::{Arc, atomic::Ordering, mpsc},
    thread,
    time::Duration,
};

const PLUGIN: &str = "org.lesportal.clipboard";
fn var(key: &str) -> io::Result<String> {
    env::var(key).map_err(io::Error::other)
}

pub fn run(events: &Sender<UiEvent>, actions: mpsc::Receiver<UiAction>) -> io::Result<()> {
    let manifest = Manifest::parse_embedded(include_bytes!("../package/manifest.json"))?;
    let host_pid: u32 = var("LESPORTAL_HOST_PID")?
        .parse()
        .map_err(io::Error::other)?;
    let mut session = Session {
        pipe: connect_client(&var("LESPORTAL_PIPE_NAME")?, host_pid)?,
        runtime: var("LESPORTAL_RUNTIME_ID")?,
        generation: var("LESPORTAL_GENERATION")?
            .parse()
            .map_err(io::Error::other)?,
        host_pid,
        events,
        actions,
        diagnostics: false,
        foreground: false,
        selection_guard: false,
        live: None,
        completed: VecDeque::new(),
        worker: None,
        startup: None,
        pending_settings: None,
        authorized: false,
    };
    let Message::Hello { host_api, features } = session.receive()? else {
        return Err(io::Error::other("缺少 Host 握手"));
    };
    if !manifest.accepts_host_api(&host_api)?
        || manifest
            .required_features
            .iter()
            .any(|f| !features.contains(f))
    {
        return Err(io::Error::other("Host 缺少剪贴板插件所需能力"));
    }
    session.diagnostics = features.iter().any(|f| f == "diagnostics.events");
    session.foreground = features.iter().any(|f| f == FOREGROUND_HANDOFF);
    session.selection_guard =
        lesportal_protocol::clipboard::selection_negotiated(&manifest, &features);
    let mut supported = manifest.required_features;
    if session.diagnostics {
        supported.push("diagnostics.events".into());
    }
    if session.foreground {
        supported.push(FOREGROUND_HANDOFF.into());
    }
    if session.selection_guard {
        supported.push(SELECTION_GUARD.into());
    }
    session.send(Message::Register {
        version: manifest.version,
        actions: manifest.actions,
        features: supported,
    })?;
    let mode = var("LESPORTAL_START_MODE")?;
    session.serve(mode == "normal", mode == "upgrade-check")
}

struct Session<'a> {
    pipe: File,
    runtime: String,
    generation: u64,
    host_pid: u32,
    events: &'a Sender<UiEvent>,
    actions: mpsc::Receiver<UiAction>,
    diagnostics: bool,
    foreground: bool,
    selection_guard: bool,
    live: Option<Ticket>,
    completed: VecDeque<String>,
    authorized: bool,
    worker: Option<Worker>,
    startup: Option<mpsc::Receiver<Res<Worker>>>,
    pending_settings: Option<(u64, ClipboardRequest)>,
}
impl Drop for Session<'_> {
    fn drop(&mut self) {
        if let Some(ticket) = &self.live {
            ticket.active.store(false, Ordering::Release);
        }
    }
}
impl Session<'_> {
    fn send(&mut self, m: Message) -> io::Result<()> {
        write_frame(
            &mut self.pipe,
            &Frame::new(PLUGIN, &self.runtime, self.generation, m),
        )
    }
    fn receive(&mut self) -> io::Result<Message> {
        let f = read_frame(&mut self.pipe)?;
        f.validate_session(PLUGIN, &self.runtime, self.generation)?;
        Ok(f.message)
    }
    fn ensure_worker(&mut self) -> io::Result<()> {
        if self.worker.is_some() || self.startup.is_some() {
            return Ok(());
        }
        let (tx, rx) = mpsc::channel();
        let events = self.events.clone();
        let pid = self.host_pid;
        thread::Builder::new()
            .name("clipboard-open".into())
            .spawn(move || {
                let _ = tx.send(Worker::start(events, pid));
            })?;
        self.startup = Some(rx);
        Ok(())
    }
    fn command(&self, work: Work) -> io::Result<()> {
        if let Some(w) = &self.worker {
            w.input
                .send(work)
                .map_err(|_| io::Error::other("剪贴板工作线程已退出"))?;
        }
        Ok(())
    }
    fn error(&mut self, id: String, code: &str, reason: String) -> io::Result<()> {
        self.send(Message::Error {
            execution_id: id,
            namespace: format!("plugin:{PLUGIN}"),
            code: code.into(),
            message: Some(reason),
        })
    }
    fn remember(&mut self, id: String) {
        self.completed.push_back(id);
        if self.completed.len() > 1024 {
            self.completed.pop_front();
        }
    }
    fn grant(&mut self) -> io::Result<()> {
        let Some(w) = &self.worker else { return Ok(()) };
        let recording = match w.services.authorize(self.authorized) {
            Ok(value) => value,
            Err(error) => {
                error.log(self.live.as_ref().map(|t| t.id.as_str()));
                if let Some(t) = &self.live {
                    let _ = self.events.send_blocking(UiEvent::RecordingNotice {
                        execution: t.id.clone(),
                        text: format!("更新记录状态失败：{error}"),
                    });
                }
                false
            }
        };
        self.command(Work::Status)?;
        self.send(Message::BackgroundState { enabled: recording })
    }
    fn poll_start(&mut self) -> io::Result<()> {
        let Some(startup) = &self.startup else {
            return Ok(());
        };
        let ready = match startup.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return Ok(()),
            Err(_) => Err(Fault::new("打开历史的工作线程未能完成")),
        };
        self.startup = None;
        match ready {
            Ok(worker) => {
                self.worker = Some(worker);
                self.grant()?;
                if let Some((id, request)) = self.pending_settings.take() {
                    self.command(Work::Settings(id, request))?;
                }
                if let Some(t) = &self.live {
                    self.command(Work::Open(t.clone()))?;
                }
            }
            Err(error) => {
                error.log(self.live.as_ref().map(|t| t.id.as_str()));
                self.send(Message::BackgroundState { enabled: false })?;
                if let Some((request_id, _)) = self.pending_settings.take() {
                    self.send(Message::ClipboardSettingsResult {
                        request_id,
                        result: Err(error.to_string()),
                    })?;
                }
                if let Some(t) = self.live.take() {
                    self.error(t.id.clone(), "HISTORY_UNAVAILABLE", error.to_string())?;
                    self.remember(t.id);
                }
            }
        }
        Ok(())
    }
    fn cancel(&mut self, id: String) -> io::Result<()> {
        if let Some(t) = &self.live
            && t.id == id
        {
            t.active.store(false, Ordering::Release);
            if self.worker.is_some() {
                self.command(Work::Cancel(id))?;
            } else {
                self.live = None;
                self.send(Message::Cancelled {
                    execution_id: id.clone(),
                })?;
                self.remember(id);
            }
        }
        Ok(())
    }
    fn finish_foreground(&mut self, id: String, status: &str, code: Option<u32>) -> io::Result<()> {
        let Some(ticket) = self.live.as_mut().filter(|t| t.id == id && t.foreground) else {
            return Ok(());
        };
        if status == "activated" {
            ticket.foreground = false;
            let _ = self
                .events
                .send_blocking(UiEvent::ForegroundConfirmed { execution: id });
            return Ok(());
        }
        ticket.active.store(false, Ordering::Release);
        self.live = None;
        let _ = self.events.send_blocking(UiEvent::Close {
            execution: id.clone(),
        });
        self.command(Work::Cancel(id.clone()))?;
        if status == "cancelled" {
            self.send(Message::Cancelled {
                execution_id: id.clone(),
            })?;
        } else {
            let fault = Fault {
                stage: "剪贴板窗口未能取得前台",
                code: code.map(i64::from),
            };
            fault.log(Some(&id));
            self.error(id.clone(), "WINDOW_FOREGROUND_FAILED", fault.to_string())?;
        }
        self.remember(id);
        Ok(())
    }
    fn flush_ui(&mut self) -> io::Result<()> {
        // Collapse only consecutive typing requests; never reorder a selection or mutation.
        let mut search = None;
        for _ in 0..128 {
            let action = match self.actions.try_recv() {
                Ok(a) => a,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(_) => return Err(io::Error::other("剪贴板界面已退出")),
            };
            if self
                .live
                .as_ref()
                .is_none_or(|t| t.id != action.execution())
            {
                continue;
            }
            if matches!(action, UiAction::Search { .. }) {
                search = Some(action);
                continue;
            }
            if let Some(previous) = search.take() {
                self.command(Work::Action(previous))?;
            }
            match action {
                UiAction::Cancel { execution } => self.cancel(execution)?,
                UiAction::ForegroundReady { execution, hwnd } => {
                    if self
                        .live
                        .as_ref()
                        .is_some_and(|t| t.foreground && t.active.load(Ordering::Acquire))
                    {
                        self.send(Message::ForegroundReady {
                            execution_id: execution,
                            window_id: "history".into(),
                            hwnd,
                        })?;
                    }
                }
                UiAction::ForegroundAttempted { execution, result } => {
                    if self
                        .live
                        .as_ref()
                        .is_some_and(|t| t.foreground && t.active.load(Ordering::Acquire))
                    {
                        self.send(Message::ForegroundAttempted {
                            execution_id: execution,
                            activated: result.is_ok(),
                            system_code: result.err().flatten(),
                        })?;
                    }
                }
                // Only read-only list loading and cancellation precede foreground confirmation.
                UiAction::Thumbnails { .. } | UiAction::Failed { .. } => {
                    self.command(Work::Action(action))?
                }
                _ if self.live.as_ref().is_some_and(|t| t.foreground) => {}
                other => self.command(Work::Action(other))?,
            }
        }
        if let Some(previous) = search {
            self.command(Work::Action(previous))?;
        }
        Ok(())
    }
    fn flush_worker(&mut self) -> io::Result<()> {
        while let Some(worker) = &self.worker {
            let message = match worker.wire.try_recv() {
                Ok(m) => m,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(_) => return Err(io::Error::other("剪贴板工作线程已断开")),
            };
            match &message {
                Message::Diagnostic { .. } if !self.diagnostics => continue,
                Message::BackgroundState { .. } => {
                    let enabled = worker.services.status().listening;
                    self.send(Message::BackgroundState { enabled })?;
                    continue;
                }
                Message::Cancelled { execution_id }
                | Message::Result { execution_id, .. }
                | Message::Error { execution_id, .. } => {
                    if self.live.as_ref().is_none_or(|t| t.id != *execution_id) {
                        continue;
                    }
                    self.live = None;
                    self.remember(execution_id.clone());
                }
                Message::ClipboardPasteRequest { execution_id, .. } => {
                    if self
                        .live
                        .as_ref()
                        .is_none_or(|t| t.id != *execution_id || !t.active.load(Ordering::Acquire))
                    {
                        continue;
                    }
                }
                _ => {}
            }
            self.send(message)?;
        }
        Ok(())
    }
    fn serve(&mut self, mut activated: bool, probe: bool) -> io::Result<()> {
        loop {
            while client_has_data(&self.pipe)? {
                let message = self.receive()?;
                let handoff = matches!(&message, Message::ForegroundInvoke { .. });
                match message {
                    Message::Invoke {
                        execution_id,
                        action_id,
                        parameters,
                    }
                    | Message::ForegroundInvoke {
                        execution_id,
                        action_id,
                        parameters,
                    } if activated && (!handoff || self.foreground) => {
                        if self.completed.contains(&execution_id)
                            || self.live.as_ref().is_some_and(|t| t.id == execution_id)
                        {
                            continue;
                        }
                        if self.live.is_some()
                            || action_id != "clipboard.panel"
                            || parameters.as_object().is_none_or(|v| !v.is_empty())
                        {
                            self.error(
                                execution_id,
                                "PANEL_UNAVAILABLE",
                                "历史窗口已打开或动作参数无效".into(),
                            )?;
                            continue;
                        }
                        self.send(Message::Accepted {
                            execution_id: execution_id.clone(),
                        })?;
                        let ticket = Ticket {
                            id: execution_id,
                            active: Arc::new(true.into()),
                            foreground: handoff,
                        };
                        self.live = Some(ticket.clone());
                        self.ensure_worker()?;
                        if self.worker.is_some() {
                            self.command(Work::Open(ticket))?;
                        }
                    }
                    Message::ForegroundProceed {
                        execution_id,
                        expected_foreground,
                    } if self.foreground => {
                        if self.live.as_ref().is_some_and(|t| {
                            t.id == execution_id && t.foreground && t.active.load(Ordering::Acquire)
                        }) {
                            let _ = self.events.send_blocking(UiEvent::ForegroundProceed {
                                execution: execution_id,
                                expected: expected_foreground,
                            });
                        }
                    }
                    Message::ForegroundResult {
                        execution_id,
                        status,
                        system_code,
                    } if self.foreground => {
                        self.finish_foreground(execution_id, &status, system_code)?;
                    }
                    Message::Cancel { execution_id } => self.cancel(execution_id)?,
                    Message::ClipboardSelectionBegin {
                        request_id,
                        source_pid,
                        baseline,
                    } if activated && self.selection_guard => {
                        if crate::native::selection::begin(
                            request_id,
                            source_pid,
                            self.host_pid,
                            baseline,
                        ) {
                            self.send(Message::ClipboardSelectionReady { request_id })?;
                        }
                    }
                    Message::ClipboardSelectionEnd {
                        request_id,
                        temporary,
                        restored,
                    } if activated && self.selection_guard => {
                        crate::native::selection::end(request_id, temporary, restored);
                    }
                    Message::ClipboardSettingsRequest {
                        request_id,
                        request,
                    } if activated => {
                        if let Err(reason) = request.validate(false) {
                            self.send(Message::ClipboardSettingsResult {
                                request_id,
                                result: Err(reason.into()),
                            })?;
                            continue;
                        }
                        self.ensure_worker()?;
                        if self.worker.is_some() {
                            self.command(Work::Settings(request_id, request))?;
                        } else if self.pending_settings.is_none() {
                            self.pending_settings = Some((request_id, request));
                        } else {
                            self.send(Message::ClipboardSettingsResult {
                                request_id,
                                result: Err("正在打开剪贴板历史，请稍后重试".into()),
                            })?;
                        }
                    }
                    Message::ClipboardPasteResult {
                        execution_id,
                        status,
                        system_code,
                    } => self.command(Work::PasteResult(execution_id, status, system_code))?,
                    Message::SetBackground { enabled } if activated => {
                        self.authorized = enabled;
                        if enabled {
                            self.ensure_worker()?;
                        }
                        if self.worker.is_some() {
                            self.grant()?;
                        } else if !enabled {
                            self.send(Message::BackgroundState { enabled: false })?;
                        }
                    }
                    Message::PrepareUpgrade {
                        from_schema: 0,
                        to_schema: 0,
                    } if probe => self.send(Message::UpgradePrepared {
                        data_schema_version: 0,
                    })?,
                    Message::PrepareUpgrade { .. } if probe => {
                        self.send(Message::UpgradeRejected {
                            code: "HISTORY_SCHEMA_UNSUPPORTED".into(),
                        })?
                    }
                    Message::ActivateUpgrade if !probe => activated = true,
                    Message::SetBackground { enabled: false } => {
                        self.send(Message::BackgroundState { enabled: false })?
                    }
                    Message::Ping { sequence } => self.send(Message::Pong { sequence })?,
                    Message::Stop => return Ok(()),
                    _ => return Err(io::Error::other("不支持的剪贴板会话消息")),
                }
            }
            self.poll_start()?;
            self.flush_ui()?;
            self.flush_worker()?;
            if activated && self.diagnostics {
                while let Some(code) = lesportal_ui::design::take_ui_diagnostic() {
                    self.send(Message::Diagnostic {
                        level: "warn".into(),
                        code,
                        execution_id: None,
                    })?;
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}
