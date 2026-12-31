//! Minimal runtime for short synchronous actions and Host-authorized background work.
mod ai;
pub use ai::{AiCancellation, AiChat, AiReply, ai_chat_start};
pub use lesportal_protocol::AiMessage;

use std::{
    borrow::Cow,
    collections::VecDeque,
    env,
    fs::File,
    io,
    time::{Duration, Instant},
};

use lesportal_protocol::{Frame, Manifest, Message, pipe::connect_client, read_frame, write_frame};
use serde_json::Value;

#[derive(Debug)]
pub struct ActionError {
    code: Cow<'static, str>,
    execution_id: Option<String>,
}
impl ActionError {
    pub fn new(code: &'static str) -> Self {
        Self {
            code: Cow::Borrowed(code),
            execution_id: None,
        }
    }

    pub fn code(&self) -> &str {
        &self.code
    }

    pub fn execution_id(&self) -> Option<&str> {
        self.execution_id.as_deref()
    }
}

pub trait Plugin {
    fn invoke(
        &mut self,
        action: &str,
        input: Value,
        cx: &mut ActionContext<'_>,
    ) -> Result<Value, ActionError>;
    fn set_background(&mut self, _enabled: bool) {}

    /// Called on the IPC thread only while Host background execution is enabled.
    /// Return an interval to process queued background work with an ActionContext.
    fn background_interval(&self) -> Option<Duration> {
        None
    }
    fn background_tick(&mut self, _cx: &mut ActionContext<'_>) {}
}

fn invalid(text: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, text)
}
fn env_value(name: &str) -> io::Result<String> {
    env::var(name).map_err(|_| {
        invalid(&format!(
            "缺少 {name}，请通过 Host 或 SDK simulate 启动插件"
        ))
    })
}

struct Wire {
    pipe: File,
    plugin: String,
    runtime: String,
    generation: u64,
    features: Vec<String>,
    queued: VecDeque<Message>,
    sequence: u64,
}
impl Wire {
    fn receive(&mut self) -> io::Result<Message> {
        if let Some(message) = self.queued.pop_front() {
            return Ok(message);
        }
        self.read_pipe()
    }
    fn read_pipe(&mut self) -> io::Result<Message> {
        let frame = read_frame(&mut self.pipe)?;
        frame.validate_session(&self.plugin, &self.runtime, self.generation)?;
        Ok(frame.message)
    }
    fn feature(&self, name: &str) -> bool {
        self.features.iter().any(|f| f == name)
    }
    fn request_id(&mut self) -> String {
        self.sequence += 1;
        format!("sdk-{}", self.sequence)
    }
    // While waiting for one Host reply, keep other invocations in arrival order.
    fn reply(&mut self, expected: impl Fn(&Message) -> bool) -> io::Result<Message> {
        loop {
            let message = self.read_pipe()?;
            if expected(&message) {
                return Ok(message);
            }
            self.defer(message)?;
        }
    }
    fn defer(&mut self, message: Message) -> io::Result<()> {
        match message {
            Message::Ping { sequence } if self.feature("runtime.control") => {
                self.send(Message::Pong { sequence })
            }
            Message::Stop => {
                self.queued.push_front(Message::Stop);
                Err(invalid("Host 正在停止插件"))
            }
            Message::Cancel { execution_id } => {
                if let Some(index) = self.queued.iter().position(|m| {
                    matches!(m, Message::Invoke { execution_id: id, .. } if *id == execution_id)
                }) {
                    self.queued.remove(index);
                    self.send(Message::Cancelled { execution_id })?;
                }
                Ok(())
            }
            Message::Invoke {
                execution_id,
                action_id,
                parameters,
            } => {
                if self.queued.iter().any(
                    |m| matches!(m, Message::Invoke {execution_id: id, ..} if id == &execution_id),
                ) {
                    return Ok(());
                }
                if self.queued.len() >= 32 {
                    return self.error(execution_id.clone(), "BUSY");
                }
                self.send(Message::Accepted {
                    execution_id: execution_id.clone(),
                })?;
                self.queued.push_back(Message::Invoke {
                    execution_id,
                    action_id,
                    parameters,
                });
                Ok(())
            }
            work @ Message::SetBackground { .. } => {
                self.queued
                    .retain(|m| !matches!(m, Message::SetBackground { .. }));
                self.queued.push_back(work);
                Ok(())
            }
            _ => Err(invalid("Host 应答与请求或当前时序不符")),
        }
    }
    fn send(&mut self, message: Message) -> io::Result<()> {
        write_frame(
            &mut self.pipe,
            &Frame::new(&self.plugin, &self.runtime, self.generation, message),
        )
    }
    fn error(&mut self, id: String, code: &str) -> io::Result<()> {
        let valid = !code.is_empty()
            && code.len() <= 64
            && code
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
        self.send(Message::Error {
            execution_id: id,
            namespace: format!("plugin:{}", self.plugin),
            code: if valid { code } else { "PLUGIN_ERROR" }.to_owned(),
            message: None,
        })
    }
}

pub struct ActionContext<'a> {
    wire: &'a mut Wire,
    manifest: &'a Manifest,
    settings: &'a Value,
    execution: Option<&'a str>,
    cancelled: bool,
}

impl<'a> ActionContext<'a> {
    /// Send the shortcut declared for this action to its original interactive target.
    pub fn send_foreground_chord(&mut self) -> Result<(), ActionError> {
        let id = self
            .execution
            .ok_or(ActionError::new("CHORD_NO_EXECUTION"))?;
        if !self.wire.feature(lesportal_protocol::FOREGROUND_CHORD) {
            return Err(ActionError::new("CHORD_NOT_DECLARED"));
        }
        let request_failed = |_| ActionError::new("CHORD_REQUEST_FAILED");
        self.wire
            .send(Message::ForegroundChordRequest {
                execution_id: id.to_owned(),
            })
            .map_err(request_failed)?;
        let reply = self
            .wire
            .reply(|message| {
                matches!(message,
                    Message::ForegroundChordResult { execution_id, .. } if execution_id == id
                )
            })
            .map_err(request_failed)?;
        let Message::ForegroundChordResult {
            status,
            step,
            system_code,
            ..
        } = reply
        else {
            unreachable!()
        };
        if status == "sent" {
            return Ok(());
        }
        Err(self
            .foreground_error(
                id,
                format!("CHORD_{step}"),
                system_code,
                status == "cancelled",
            )
            .map_err(request_failed)?)
    }

    /// Toggle the topmost state of the external window captured by this invocation.
    /// Returns the resulting state after Host reads it back from Windows.
    pub fn toggle_foreground_topmost(&mut self) -> Result<bool, ActionError> {
        let id = self
            .execution
            .ok_or(ActionError::new("TOPMOST_NO_EXECUTION"))?;
        if !self.wire.feature(lesportal_protocol::FOREGROUND_TOPMOST) {
            return Err(ActionError::new("TOPMOST_NOT_DECLARED"));
        }
        let request_failed = |_| ActionError::new("TOPMOST_REQUEST_FAILED");
        self.wire
            .send(Message::ForegroundTopmostRequest {
                execution_id: id.to_owned(),
            })
            .map_err(request_failed)?;
        let reply = self
            .wire
            .reply(|message| {
                matches!(message,
                    Message::ForegroundTopmostResult { execution_id, .. } if execution_id == id
                )
            })
            .map_err(request_failed)?;
        let Message::ForegroundTopmostResult {
            status,
            step,
            system_code,
            ..
        } = reply
        else {
            unreachable!()
        };
        match status.as_str() {
            "pinned" => Ok(true),
            "unpinned" => Ok(false),
            "failed" | "cancelled" => Err(self
                .foreground_error(
                    id,
                    format!("TOPMOST_{step}"),
                    system_code,
                    status == "cancelled",
                )
                .map_err(request_failed)?),
            _ => Err(ActionError::new("TOPMOST_INVALID_REPLY")),
        }
    }

    fn foreground_error(
        &mut self,
        id: &str,
        code: String,
        system_code: Option<u32>,
        cancelled: bool,
    ) -> io::Result<ActionError> {
        // Only Host operation names and numeric Win32 errors enter local diagnostics.
        if self.wire.feature("diagnostics.events") {
            let mut report = |code: String| {
                self.wire.send(Message::Diagnostic {
                    execution_id: Some(id.to_owned()),
                    level: "warn".into(),
                    code,
                })
            };
            report(code.clone())?;
            if let Some(code) = system_code {
                report(format!("WIN32_{code:08X}"))?;
            }
        }
        self.cancelled = cancelled;
        Ok(ActionError {
            code: Cow::Owned(code),
            execution_id: Some(id.to_owned()),
        })
    }

    pub fn ai(&mut self) -> AiChat<'_, 'a> {
        AiChat::new(self)
    }
    pub fn setting(&self, key: &str) -> Option<&Value> {
        let definition = self
            .manifest
            .settings
            .iter()
            .find(|s| s.key == key && !s.schema.has_sensitive_fields())?;
        self.settings.get(key).or(definition.default.as_ref())
    }

    pub fn read_secret(&mut self, key: &str) -> Result<Option<Value>, ActionError> {
        if !self.wire.feature("settings.secret.read")
            || !self
                .manifest
                .requested_permissions
                .iter()
                .any(|p| p == "settings.secret.read")
            || !self
                .manifest
                .settings
                .iter()
                .any(|s| s.key == key && s.schema.has_sensitive_fields())
        {
            return Err(ActionError::new("SECRET_NOT_DECLARED"));
        }
        let request_id = self.wire.request_id();
        self.wire
            .send(Message::ReadSecret {
                request_id: request_id.clone(),
                key: key.to_owned(),
            })
            .map_err(|_| ActionError::new("SECRET_REQUEST_FAILED"))?;
        match self
            .wire
            .reply(|m| matches!(m, Message::SecretRead {request_id:id,..} if id == &request_id))
        {
            Ok(Message::SecretRead { value, .. }) => Ok(value),
            _ => Err(ActionError::new("SECRET_REQUEST_FAILED")),
        }
    }

    pub fn providers(
        &mut self,
        capability_id: &str,
    ) -> Result<Vec<(String, String, String)>, ActionError> {
        if !self.wire.feature("capability.query")
            || !self
                .manifest
                .requested_permissions
                .iter()
                .any(|p| p == "capability.query")
            || !self
                .manifest
                .dependencies
                .iter()
                .any(|d| d.kind == "capability" && d.target_id == capability_id)
        {
            return Err(ActionError::new("CAPABILITY_NOT_DECLARED"));
        }
        let request_id = self.wire.request_id();
        self.wire
            .send(Message::QueryCapability {
                request_id: request_id.clone(),
                capability_id: capability_id.to_owned(),
            })
            .map_err(|_| ActionError::new("CAPABILITY_QUERY_FAILED"))?;
        match self.wire.reply(
            |m| matches!(m, Message::CapabilityProviders {request_id:id,..} if id == &request_id),
        ) {
            Ok(Message::CapabilityProviders { providers, .. }) => Ok(providers),
            _ => Err(ActionError::new("CAPABILITY_QUERY_FAILED")),
        }
    }
}

pub fn serve(bytes: &[u8], mut plugin: impl Plugin) -> io::Result<()> {
    let manifest = Manifest::parse_embedded(bytes)?;
    let host = env_value("LESPORTAL_HOST_PID")?
        .parse()
        .map_err(|_| invalid("Host PID 无效"))?;
    let mut wire = Wire {
        pipe: connect_client(&env_value("LESPORTAL_PIPE_NAME")?, host)?,
        plugin: manifest.plugin_id.clone(),
        features: Vec::new(),
        queued: VecDeque::new(),
        sequence: 0,
        runtime: env_value("LESPORTAL_RUNTIME_ID")?,
        generation: env_value("LESPORTAL_GENERATION")?
            .parse()
            .map_err(|_| invalid("运行代无效"))?,
    };
    let Message::Hello { host_api, features } = wire.receive()? else {
        return Err(invalid("缺少 session.hello"));
    };
    if !manifest.accepts_host_api(&host_api)?
        || !manifest
            .required_features
            .iter()
            .all(|f| features.contains(f))
    {
        return Err(invalid("Host 版本或必需能力不兼容"));
    }
    wire.features = features
        .into_iter()
        .filter(|f| {
            manifest.required_features.contains(f) || manifest.optional_features.contains(f)
        })
        .collect();
    let control = wire.feature("runtime.control");
    let settings =
        lesportal_protocol::parse_json(env_value("LESPORTAL_PLUGIN_SETTINGS_JSON")?.as_bytes())?;
    if !settings.is_object() {
        return Err(invalid("普通设置必须是 JSON 对象"));
    }
    wire.send(Message::Register {
        version: manifest.version.clone(),
        actions: manifest.actions.clone(),
        features: wire.features.clone(),
    })?;
    let mut completed = VecDeque::<(Instant, String)>::new();
    let mut next_background: Option<Instant> = None;
    loop {
        if let Some(next) = next_background
            && wire.queued.is_empty()
            && !lesportal_protocol::pipe::client_has_data(&wire.pipe)?
        {
            let remaining = next.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                plugin.background_tick(&mut ActionContext {
                    wire: &mut wire,
                    manifest: &manifest,
                    settings: &settings,
                    execution: None,
                    cancelled: false,
                });
                next_background = background_deadline(&plugin);
            } else {
                std::thread::sleep(remaining.min(Duration::from_millis(25)));
            }
            continue;
        }
        let already_accepted = !wire.queued.is_empty();
        match wire.receive()? {
            Message::Stop => {
                plugin.set_background(false);
                return Ok(());
            }
            Message::Ping { sequence } if control => wire.send(Message::Pong { sequence })?,
            Message::SetBackground { enabled } if control => {
                plugin.set_background(enabled);
                wire.send(Message::BackgroundState { enabled })?;
                next_background = if enabled {
                    background_deadline(&plugin)
                } else {
                    None
                };
            }
            Message::Invoke {
                execution_id,
                action_id,
                parameters,
            } => {
                let action = manifest
                    .actions
                    .iter()
                    .find(|a| a.action_id == action_id)
                    .ok_or_else(|| invalid("未声明的动作"))?;
                if execution_id.is_empty() || execution_id.len() > 128 {
                    return Err(invalid("executionId 无效"));
                }
                while completed
                    .front()
                    .is_some_and(|(time, _)| time.elapsed() > Duration::from_secs(300))
                {
                    completed.pop_front();
                }
                if completed.iter().any(|(_, id)| id == &execution_id) {
                    wire.error(execution_id, "DUPLICATE_EXECUTION")?;
                    continue;
                }
                if completed.len() >= 1024 {
                    wire.error(execution_id, "BUSY")?;
                    continue;
                }
                action.input.validate(&parameters)?;
                if !already_accepted {
                    wire.send(Message::Accepted {
                        execution_id: execution_id.clone(),
                    })?;
                }
                completed.push_back((Instant::now(), execution_id.clone()));
                let mut cx = ActionContext {
                    wire: &mut wire,
                    manifest: &manifest,
                    settings: &settings,
                    execution: Some(&execution_id),
                    cancelled: false,
                };
                let outcome = plugin.invoke(&action_id, parameters, &mut cx);
                match outcome {
                    _ if cx.cancelled => wire.send(Message::Cancelled { execution_id })?,
                    Ok(output) if action.output.validate(&output).is_ok() => {
                        wire.send(Message::Result {
                            execution_id,
                            output,
                        })?
                    }
                    Ok(_) => wire.error(execution_id, "OUTPUT_INVALID")?,
                    Err(error) => wire.error(execution_id, error.code())?,
                }
            }
            Message::Cancel { execution_id }
                if completed.iter().any(|(_, id)| id == &execution_id) => {}
            _ => return Err(invalid("模板未声明该会话能力或当前时序不接受此消息")),
        }
    }
}

fn background_deadline(plugin: &impl Plugin) -> Option<Instant> {
    Instant::now().checked_add(plugin.background_interval()?.max(Duration::from_millis(50)))
}
