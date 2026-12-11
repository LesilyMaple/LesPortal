use std::collections::VecDeque;
use std::env;
use std::fs::File;
use std::io;
use std::sync::mpsc::{self, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use async_channel::Sender;
use lesportal_protocol::pipe::{client_has_data, connect_client};
use lesportal_protocol::{FEATURES, Frame, Manifest, Message, read_frame, write_frame};
use serde_json::{Value, json};

use crate::window::{self, OpenRequest, PendingWindow, PreparedWindow, WindowUpdate};
#[path = "runtime_loop.rs"]
mod runtime_loop;

const WINDOW_DEADLINE: Duration = Duration::from_secs(10);
const REPLAY_WINDOW: Duration = Duration::from_secs(5 * 60);
const REPLAY_LIMIT: usize = 1024;

#[derive(Clone, Copy, PartialEq)]
enum Fault {
    InvalidOutput,
    WindowOpenFailed,
    WindowCrash,
}

fn invalid(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

fn setting(name: &str) -> io::Result<String> {
    env::var(name).map_err(|_| invalid(&format!("缺少 IPC 启动参数 {name}")))
}

fn migrate_example(from: u32, to: u32) -> io::Result<()> {
    use std::io::Write;
    if from == to {
        return Ok(());
    }
    let directory =
        env::var_os("LESPORTAL_PLUGIN_DATA_DIR").ok_or_else(|| invalid("缺少候选数据目录"))?;
    let path = std::path::PathBuf::from(directory).join("example-schema-v1.json");
    // This marker belongs to the sample. Never overwrite a pre-existing user file.
    let mut file = File::create_new(path)?;
    file.write_all(br#"{"schemaVersion":1}"#)?;
    file.sync_all()?;
    if env::var("LESPORTAL_EXAMPLE_MIGRATION_FAIL").as_deref() == Ok("1") {
        return Err(invalid("示例在写入候选副本后按验收设置中止迁移"));
    }
    Ok(())
}

// 协议允许不透明 ID。日志只展示本 Host 实际分配的 UUID 格式，其他值不写入终端。
fn log_id(id: &str) -> &str {
    if id.len() == 36
        && id.bytes().enumerate().all(|(i, byte)| match i {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
    {
        id
    } else {
        "[opaque]"
    }
}

pub(crate) fn run(bytes: &[u8]) -> io::Result<()> {
    let manifest = Manifest::parse_embedded(bytes)?;
    if env::var("LESPORTAL_RUNTIME_SAMPLE_FAULT").ok().as_deref()
        == Some(&format!("delay-handshake:{}", manifest.plugin_id))
    {
        thread::sleep(Duration::from_secs(12));
    }
    let endpoint = setting("LESPORTAL_PIPE_NAME")?;
    let host_pid = setting("LESPORTAL_HOST_PID")?
        .parse()
        .map_err(|_| invalid("Host PID 无效"))?;
    let runtime = setting("LESPORTAL_RUNTIME_ID")?;
    let generation = setting("LESPORTAL_GENERATION")?
        .parse()
        .map_err(|_| invalid("运行代无效"))?;
    let pipe = connect_client(&endpoint, host_pid)?;
    let (windows, requests) = async_channel::bounded(1);
    let fault = match env::var("LESPORTAL_EXAMPLE_FAULT").as_deref() {
        Ok("invalid-output") => Some(Fault::InvalidOutput),
        Ok("window-crash-before-show") => Some(Fault::WindowCrash),
        Ok("window-open-failed") => Some(Fault::WindowOpenFailed),
        Ok(_) => return Err(invalid("未知的示例故障模式")),
        Err(_) => None,
    };
    let session = Session {
        manifest,
        runtime,
        generation,
        pipe,
        windows,
        fault,
    };
    let worker = thread::Builder::new()
        .name("example-ipc".into())
        .spawn(move || session.serve())?;
    window::serve(requests);
    worker
        .join()
        .map_err(|_| io::Error::other("IPC 线程异常退出"))?
}

struct Session {
    manifest: Manifest,
    runtime: String,
    generation: u64,
    pipe: File,
    windows: Sender<OpenRequest>,
    fault: Option<Fault>,
}

enum Pending {
    Result(Value),
    Echo {
        ready: Instant,
        text: String,
    },
    Window {
        deadline: Instant,
        receipt: mpsc::Receiver<Result<(), &'static str>>,
    },
}

impl Pending {
    fn finished(&self) -> Option<Result<Value, &'static str>> {
        match self {
            Self::Result(value) => Some(Ok(value.clone())),
            Self::Echo { ready, text } if Instant::now() >= *ready => {
                Some(Ok(json!({ "text": text })))
            }
            Self::Echo { .. } => None,
            Self::Window { deadline, receipt } => match receipt.try_recv() {
                Ok(Ok(())) => Some(Ok(json!({ "opened": true }))),
                Ok(Err(reason)) => Some(Err(reason)),
                Err(TryRecvError::Disconnected) => Some(Err("WINDOW_OPEN_FAILED")),
                Err(TryRecvError::Empty) if Instant::now() >= *deadline => {
                    Some(Err("WINDOW_OPEN_TIMEOUT"))
                }
                Err(TryRecvError::Empty) => None,
            },
        }
    }
}

impl Session {
    fn receive(&mut self) -> io::Result<Message> {
        let frame = read_frame(&mut self.pipe)?;
        frame.validate_session(&self.manifest.plugin_id, &self.runtime, self.generation)?;
        Ok(frame.message)
    }

    fn send(&mut self, message: Message) -> io::Result<()> {
        let frame = Frame::new(
            &self.manifest.plugin_id,
            &self.runtime,
            self.generation,
            message,
        );
        write_frame(&mut self.pipe, &frame)
    }

    fn reject(
        &mut self,
        execution_id: &str,
        action_id: &str,
        code: &'static str,
    ) -> io::Result<()> {
        let reason = match code {
            "EMPTY_TEXT" => lesportal_ui::zh!("error.emptyText"),
            "WINDOW_OPEN_FAILED" | "WINDOW_FOREGROUND_FAILED" => lesportal_ui::zh!("window.failed"),
            "WINDOW_OPEN_TIMEOUT" => lesportal_ui::zh!("window.timeout"),
            "FILE_UNAVAILABLE" => lesportal_ui::zh!("error.file"),
            "DUPLICATE_EXECUTION" => lesportal_ui::zh!("error.duplicate"),
            _ => lesportal_ui::zh!("error.invalid"),
        };
        self.send(Message::Error {
            execution_id: execution_id.to_owned(),
            namespace: format!("plugin:{}", self.manifest.plugin_id),
            code: code.into(),
            message: Some(reason.into()),
        })?;
        crate::log(format_args!(
            "action_terminal_sent execution_id={} action_id={action_id} code={code}",
            log_id(execution_id)
        ));
        Ok(())
    }

    fn serve(mut self) -> io::Result<()> {
        let Message::Hello { host_api, features } = self.receive()? else {
            return Err(invalid("首帧必须为 session.hello"));
        };
        if !self.manifest.accepts_host_api(&host_api)?
            || !self
                .manifest
                .required_features
                .iter()
                .all(|f| features.contains(f))
        {
            return Err(invalid("Host API 或功能不兼容"));
        }
        let diagnostics = features.iter().any(|f| f == "diagnostics.events")
            && self
                .manifest
                .optional_features
                .iter()
                .any(|f| f == "diagnostics.events");
        let foreground = features
            .iter()
            .any(|f| f == lesportal_protocol::FOREGROUND_HANDOFF)
            && self.manifest.foreground_window("open-window").is_some();
        self.send(Message::Register {
            version: self.manifest.version.clone(),
            actions: self.manifest.actions.clone(),
            features: features
                .into_iter()
                .filter(|f| {
                    FEATURES.contains(&f.as_str())
                        && (self.manifest.required_features.contains(f)
                            || self.manifest.optional_features.contains(f))
                })
                .collect(),
        })?;
        if env::var("LESPORTAL_START_MODE").as_deref() == Ok("upgrade-check") {
            if self
                .manifest
                .required_features
                .iter()
                .any(|f| f == "upgrade.prepare")
            {
                let Message::PrepareUpgrade {
                    from_schema,
                    to_schema,
                } = self.receive()?
                else {
                    return Err(invalid("候选会话缺少迁移请求"));
                };
                let result = if to_schema == self.manifest.data_schema_version()
                    && self.manifest.can_upgrade_data_from(from_schema)
                {
                    migrate_example(from_schema, to_schema)
                } else {
                    Err(invalid("示例不支持该数据迁移"))
                };
                if result.is_err() {
                    self.send(Message::UpgradeRejected {
                        code: "DATA_MIGRATION_FAILED".into(),
                    })?;
                    return result;
                }
                self.send(Message::UpgradePrepared {
                    data_schema_version: to_schema,
                })?;
            }
            return match self.receive()? {
                Message::Stop => Ok(()),
                _ => Err(invalid("候选健康检查不接受业务调用")),
            };
        }
        if env::var("LESPORTAL_START_MODE").as_deref() == Ok("upgrade-standby")
            && self
                .manifest
                .required_features
                .iter()
                .any(|f| f == "upgrade.prepare")
        {
            match self.receive()? {
                Message::ActivateUpgrade => {}
                Message::Stop => return Ok(()),
                _ => return Err(invalid("正式候选在提交前不能接受业务请求")),
            }
        }
        if self.manifest.runtime.is_some() {
            return self.runtime_loop(diagnostics);
        }
        let mut completed: VecDeque<(Instant, String)> = VecDeque::new();
        loop {
            let (execution_id, action_id, parameters, handoff) = match self.receive()? {
                Message::Stop => return Ok(()),
                Message::Invoke {
                    execution_id,
                    action_id,
                    parameters,
                } => (execution_id, action_id, parameters, false),
                Message::ForegroundInvoke {
                    execution_id,
                    action_id,
                    parameters,
                } if foreground && action_id == "open-window" => {
                    (execution_id, action_id, parameters, true)
                }
                Message::ForegroundProceed { execution_id, .. }
                | Message::ForegroundResult { execution_id, .. }
                    if completed.iter().any(|(_, id)| id == &execution_id) =>
                {
                    continue;
                }
                _ => return Err(invalid("空闲期间收到意外消息")),
            };
            let action = self
                .manifest
                .actions
                .iter()
                .find(|a| a.action_id == action_id)
                .ok_or_else(|| invalid("未知动作 ID"))?;
            action.input.validate(&parameters)?;
            if execution_id.is_empty() || execution_id.len() > 128 {
                return Err(invalid("executionId 无效"));
            }
            crate::log(format_args!(
                "action_invoke_received execution_id={} action_id={action_id}",
                log_id(&execution_id)
            ));
            while completed
                .front()
                .is_some_and(|(time, _)| time.elapsed() > REPLAY_WINDOW)
            {
                completed.pop_front();
            }
            if completed.iter().any(|(_, id)| id == &execution_id) {
                self.reject(&execution_id, &action_id, "DUPLICATE_EXECUTION")?;
                continue;
            }
            self.send(Message::Accepted {
                execution_id: execution_id.clone(),
            })?;
            if diagnostics && action_id == "open-window" {
                self.send(Message::Diagnostic {
                    level: "info".into(),
                    code: "WINDOW_INITIALIZING".into(),
                    execution_id: Some(execution_id.clone()),
                })?;
            }
            let (window, prepared) = if handoff {
                let (window, prepared) = PendingWindow::prepare();
                (Some(window), Some(prepared))
            } else {
                (None, None)
            };
            let pending = if handoff {
                self.start_window(&parameters, prepared)
            } else {
                self.start(&action_id, &parameters)
            };
            let mut permitted = false;
            let mut settled = false;
            let result = match pending {
                Ok(pending) => loop {
                    if let Some(outcome) = pending.finished() {
                        break outcome;
                    }
                    if let Some(window) = &window {
                        while let Ok(update) = window.updates.try_recv() {
                            let message = match update {
                                WindowUpdate::Ready(hwnd) => Message::ForegroundReady {
                                    execution_id: execution_id.clone(),
                                    window_id: "example".into(),
                                    hwnd,
                                },
                                WindowUpdate::Attempted(result) => Message::ForegroundAttempted {
                                    execution_id: execution_id.clone(),
                                    activated: result.is_ok(),
                                    system_code: result.err().flatten(),
                                },
                            };
                            self.send(message)?;
                        }
                    }
                    if client_has_data(&self.pipe)? {
                        match self.receive()? {
                            Message::Stop => return Ok(()),
                            Message::Invoke {
                                execution_id: repeated,
                                ..
                            }
                            | Message::ForegroundInvoke {
                                execution_id: repeated,
                                ..
                            } if repeated == execution_id => continue,
                            Message::ForegroundProceed {
                                execution_id: id,
                                expected_foreground,
                            } if id == execution_id && window.is_some() => {
                                if !permitted && !settled {
                                    permitted = true;
                                    if let Some(w) = &window {
                                        w.activate(expected_foreground);
                                    }
                                }
                            }
                            Message::ForegroundResult {
                                execution_id: id,
                                status,
                                system_code,
                            } if id == execution_id && window.is_some() => {
                                if settled {
                                    continue;
                                }
                                settled = true;
                                if status == "cancelled" {
                                    break Err("WINDOW_FOREGROUND_CANCELLED");
                                }
                                if status != "activated" || !permitted {
                                    crate::log(format_args!(
                                        "foreground_failed execution_id={} system_code={system_code:?}",
                                        log_id(&execution_id)
                                    ));
                                    break Err("WINDOW_FOREGROUND_FAILED");
                                }
                                if let Some(w) = &window {
                                    w.commit();
                                }
                            }
                            Message::Cancel { execution_id: id }
                                if id == execution_id && window.is_some() =>
                            {
                                break Err("WINDOW_FOREGROUND_CANCELLED");
                            }
                            _ => return Err(invalid("在途调用期间收到意外消息")),
                        }
                    }
                    thread::sleep(Duration::from_millis(if handoff { 8 } else { 40 }));
                },
                Err(code) => Err(code),
            };
            drop(window);
            let result = match result {
                // 验收夹具故意返回错误类型，交由 Host 独立执行输出契约校验。
                Ok(_) if action_id == "echo" && self.fault == Some(Fault::InvalidOutput) => {
                    Ok(json!({ "text": 123 }))
                }
                other => other,
            };
            if completed.len() == REPLAY_LIMIT {
                completed.pop_front();
            }
            completed.push_back((Instant::now(), execution_id.clone()));
            match result {
                Ok(output) => {
                    self.send(Message::Result {
                        execution_id: execution_id.clone(),
                        output,
                    })?;
                    crate::log(format_args!(
                        "action_terminal_sent execution_id={} action_id={action_id} code=RESULT",
                        log_id(&execution_id)
                    ));
                }
                Err("WINDOW_FOREGROUND_CANCELLED") => {
                    self.send(Message::Cancelled { execution_id })?
                }
                Err(code) => self.reject(&execution_id, &action_id, code)?,
            }
        }
    }

    fn start(&self, action_id: &str, parameters: &Value) -> Result<Pending, &'static str> {
        match action_id {
            "echo" => {
                let text = parameters["text"].as_str().ok_or("TEXT_REQUIRED")?;
                if text.trim().is_empty() {
                    return Err("EMPTY_TEXT");
                }
                let delay = Duration::from_millis(parameters["delayMs"].as_u64().unwrap_or(0));
                Ok(Pending::Echo {
                    ready: Instant::now() + delay,
                    text: text.into(),
                })
            }
            "print-selection" => Ok(Pending::Result(json!({
                "text": parameters["selectedText"],
                "sourceApp": parameters["sourceApp"].as_str().unwrap_or_default(),
            }))),
            "example-file" => {
                use std::io::Write;
                let directory =
                    env::var_os("LESPORTAL_PLUGIN_CACHE_DIR").ok_or("FILE_UNAVAILABLE")?;
                let path = std::path::PathBuf::from(directory).join("lesportal-sample.txt");
                match File::create_new(&path) {
                    Ok(mut file) => file
                        .write_all("LesPortal 示例文件\r\n".as_bytes())
                        .map_err(|_| "FILE_UNAVAILABLE")?,
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists && path.is_file() => {}
                    Err(_) => return Err("FILE_UNAVAILABLE"),
                }
                Ok(Pending::Result(json!({"file": path})))
            }
            "open-window" => self.start_window(parameters, None),
            _ => Err("UNKNOWN_ACTION"),
        }
    }

    fn start_window(
        &self,
        parameters: &Value,
        foreground: Option<PreparedWindow>,
    ) -> Result<Pending, &'static str> {
        let mode = parameters["mode"].as_str();
        if self.fault == Some(Fault::WindowCrash) || mode == Some("crash-before-show") {
            crate::log("window_fixture_exit_before_first_frame");
            std::process::exit(86);
        }
        if self.fault == Some(Fault::WindowOpenFailed) || mode == Some("init-failure") {
            return Err("WINDOW_OPEN_FAILED");
        }
        let (reply, receipt) = mpsc::channel();
        let deadline = Instant::now() + WINDOW_DEADLINE;
        self.windows
            .try_send(OpenRequest {
                deadline,
                reply,
                foreground,
            })
            .map_err(|_| "WINDOW_OPEN_FAILED")?;
        Ok(Pending::Window { deadline, receipt })
    }
}
