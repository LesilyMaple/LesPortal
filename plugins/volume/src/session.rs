use crate::{
    diagnostics,
    placement::Anchor,
    window::{Call, Event, Reply},
};
use async_channel::Sender;
use lesportal_protocol::{
    FOREGROUND_HANDOFF, Frame, Manifest, Message,
    pipe::{client_has_data, connect_client},
    read_frame, write_frame,
};
use std::{
    collections::{HashMap, VecDeque},
    env,
    fs::File,
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

fn env_value(name: &str) -> io::Result<String> {
    env::var(name).map_err(io::Error::other)
}

pub fn run(events: &Sender<Event>, responses: mpsc::Receiver<Reply>) -> io::Result<()> {
    let mut session = Session::connect(events).inspect_err(|e| {
        diagnostics::record(None, "SESSION_CONNECT", e.raw_os_error().map(|n| n as u32));
    })?;
    session.serve(responses).inspect_err(|e| {
        for id in session.active.keys() {
            diagnostics::record(Some(id), "SESSION_IO", e.raw_os_error().map(|n| n as u32));
        }
        if session.active.is_empty() {
            diagnostics::record(None, "SESSION_IO", e.raw_os_error().map(|n| n as u32));
        }
    })
}

struct Session<'a> {
    pipe: File,
    manifest: Manifest,
    runtime: String,
    generation: u64,
    host_pid: u32,
    events: &'a Sender<Event>,
    features: Vec<String>,
    active: HashMap<String, Arc<AtomicBool>>,
    completed: VecDeque<String>,
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        for flag in self.active.values() {
            flag.store(false, Ordering::Release);
        }
    }
}

impl<'a> Session<'a> {
    fn connect(events: &'a Sender<Event>) -> io::Result<Self> {
        let manifest = Manifest::parse_embedded(include_bytes!("../package/manifest.json"))?;
        let host_pid = env_value("LESPORTAL_HOST_PID")?
            .parse()
            .map_err(io::Error::other)?;
        let mut session = Self {
            pipe: connect_client(&env_value("LESPORTAL_PIPE_NAME")?, host_pid)?,
            manifest,
            runtime: env_value("LESPORTAL_RUNTIME_ID")?,
            generation: env_value("LESPORTAL_GENERATION")?
                .parse()
                .map_err(io::Error::other)?,
            host_pid,
            events,
            features: Vec::new(),
            active: HashMap::new(),
            completed: VecDeque::new(),
        };
        let Message::Hello { host_api, features } = session.receive()? else {
            return Err(io::Error::other("缺少 Host 握手"));
        };
        if !session.manifest.accepts_host_api(&host_api)?
            || session
                .manifest
                .required_features
                .iter()
                .any(|f| !features.contains(f))
        {
            return Err(io::Error::other("Host 缺少混音器所需会话能力"));
        }
        session.features = features
            .into_iter()
            .filter(|f| {
                session.manifest.required_features.contains(f)
                    || session.manifest.optional_features.contains(f)
            })
            .collect();
        session.send(Message::Register {
            version: session.manifest.version.clone(),
            actions: session.manifest.actions.clone(),
            features: session.features.clone(),
        })?;
        Ok(session)
    }

    fn receive(&mut self) -> io::Result<Message> {
        let frame = read_frame(&mut self.pipe)?;
        frame.validate_session(&self.manifest.plugin_id, &self.runtime, self.generation)?;
        Ok(frame.message)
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
    fn ui(&self, event: Event) -> io::Result<()> {
        self.events
            .send_blocking(event)
            .map_err(|_| io::Error::other("混音器窗口线程已退出"))
    }
    fn retire(&mut self, id: &str) {
        if let Some(flag) = self.active.remove(id) {
            flag.store(false, Ordering::Release);
        }
        self.completed.push_back(id.into());
        if self.completed.len() > 1024 {
            self.completed.pop_front();
        }
    }
    fn fail(&mut self, id: String, step: &'static str, os: Option<u32>) -> io::Result<()> {
        diagnostics::record(Some(&id), step, os);
        if self.features.iter().any(|f| f == "diagnostics.events") {
            self.send(Message::Diagnostic {
                level: "error".into(),
                code: step.into(),
                execution_id: Some(id.clone()),
            })?;
        }
        self.retire(&id);
        self.send(Message::Error {
            execution_id: id,
            namespace: format!("plugin:{}", self.manifest.plugin_id),
            code: step.into(),
            message: None,
        })
    }
    fn invoke(
        &mut self,
        id: String,
        action: String,
        input: serde_json::Value,
        handoff: bool,
    ) -> io::Result<()> {
        if self.active.contains_key(&id) || self.completed.contains(&id) {
            return Ok(());
        }
        if !self
            .manifest
            .actions
            .iter()
            .any(|a| a.action_id == action && a.input.validate(&input).is_ok())
        {
            return self.fail(id, "INPUT_INVALID", None);
        }
        self.send(Message::Accepted {
            execution_id: id.clone(),
        })?;
        let live = Arc::new(AtomicBool::new(true));
        self.active.insert(id.clone(), live.clone());
        self.ui(Event::Invoke {
            call: Call::new(id, handoff, live),
            anchor: Anchor::at_pointer(),
            host: self.host_pid,
        })
    }
    fn response(&mut self, reply: Reply) -> io::Result<()> {
        let (id, message) = match reply {
            Reply::Ready(id, hwnd) => (
                id.clone(),
                Message::ForegroundReady {
                    execution_id: id,
                    window_id: "mixer".into(),
                    hwnd,
                },
            ),
            Reply::Attempted(id, result) => (
                id.clone(),
                Message::ForegroundAttempted {
                    execution_id: id,
                    activated: result.is_ok(),
                    system_code: result.err().flatten(),
                },
            ),
            Reply::Complete(id) if self.active.contains_key(&id) => {
                self.retire(&id);
                return self.send(Message::Result {
                    execution_id: id,
                    output: serde_json::json!({"outcome":"closed"}),
                });
            }
            Reply::Dismissed(id) if self.active.contains_key(&id) => return self.cancel(id),
            Reply::Failed(id, (step, code)) if self.active.contains_key(&id) => {
                return self.fail(id, step, code);
            }
            _ => return Ok(()),
        };
        if self.active.contains_key(&id) {
            self.send(message)?;
        }
        Ok(())
    }
    fn cancel(&mut self, id: String) -> io::Result<()> {
        self.retire(&id);
        self.send(Message::Cancelled { execution_id: id })
    }
    fn abort(&mut self, id: String, failure: Option<Option<u32>>) -> io::Result<()> {
        let Some(flag) = self.active.get(&id) else {
            return Ok(());
        };
        flag.store(false, Ordering::Release);
        self.ui(Event::Abort(id.clone()))?;
        match failure {
            Some(code) => self.fail(id, "WINDOW_FOREGROUND_FAILED", code),
            None => self.cancel(id),
        }
    }
    fn serve(&mut self, responses: mpsc::Receiver<Reply>) -> io::Result<()> {
        let mode = env_value("LESPORTAL_START_MODE")?;
        let mut enabled = mode == "normal";
        let diagnostics = self.features.iter().any(|f| f == "diagnostics.events");
        loop {
            // Hidden and idle sessions block on the pipe until Host calls again.
            let mut idle = self.active.is_empty();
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
                    } if enabled
                        && (!handoff || self.features.iter().any(|f| f == FOREGROUND_HANDOFF)) =>
                    {
                        self.invoke(execution_id, action_id, parameters, handoff)?
                    }
                    Message::ForegroundProceed {
                        execution_id,
                        expected_foreground,
                    } => {
                        if self.active.contains_key(&execution_id) {
                            self.ui(Event::Proceed(execution_id, expected_foreground))?;
                        }
                    }
                    Message::ForegroundResult {
                        execution_id,
                        status,
                        system_code,
                    } => {
                        if self.active.contains_key(&execution_id) {
                            match status.as_str() {
                                "activated" => self.ui(Event::Confirmed(execution_id))?,
                                "cancelled" => self.abort(execution_id, None)?,
                                _ => self.abort(execution_id, Some(system_code))?,
                            }
                        }
                    }
                    Message::Cancel { execution_id } => self.abort(execution_id, None)?,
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
                    Message::ActivateUpgrade if mode != "upgrade-check" => enabled = true,
                    Message::Stop => return Ok(()),
                    _ => return Err(io::Error::other("混音器收到意外会话消息")),
                }
            }
            while let Ok(reply) = responses.try_recv() {
                self.response(reply)?;
            }
            if enabled && diagnostics {
                while let Some(code) = lesportal_ui::design::take_ui_diagnostic() {
                    self.send(Message::Diagnostic {
                        level: "warn".into(),
                        code,
                        execution_id: None,
                    })?;
                }
            }
            if !self.active.is_empty() {
                std::thread::sleep(Duration::from_millis(8));
            }
        }
    }
}
