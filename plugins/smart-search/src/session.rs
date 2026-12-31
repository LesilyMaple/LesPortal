use crate::{
    Failure,
    route::{Engine, Plan, recognize},
    ui::Request,
};
use lesportal_protocol::{
    Frame, Manifest, Message, parse_json,
    pipe::{client_has_data, connect_client},
    read_frame, write_frame,
};
use serde_json::json;
use std::{
    collections::{HashMap, VecDeque},
    env,
    fs::File,
    io,
    sync::mpsc,
    thread,
    time::Duration,
};

type Outcome = Result<&'static str, Failure>;

enum Update {
    Report(Failure),
    Finish(Outcome),
}

#[derive(Clone)]
pub(super) struct Ticket {
    id: String,
    updates: mpsc::Sender<(String, Update)>,
    // The session owns the sole sender until the action ends or is cancelled.
    pub closed: async_channel::Receiver<()>,
}

impl Ticket {
    pub fn report(&self, error: Failure) {
        let _ = self.updates.send((self.id.clone(), Update::Report(error)));
    }

    pub fn finish(&self, outcome: Outcome) {
        let _ = self
            .updates
            .send((self.id.clone(), Update::Finish(outcome)));
    }
}

struct Session {
    manifest: Manifest,
    pipe: File,
    runtime: String,
    generation: u64,
}

fn setting(key: &str) -> io::Result<String> {
    env::var(key).map_err(io::Error::other)
}

impl Session {
    fn connect() -> io::Result<Self> {
        let host = setting("LESPORTAL_HOST_PID")?
            .parse()
            .map_err(io::Error::other)?;
        let mut session = Self {
            manifest: Manifest::parse_embedded(include_bytes!("../package/manifest.json"))?,
            pipe: connect_client(&setting("LESPORTAL_PIPE_NAME")?, host)?,
            runtime: setting("LESPORTAL_RUNTIME_ID")?,
            generation: setting("LESPORTAL_GENERATION")?
                .parse()
                .map_err(io::Error::other)?,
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
            return Err(io::Error::other("Host 缺少智能搜索所需的能力"));
        }
        session.send(Message::Register {
            version: manifest.version.clone(),
            actions: manifest.actions.clone(),
            features: features
                .into_iter()
                .filter(|f| {
                    manifest.required_features.contains(f) || manifest.optional_features.contains(f)
                })
                .collect(),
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

    fn report(&mut self, id: &str, error: Failure) -> io::Result<()> {
        let mut diagnostic = |code| {
            self.send(Message::Diagnostic {
                level: "error".into(),
                execution_id: Some(id.to_owned()),
                code,
            })
        };
        diagnostic(error.step.into())?;
        if let Some(code) = error.code {
            diagnostic(format!("WIN32_{code:08X}"))?;
        }
        Ok(())
    }

    fn end(&mut self, execution_id: String, result: Outcome) -> io::Result<()> {
        let message = match result {
            Ok(kind) => Message::Result {
                execution_id,
                output: json!({"outcome":kind}),
            },
            Err(error) => {
                self.report(&execution_id, error)?;
                Message::Error {
                    execution_id,
                    namespace: format!("plugin:{}", self.manifest.plugin_id),
                    code: error.step.into(),
                    message: Some(error.message.into()),
                }
            }
        };
        self.send(message)
    }
}

fn start(windows: &async_channel::Sender<Request>, ticket: Ticket, text: &str, engine: &Engine) {
    match recognize(text, engine) {
        Ok(plan @ (Plan::Web { .. } | Plan::Path(_))) => {
            // Shell handlers may block. Keep the pipe responsive to cancellation and heartbeats.
            let worker = ticket.clone();
            if let Err(error) = thread::Builder::new().spawn(move || {
                if !worker.closed.is_closed() {
                    worker.finish(plan.launch());
                }
            }) {
                let mut failure = Failure::new("LAUNCH_THREAD", "无法启动处理任务，请稍后重试。");
                failure.code = error.raw_os_error().map(|n| n as u32);
                ticket.finish(Err(failure));
            }
        }
        plan => {
            // Keep recoverable input errors next to the editable text. The Host
            // only displays a generic message for plugin-specific error codes.
            if let Err(failure) = plan {
                if failure.step == "INPUT_INVALID" {
                    ticket.finish(Err(failure));
                    return;
                }
                ticket.report(failure);
            }
            let request = Request {
                ticket: ticket.clone(),
                text: text.into(),
                engine: engine.clone(),
                plan,
            };
            if windows.try_send(request).is_err() {
                ticket.finish(Err(Failure::new(
                    "WINDOW_UNAVAILABLE",
                    "无法打开智能搜索，请重新启用插件。",
                )));
            }
        }
    }
}

pub(super) fn run(windows: async_channel::Sender<Request>) -> io::Result<()> {
    let settings = parse_json(setting("LESPORTAL_PLUGIN_SETTINGS_JSON")?.as_bytes())?;
    let engine = Engine::new(settings["engine"].as_str().unwrap_or_default());
    let mut session = Session::connect()?;
    // diagnostics.events is required. Standby waits for the first Host message
    // below, since this plugin does not negotiate upgrade.prepare.
    let diagnostics = matches!(
        env::var("LESPORTAL_START_MODE").as_deref(),
        Ok("normal" | "upgrade-standby")
    );
    let (updates, replies) = mpsc::channel();
    let mut active = HashMap::new();
    let mut seen = VecDeque::new();
    loop {
        if active.is_empty() || client_has_data(&session.pipe)? {
            match session.receive()? {
                Message::Invoke {
                    execution_id: id,
                    action_id,
                    parameters,
                } => {
                    let action = &session.manifest.actions[0];
                    if action.action_id != action_id || id.is_empty() || id.len() > 128 {
                        return Err(io::Error::other("无效的智能搜索调用"));
                    }
                    action.input.validate(&parameters)?;
                    if active.contains_key(&id) {
                        continue;
                    }
                    session.send(Message::Accepted {
                        execution_id: id.clone(),
                    })?;
                    if seen.contains(&id) {
                        session.end(
                            id,
                            Err(Failure::new(
                                "DUPLICATE_EXECUTION",
                                "重复调用，请重新触发。",
                            )),
                        )?;
                        continue;
                    }
                    seen.push_back(id.clone());
                    if seen.len() > 1024 {
                        seen.pop_front();
                    }
                    let (cancel, closed) = async_channel::bounded(1);
                    active.insert(id.clone(), cancel);
                    let ticket = Ticket {
                        id,
                        closed,
                        updates: updates.clone(),
                    };
                    start(
                        &windows,
                        ticket,
                        parameters["text"].as_str().unwrap_or_default().trim(),
                        &engine,
                    );
                }
                Message::Cancel { execution_id } => {
                    if active.remove(&execution_id).is_some() {
                        session.send(Message::Cancelled { execution_id })?;
                    }
                }
                Message::Ping { sequence } => session.send(Message::Pong { sequence })?,
                Message::SetBackground { .. } => {
                    session.send(Message::BackgroundState { enabled: false })?
                }
                Message::ActivateUpgrade => {}
                Message::Stop => return Ok(()),
                _ => return Err(io::Error::other("智能搜索收到意外消息")),
            }
        }
        for (id, update) in replies.try_iter() {
            if !active.contains_key(&id) {
                continue;
            }
            match update {
                Update::Report(error) => session.report(&id, error)?,
                Update::Finish(outcome) => {
                    active.remove(&id);
                    session.end(id, outcome)?;
                }
            }
        }
        if diagnostics {
            while let Some(code) = lesportal_ui::design::take_ui_diagnostic() {
                session.send(Message::Diagnostic {
                    level: "warn".into(),
                    code,
                    execution_id: None,
                })?;
            }
        }
        if !active.is_empty() {
            thread::sleep(Duration::from_millis(10));
        }
    }
}
