mod diagnostics;
mod lookup;

use crate::{
    bridge::{RequestError, Source, UiAction, UiEvent},
    http::LookupError,
    translation::{self, Direction},
};
use async_channel::Sender;
use lesportal_protocol::{
    FOREGROUND_HANDOFF, Frame, Manifest, Message,
    pipe::{client_has_data, connect_client},
    read_frame, write_frame,
};
use lesportal_sdk_runtime::{AiReply, ai_chat_start};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    env,
    fs::File,
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};
use tokio::{runtime::Runtime, task::JoinHandle};

pub(crate) fn record_ui_failure(execution: &str, step: &'static str, system_code: Option<u32>) {
    diagnostics::record(Some(execution), None, step, step, system_code);
}

fn setting(key: &str) -> io::Result<String> {
    env::var(key).map_err(io::Error::other)
}

pub fn run(events: &Sender<UiEvent>, actions: mpsc::Receiver<UiAction>) -> io::Result<()> {
    let open = Session::connect(events, actions);
    let mut session = open.inspect_err(|err| {
        diagnostics::record(
            None,
            None,
            "SESSION_CONNECT",
            "IPC_FAILED",
            err.raw_os_error().map(|code| code as u32),
        );
    })?;
    session.serve().inspect_err(|err| {
        diagnostics::record(
            session.window.as_ref().map(|w| w.id.as_str()),
            None,
            "SESSION_IO",
            "IPC_FAILED",
            err.raw_os_error().map(|code| code as u32),
        );
    })
}

struct Window {
    id: String,
    handoff: Option<Arc<AtomicBool>>,
    confirmed: bool,
}

impl Drop for Window {
    fn drop(&mut self) {
        if let Some(active) = &self.handoff {
            active.store(false, Ordering::Release);
        }
    }
}

struct AiRequest {
    ui_id: u64,
    wire_id: String,
    direction: Direction,
}

struct LookupRequest {
    provider: Source,
    ui_id: u64,
    task: JoinHandle<Result<String, LookupError>>,
}

// This execution only raises the existing window. Ongoing work stays with its owner.
struct Refocus {
    id: String,
    handoff: bool,
    active: Arc<AtomicBool>,
}

impl Drop for Refocus {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
    }
}

enum End {
    Completed(&'static str),
    Cancelled,
    Failed(&'static str, Option<u32>),
}

struct Session<'a> {
    manifest: Manifest,
    runtime: String,
    generation: u64,
    pipe: File,
    features: Vec<String>,
    events: &'a Sender<UiEvent>,
    actions: mpsc::Receiver<UiAction>,
    window: Option<Window>,
    refocus: Option<Refocus>,
    ai_request: Option<AiRequest>,
    lookup_requests: Vec<LookupRequest>,
    lookup_runtime: Option<Runtime>,
    sequence: u64,
    completed: VecDeque<String>,
}

impl<'a> Session<'a> {
    fn connect(events: &'a Sender<UiEvent>, actions: mpsc::Receiver<UiAction>) -> io::Result<Self> {
        let manifest = Manifest::parse_embedded(include_bytes!("../package/manifest.json"))?;
        let host = setting("LESPORTAL_HOST_PID")?
            .parse()
            .map_err(io::Error::other)?;
        let mut session = Self {
            manifest,
            pipe: connect_client(&setting("LESPORTAL_PIPE_NAME")?, host)?,
            runtime: setting("LESPORTAL_RUNTIME_ID")?,
            generation: setting("LESPORTAL_GENERATION")?
                .parse()
                .map_err(io::Error::other)?,
            features: Vec::new(),
            events,
            actions,
            window: None,
            refocus: None,
            ai_request: None,
            lookup_requests: Vec::new(),
            lookup_runtime: None,
            sequence: 0,
            completed: VecDeque::new(),
        };
        let Message::Hello { host_api, features } = session.receive()? else {
            return Err(io::Error::other("缺少 Host 握手"));
        };
        let manifest = &session.manifest;
        if !manifest.accepts_host_api(&host_api)?
            || !manifest
                .required_features
                .iter()
                .all(|f| features.contains(f))
        {
            return Err(io::Error::other("Host 缺少翻译插件必需的会话能力"));
        }
        session.features = features
            .into_iter()
            .filter(|f| {
                manifest.required_features.contains(f) || manifest.optional_features.contains(f)
            })
            .collect();
        session.send(Message::Register {
            version: manifest.version.clone(),
            actions: manifest.actions.clone(),
            features: session.features.clone(),
        })?;
        Ok(session)
    }

    fn send(&mut self, message: Message) -> io::Result<()> {
        write_frame(
            &mut self.pipe,
            &Frame::new(
                &self.manifest.plugin_id,
                &self.runtime,
                self.generation,
                message,
            ),
        )
    }
    fn receive(&mut self) -> io::Result<Message> {
        let frame = read_frame(&mut self.pipe)?;
        frame.validate_session(&self.manifest.plugin_id, &self.runtime, self.generation)?;
        Ok(frame.message)
    }
    fn ui(&self, event: UiEvent) -> io::Result<()> {
        self.events
            .send_blocking(event)
            .map_err(|_| io::Error::other("翻译窗口线程已退出"))
    }
    fn remember(&mut self, id: String) {
        self.completed.push_back(id);
        if self.completed.len() > 1024 {
            self.completed.pop_front();
        }
    }
    fn diagnostic(
        &mut self,
        execution: &str,
        child: Option<&str>,
        step: &str,
        code: &str,
        system: Option<u32>,
    ) -> io::Result<()> {
        diagnostics::record(Some(execution), child, step, code, system);
        if self.features.iter().any(|f| f == "diagnostics.events") {
            let event_code = if code.len() <= 32 {
                code
            } else {
                "TRANSLATION_FAILED"
            };
            self.send(Message::Diagnostic {
                level: "error".into(),
                code: event_code.into(),
                execution_id: Some(execution.into()),
            })?;
        }
        Ok(())
    }
    fn error(&mut self, execution_id: String, code: &str) -> io::Result<()> {
        self.send(Message::Error {
            execution_id,
            namespace: format!("plugin:{}", self.manifest.plugin_id),
            code: code.into(),
            message: None,
        })
    }
    fn cancel_request(&mut self, provider: Source, ui_id: Option<u64>) -> io::Result<()> {
        match provider {
            Source::Ai => {
                if let Some(active) = self
                    .ai_request
                    .take_if(|active| ui_id.is_none_or(|id| id == active.ui_id))
                {
                    self.send(Message::AiChatCancel {
                        request_id: active.wire_id,
                    })?;
                }
            }
            _ => {
                if let Some(index) = self.lookup_requests.iter().position(|active| {
                    active.provider == provider && ui_id.is_none_or(|id| id == active.ui_id)
                }) {
                    self.lookup_requests.swap_remove(index).task.abort();
                }
            }
        }
        Ok(())
    }

    fn cancel_all(&mut self) -> io::Result<()> {
        for active in self.lookup_requests.drain(..) {
            active.task.abort();
        }
        self.cancel_request(Source::Ai, None)
    }

    /// New text replaces the owner. Empty invocations only raise its window.
    fn open(
        &mut self,
        id: String,
        action_id: String,
        mut parameters: Value,
        handoff: bool,
    ) -> io::Result<()> {
        if self.completed.contains(&id)
            || self.window.as_ref().is_some_and(|w| w.id == id)
            || self.refocus.as_ref().is_some_and(|f| f.id == id)
        {
            return Ok(());
        }
        if !self
            .manifest
            .actions
            .iter()
            .any(|a| a.action_id == action_id && a.input.validate(&parameters).is_ok())
        {
            self.diagnostic(&id, None, "OPEN_INPUT", "INPUT_INVALID", None)?;
            self.remember(id.clone());
            return self.error(id, "INPUT_INVALID");
        }
        self.send(Message::Accepted {
            execution_id: id.clone(),
        })?;
        let text = match parameters.get_mut("text").map(Value::take) {
            Some(Value::String(text)) if !text.trim().is_empty() => Some(text),
            _ => None,
        };
        self.supersede_refocus()?;
        if text.is_none() && self.window.is_some() {
            self.refocus = Some(Refocus {
                id,
                handoff,
                active: Arc::new(AtomicBool::new(true)),
            });
            return self.present_refocus();
        }
        if let Some(previous) = self.window.take() {
            self.cancel_all()?;
            self.settle(
                &previous.id,
                if previous.confirmed {
                    End::Completed("reopened")
                } else {
                    End::Cancelled
                },
            )?;
        }
        let handoff = handoff.then(|| Arc::new(AtomicBool::new(true)));
        self.window = Some(Window {
            id: id.clone(),
            confirmed: handoff.is_none(),
            handoff: handoff.clone(),
        });
        self.ui(UiEvent::Open {
            execution: id,
            text,
            handoff,
        })
    }

    fn present_refocus(&self) -> io::Result<()> {
        // Finish presenting the owner's initial text before handing focus to a later invocation.
        let Some(owner) = self.window.as_ref().filter(|w| w.confirmed) else {
            return Ok(());
        };
        if let Some(focus) = &self.refocus {
            self.ui(UiEvent::Refocus {
                owner: owner.id.clone(),
                execution: focus.id.clone(),
                handoff: focus.handoff,
                active: focus.active.clone(),
            })?;
        }
        Ok(())
    }

    fn settle(&mut self, id: &str, end: End) -> io::Result<()> {
        match end {
            End::Completed(outcome) => self.send(Message::Result {
                execution_id: id.into(),
                output: json!({"outcome":outcome}),
            })?,
            End::Cancelled => self.send(Message::Cancelled {
                execution_id: id.into(),
            })?,
            End::Failed(step, code) => {
                self.diagnostic(id, None, step, step, code)?;
                self.error(id.into(), step)?;
            }
        }
        self.remember(id.into());
        Ok(())
    }

    fn supersede_refocus(&mut self) -> io::Result<()> {
        // A plain action.invoke only accepts action.cancelled in response to a Host cancellation.
        // A superseded foreground handshake, on the other hand, has not successfully presented.
        if let Some(focus) = &self.refocus {
            let end = if focus.handoff {
                End::Cancelled
            } else {
                End::Completed("superseded")
            };
            self.end_refocus(end)?;
        }
        Ok(())
    }

    fn end_refocus(&mut self, end: End) -> io::Result<()> {
        let Some(focus) = self.refocus.take() else {
            return Ok(());
        };
        focus.active.store(false, Ordering::Release);
        let event = if focus.handoff && matches!(end, End::Completed(_)) {
            UiEvent::ForegroundConfirmed {
                execution: focus.id.clone(),
            }
        } else {
            UiEvent::EndRefocus {
                execution: focus.id.clone(),
            }
        };
        self.ui(event)?;
        self.settle(&focus.id, end)
    }

    fn close(&mut self, end: End) -> io::Result<()> {
        self.supersede_refocus()?;
        let Some(window) = self.window.take() else {
            return Ok(());
        };
        let id = &window.id;
        if let Some(active) = &window.handoff {
            active.store(false, Ordering::Release);
        }
        self.cancel_all()?;
        self.ui(UiEvent::Close {
            execution: id.clone(),
        })?;
        self.settle(
            id,
            if !window.confirmed && matches!(end, End::Completed(_)) {
                End::Cancelled
            } else {
                end
            },
        )
    }

    fn start_ai(
        &mut self,
        id: String,
        number: u64,
        source: String,
        direction: Direction,
    ) -> io::Result<()> {
        self.sequence += 1;
        let wire_id = format!("translation-{}", self.sequence);
        let start = translation::messages(source, direction)
            .map_err(|error| (error.code().to_owned(), error.message()))
            .and_then(|messages| {
                ai_chat_start(
                    &self.manifest,
                    &self.features,
                    wire_id.clone(),
                    Some(&id),
                    messages,
                    false,
                )
                .map_err(|error| {
                    (
                        error.code().to_owned(),
                        diagnostics::ai_message(error.code()),
                    )
                })
            });
        match start {
            Ok(message) => {
                self.send(message)?;
                self.ai_request = Some(AiRequest {
                    ui_id: number,
                    wire_id,
                    direction,
                });
            }
            Err((code, text)) => {
                self.diagnostic(&id, None, "VALIDATE_REQUEST", &code, None)?;
                self.ui(UiEvent::Translated {
                    execution: id,
                    request: number,
                    result: Err(RequestError::ai(text, &code)),
                })?;
            }
        }
        Ok(())
    }

    fn reply(
        &mut self,
        wire_id: String,
        child: Option<String>,
        output: Option<Value>,
        error: Option<String>,
    ) -> io::Result<()> {
        let Some(AiRequest {
            ui_id, direction, ..
        }) = self.ai_request.take_if(|r| r.wire_id == wire_id)
        else {
            return Ok(());
        };
        let Some(id) = self.window.as_ref().map(|w| w.id.clone()) else {
            return Ok(());
        };
        let result = match AiReply::from_result(child, output, error) {
            Ok(reply) => match translation::parse(&reply.text, &reply.finish_reason, direction) {
                Ok(value) => Ok(value),
                Err(error) => {
                    self.diagnostic(
                        &id,
                        Some(&reply.execution_id),
                        "PARSE_TRANSLATION",
                        error.code(),
                        None,
                    )?;
                    Err(RequestError::new(error.message(), false))
                }
            },
            Err(error) => {
                self.diagnostic(&id, error.execution_id(), "AI_CHAT", error.code(), None)?;
                Err(RequestError::ai(
                    diagnostics::ai_message(error.code()),
                    error.code(),
                ))
            }
        };
        self.ui(UiEvent::Translated {
            execution: id,
            request: ui_id,
            result,
        })
    }
    fn ui_action(&mut self, action: UiAction) -> io::Result<()> {
        let id = action.execution();
        let refocus = self.refocus.as_ref().filter(|f| f.id == id);
        let window = self.window.as_ref().filter(|w| w.id == id);
        if window.is_none() && refocus.is_none() {
            return Ok(());
        }
        let handoff = refocus.is_some_and(|f| f.handoff) || window.is_some_and(|w| !w.confirmed);
        match action {
            UiAction::Refocused { .. } if refocus.is_some_and(|f| !f.handoff) => {
                self.end_refocus(End::Completed("refocused"))
            }
            UiAction::ForegroundReady { execution, hwnd } if handoff => {
                self.send(Message::ForegroundReady {
                    execution_id: execution,
                    window_id: "translation".into(),
                    hwnd,
                })
            }
            UiAction::ForegroundAttempted { execution, result } if handoff => {
                self.send(Message::ForegroundAttempted {
                    execution_id: execution,
                    activated: result.is_ok(),
                    system_code: result.err().flatten(),
                })
            }
            UiAction::Translate {
                execution,
                provider,
                request,
                source,
                direction,
            } if window.is_some_and(|w| w.confirmed) => {
                self.cancel_request(provider, None)?;
                match provider {
                    Source::Ai => self.start_ai(execution, request, source, direction),
                    _ => self.start_lookup(execution, request, provider, source, direction),
                }
            }
            UiAction::CancelRequest {
                provider, request, ..
            } if window.is_some() => self.cancel_request(provider, Some(request)),
            UiAction::Close { .. } if window.is_some() => self.close(End::Completed("closed")),
            UiAction::Failed {
                step, system_code, ..
            } => {
                let end = End::Failed(step, system_code);
                if refocus.is_some() {
                    self.end_refocus(end)
                } else {
                    self.close(end)
                }
            }
            UiAction::Report {
                execution,
                step,
                system_code,
            } => self.diagnostic(&execution, None, step, step, system_code),
            _ => Ok(()),
        }
    }

    fn serve(&mut self) -> io::Result<()> {
        let mode = setting("LESPORTAL_START_MODE")?;
        let mut active = mode == "normal";
        let diagnostics = self.features.iter().any(|f| f == "diagnostics.events");
        loop {
            // With no window there is no UI work until the next Host invocation.
            let mut idle = self.window.is_none();
            while idle || client_has_data(&self.pipe)? {
                idle = false;
                let message = self.receive()?;
                let handoff = matches!(message, Message::ForegroundInvoke { .. });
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
                    } if active
                        && (!handoff || self.features.iter().any(|f| f == FOREGROUND_HANDOFF)) =>
                    {
                        self.open(execution_id, action_id, parameters, handoff)?
                    }
                    Message::ForegroundProceed {
                        execution_id,
                        expected_foreground,
                    } => {
                        if self
                            .refocus
                            .as_ref()
                            .is_some_and(|f| f.id == execution_id && f.handoff)
                            || self
                                .window
                                .as_ref()
                                .is_some_and(|w| w.id == execution_id && !w.confirmed)
                        {
                            self.ui(UiEvent::ForegroundProceed {
                                execution: execution_id,
                                expected: expected_foreground,
                            })?;
                        }
                    }
                    Message::ForegroundResult {
                        execution_id,
                        status,
                        system_code,
                    } => {
                        let end = match status.as_str() {
                            "activated" => End::Completed("refocused"),
                            "cancelled" => End::Cancelled,
                            _ => End::Failed("WINDOW_FOREGROUND_FAILED", system_code),
                        };
                        if self
                            .refocus
                            .as_ref()
                            .is_some_and(|f| f.id == execution_id && f.handoff)
                        {
                            self.end_refocus(end)?;
                        } else if let Some(w) = self
                            .window
                            .as_mut()
                            .filter(|w| w.id == execution_id && !w.confirmed)
                        {
                            if matches!(end, End::Completed(_)) {
                                w.confirmed = true;
                                self.ui(UiEvent::ForegroundConfirmed {
                                    execution: execution_id,
                                })?;
                                self.present_refocus()?;
                            } else {
                                self.close(end)?;
                            }
                        }
                    }
                    Message::AiChatResult {
                        request_id,
                        child,
                        output,
                        error,
                    } => self.reply(request_id, child, output, error)?,
                    Message::Cancel { execution_id } => {
                        if self.refocus.as_ref().is_some_and(|f| f.id == execution_id) {
                            self.end_refocus(End::Cancelled)?;
                        } else if self.window.as_ref().is_some_and(|w| w.id == execution_id) {
                            self.close(End::Cancelled)?
                        }
                    }
                    Message::Ping { sequence } => self.send(Message::Pong { sequence })?,
                    Message::SetBackground { .. } => {
                        self.send(Message::BackgroundState { enabled: false })?
                    }
                    Message::PrepareUpgrade {
                        from_schema: 0,
                        to_schema: 0,
                    } if mode == "upgrade-check" => self.send(Message::UpgradePrepared {
                        data_schema_version: 0,
                    })?,
                    Message::PrepareUpgrade { .. } if mode == "upgrade-check" => {
                        self.send(Message::UpgradeRejected {
                            code: "SCHEMA_UNSUPPORTED".into(),
                        })?
                    }
                    Message::ActivateUpgrade if mode != "upgrade-check" => active = true,
                    Message::Stop => {
                        self.close(End::Completed("closed"))?;
                        return Ok(());
                    }
                    _ => return Err(io::Error::other("翻译会话收到意外消息")),
                }
            }
            for _ in 0..64 {
                match self.actions.try_recv() {
                    Ok(action) => self.ui_action(action)?,
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        return Err(io::Error::other("翻译窗口线程已断开"));
                    }
                }
            }
            self.advance_lookup()?;
            if active && diagnostics {
                while let Some(code) = lesportal_ui::design::take_ui_diagnostic() {
                    self.send(Message::Diagnostic {
                        level: "warn".into(),
                        code,
                        execution_id: None,
                    })?;
                }
            }
            if self.window.is_some() {
                thread::sleep(Duration::from_millis(8));
            }
        }
    }
}
