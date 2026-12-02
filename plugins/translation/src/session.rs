mod diagnostics;

use crate::{
    bridge::{UiAction, UiEvent},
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

struct Request {
    wire_id: String,
    ui_id: u64,
    direction: Direction,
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
    request: Option<Request>,
    sequence: u64,
    completed: VecDeque<String>,
}

impl<'a> Session<'a> {
    fn connect(events: &'a Sender<UiEvent>, actions: mpsc::Receiver<UiAction>) -> io::Result<Self> {
        let manifest = Manifest::parse(include_bytes!("../package/manifest.json"))?;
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
            request: None,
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
        step: &'static str,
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
    fn cancel_request(&mut self) -> io::Result<()> {
        if let Some(request) = self.request.take() {
            self.send(Message::AiChatCancel {
                request_id: request.wire_id,
            })?;
        }
        Ok(())
    }

    /// A second invocation hands the existing physical window to a fresh foreground execution.
    /// Its old requests must not publish into the new view, even if cancellation races a reply.
    fn open(
        &mut self,
        id: String,
        action_id: String,
        parameters: Value,
        handoff: bool,
    ) -> io::Result<()> {
        if self.completed.contains(&id) || self.window.as_ref().is_some_and(|w| w.id == id) {
            return Ok(());
        }
        let valid = self
            .manifest
            .actions
            .iter()
            .find(|a| a.action_id == action_id)
            .is_some_and(|a| {
                a.action_id == "translation.open" && a.input.validate(&parameters).is_ok()
            });
        if !valid {
            self.diagnostic(&id, None, "OPEN_INPUT", "INPUT_INVALID", None)?;
            self.remember(id.clone());
            return self.error(id, "INPUT_INVALID");
        }
        self.send(Message::Accepted {
            execution_id: id.clone(),
        })?;
        if let Some(previous) = self.window.take() {
            self.cancel_request()?;
            self.settle(&previous, "reopened")?;
        }
        let text = parameters
            .get("text")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned);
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

    fn settle(&mut self, window: &Window, outcome: &str) -> io::Result<()> {
        let id = window.id.clone();
        if window.confirmed {
            self.send(Message::Result {
                execution_id: id.clone(),
                output: json!({"outcome":outcome}),
            })?;
        } else {
            self.send(Message::Cancelled {
                execution_id: id.clone(),
            })?;
        }
        self.remember(id);
        Ok(())
    }

    fn close(
        &mut self,
        cancelled: bool,
        failure: Option<(&'static str, Option<u32>)>,
    ) -> io::Result<()> {
        let Some(window) = self.window.take() else {
            return Ok(());
        };
        let id = &window.id;
        if let Some(active) = &window.handoff {
            active.store(false, Ordering::Release);
        }
        self.cancel_request()?;
        self.ui(UiEvent::Close {
            execution: id.clone(),
        })?;
        match failure {
            Some((step, system_code)) => {
                self.diagnostic(id, None, step, step, system_code)?;
                self.error(id.clone(), step)?;
            }
            None if cancelled => self.send(Message::Cancelled {
                execution_id: id.clone(),
            })?,
            None => return self.settle(&window, "closed"),
        }
        self.remember(id.clone());
        Ok(())
    }

    fn start_translation(
        &mut self,
        id: String,
        number: u64,
        source: String,
        direction: Direction,
    ) -> io::Result<()> {
        self.cancel_request()?;
        self.sequence += 1;
        let wire_id = format!("translation-{}", self.sequence);
        let start = translation::messages(&source, direction)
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
                self.request = Some(Request {
                    wire_id,
                    ui_id: number,
                    direction,
                });
            }
            Err((code, text)) => {
                self.diagnostic(&id, None, "VALIDATE_REQUEST", &code, None)?;
                self.ui(UiEvent::Translated {
                    execution: id,
                    request: number,
                    result: Err(text.into()),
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
        if self.request.as_ref().is_none_or(|r| r.wire_id != wire_id) {
            return Ok(());
        }
        let Some(request) = self.request.take() else {
            return Ok(());
        };
        let Some(id) = self.window.as_ref().map(|w| w.id.clone()) else {
            return Ok(());
        };
        let result = match AiReply::from_result(child, output, error) {
            Ok(reply) => {
                match translation::parse(&reply.text, &reply.finish_reason, request.direction) {
                    Ok(value) => Ok(value),
                    Err(error) => {
                        self.diagnostic(
                            &id,
                            Some(&reply.execution_id),
                            "PARSE_TRANSLATION",
                            error.code(),
                            None,
                        )?;
                        Err(error.message().to_owned())
                    }
                }
            }
            Err(error) => {
                self.diagnostic(&id, error.execution_id(), "AI_CHAT", error.code(), None)?;
                Err(format!(
                    "{}（{}）",
                    diagnostics::ai_message(error.code()),
                    error.code()
                ))
            }
        };
        self.ui(UiEvent::Translated {
            execution: id,
            request: request.ui_id,
            result,
        })
    }
    fn ui_action(&mut self, action: UiAction) -> io::Result<()> {
        let Some(window) = self.window.as_ref().filter(|w| w.id == action.execution()) else {
            return Ok(());
        };
        match action {
            UiAction::ForegroundReady { execution, hwnd } if !window.confirmed => {
                self.send(Message::ForegroundReady {
                    execution_id: execution,
                    window_id: "translation".into(),
                    hwnd,
                })
            }
            UiAction::ForegroundAttempted { execution, result } if !window.confirmed => {
                self.send(Message::ForegroundAttempted {
                    execution_id: execution,
                    activated: result.is_ok(),
                    system_code: result.err().flatten(),
                })
            }
            UiAction::Translate {
                execution,
                request,
                source,
                direction,
            } if window.confirmed => self.start_translation(execution, request, source, direction),
            UiAction::CancelRequest { request, .. }
                if self.request.as_ref().is_some_and(|r| r.ui_id == request) =>
            {
                self.cancel_request()
            }
            UiAction::Close { .. } => self.close(false, None),
            UiAction::Failed {
                step, system_code, ..
            } => self.close(false, Some((step, system_code))),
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
        loop {
            while client_has_data(&self.pipe)? {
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
                        if let Some(w) = self
                            .window
                            .as_mut()
                            .filter(|w| w.id == execution_id && !w.confirmed)
                        {
                            if status == "activated" {
                                w.confirmed = true;
                                self.ui(UiEvent::ForegroundConfirmed {
                                    execution: execution_id,
                                })?;
                            } else if status == "cancelled" {
                                self.close(true, None)?;
                            } else {
                                self.close(false, Some(("WINDOW_FOREGROUND_FAILED", system_code)))?;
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
                        if self.window.as_ref().is_some_and(|w| w.id == execution_id) {
                            self.close(true, None)?
                        }
                    }
                    Message::Ping { sequence } => self.send(Message::Pong { sequence })?,
                    Message::SetBackground { enabled: false } => {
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
                        self.close(true, None)?;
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
            thread::sleep(Duration::from_millis(if self.window.is_some() {
                8
            } else {
                25
            }));
        }
    }
}
