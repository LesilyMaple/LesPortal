#![windows_subsystem = "windows"]

mod response;
mod upstream;

use std::{
    collections::{HashMap, VecDeque},
    env,
    fs::File,
    io::{self, Error},
    thread,
    time::{Duration, Instant},
};

use lesportal_protocol::{
    AI_PROVIDER, Frame, Manifest, Message,
    pipe::{client_has_data, connect_client},
    read_frame, write_frame,
};
use serde_json::Value;
use tokio::{runtime::Runtime, sync::mpsc, task::AbortHandle};
use upstream::{Config, Failure, Operation};

enum Event {
    Delta(String, String),
    End(String, Result<Value, Failure>),
}

enum Task {
    Waiting(Operation, Instant),
    Running {
        handle: AbortHandle,
        cancelled: bool,
    },
}

struct Session {
    pipe: File,
    runtime_id: String,
    generation: u64,
    live: HashMap<String, Task>,
    finished: VecDeque<String>,
    events: mpsc::Sender<Event>,
    runtime: Runtime,
}

impl Session {
    fn receive(&mut self) -> io::Result<Message> {
        let frame = read_frame(&mut self.pipe)?;
        frame.validate_session(AI_PROVIDER, &self.runtime_id, self.generation)?;
        Ok(frame.message)
    }

    fn send(&mut self, msg: Message) -> io::Result<()> {
        write_frame(
            &mut self.pipe,
            &Frame::new(AI_PROVIDER, &self.runtime_id, self.generation, msg),
        )
    }

    fn terminal(&mut self, id: String, message: Message) -> io::Result<()> {
        self.live.remove(&id);
        if self.finished.len() >= 256 {
            self.finished.pop_front();
        }
        self.finished.push_back(id);
        self.send(message)
    }

    fn fail(&mut self, id: String, failure: Failure) -> io::Result<()> {
        for code in std::iter::once(failure.step).chain(failure.cause.as_deref()) {
            self.send(Message::Diagnostic {
                level: "error".into(),
                code: code.into(),
                execution_id: Some(id.clone()),
            })?;
        }
        self.terminal(
            id.clone(),
            Message::Error {
                execution_id: id,
                namespace: format!("plugin:{AI_PROVIDER}"),
                code: failure.code.into(),
                message: failure.cause,
            },
        )
    }

    fn start(&mut self, id: String, action: String, parameters: Value) -> io::Result<()> {
        if self.live.contains_key(&id) || self.finished.contains(&id) {
            return Ok(());
        }
        if id.is_empty() || id.len() > 128 {
            return Err(Error::other("executionId 无效"));
        }
        self.send(Message::Accepted {
            execution_id: id.clone(),
        })?;
        if self.live.len() >= 16 {
            return self.fail(id, Failure::at("AI_BUSY", "AI_SCHEDULE"));
        }
        let operation = match Operation::from_parameters(&action, parameters) {
            Ok(operation) => operation,
            Err(failure) => return self.fail(id, failure),
        };
        self.live.insert(
            id.clone(),
            Task::Waiting(operation, Instant::now() + Duration::from_secs(10)),
        );
        self.send(Message::AiProviderOpen { execution_id: id })
    }

    fn configured(
        &mut self,
        id: String,
        base_url: Option<String>,
        key: Option<String>,
        model: Option<String>,
        error: Option<String>,
    ) -> io::Result<()> {
        if !matches!(self.live.get(&id), Some(Task::Waiting(..))) {
            return Ok(());
        }
        let Some(Task::Waiting(operation, _)) = self.live.remove(&id) else {
            unreachable!()
        };
        if let Some(reason) = error {
            let code = match reason.as_str() {
                "AI_KEY_UNAVAILABLE" => "AI_KEY_UNAVAILABLE",
                "AI_PERMISSION_DENIED" => "AI_PERMISSION_DENIED",
                _ => "AI_CONFIG_UNAVAILABLE",
            };
            return self.fail(id, Failure::at(code, "AI_OPEN_CONFIG"));
        }
        let (Some(base_url), Some(key)) = (base_url, key.filter(|k| !k.trim().is_empty())) else {
            return self.fail(id, Failure::at("AI_CONFIG_UNAVAILABLE", "AI_OPEN_CONFIG"));
        };
        let job = self.runtime.spawn(upstream::run(
            operation,
            Config {
                base_url,
                key,
                model,
            },
            id.clone(),
            self.events.clone(),
        ));
        self.live.insert(
            id.clone(),
            Task::Running {
                handle: job.abort_handle(),
                cancelled: false,
            },
        );
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let result = job
                .await
                .unwrap_or_else(|_| Err(Failure::at("AI_WORKER_STOPPED", "AI_FINISH_REQUEST")));
            let _ = events.send(Event::End(id, result)).await;
        });
        Ok(())
    }

    fn cancel(&mut self, id: String) -> io::Result<()> {
        match self.live.get_mut(&id) {
            Some(Task::Running { handle, cancelled }) => {
                *cancelled = true;
                handle.abort();
                Ok(())
            }
            Some(Task::Waiting(..)) => {
                self.terminal(id.clone(), Message::Cancelled { execution_id: id })
            }
            None => Ok(()),
        }
    }

    fn update(&mut self, event: Event) -> io::Result<()> {
        match event {
            Event::Delta(id, text)
                if matches!(
                    self.live.get(&id),
                    Some(Task::Running {
                        cancelled: false,
                        ..
                    })
                ) =>
            {
                self.send(Message::AiProviderDelta {
                    execution_id: id,
                    text,
                })
            }
            Event::End(id, result) => match self.live.get(&id) {
                Some(Task::Running {
                    cancelled: true, ..
                }) => self.terminal(id.clone(), Message::Cancelled { execution_id: id }),
                Some(Task::Running { .. }) => match result {
                    Ok(output) => self.terminal(
                        id.clone(),
                        Message::Result {
                            execution_id: id,
                            output,
                        },
                    ),
                    Err(err) => self.fail(id, err),
                },
                _ => Ok(()),
            },
            _ => Ok(()),
        }
    }

    fn run(&mut self, mut updates: mpsc::Receiver<Event>, manifest: Manifest) -> io::Result<()> {
        let Message::Hello { host_api, features } = self.receive()? else {
            return Err(Error::other("缺少 session.hello"));
        };
        if !manifest.accepts_host_api(&host_api)?
            || manifest
                .required_features
                .iter()
                .any(|f| !features.contains(f))
        {
            return Err(Error::other("Host 未提供 AI 协议"));
        }
        self.send(Message::Register {
            version: manifest.version,
            actions: manifest.actions,
            features: manifest.required_features,
        })?;
        loop {
            let mut progress = false;
            if client_has_data(&self.pipe)? {
                progress = true;
                match self.receive()? {
                    Message::Invoke {
                        execution_id,
                        action_id,
                        parameters,
                    } => self.start(execution_id, action_id, parameters)?,
                    Message::AiProviderConfig {
                        execution_id,
                        base_url,
                        api_key,
                        model,
                        error,
                    } => self.configured(execution_id, base_url, api_key, model, error)?,
                    Message::Ping { sequence } => self.send(Message::Pong { sequence })?,
                    Message::Cancel { execution_id } => self.cancel(execution_id)?,
                    Message::Stop => return Ok(()),
                    _ => return Err(Error::other("Host 消息与当前协商不符")),
                }
            }
            for _ in 0..16 {
                let Ok(event) = updates.try_recv() else {
                    break;
                };
                progress = true;
                self.update(event)?;
            }
            let now = Instant::now();
            let expired: Vec<_> = self
                .live
                .iter()
                .filter(|(_, task)| matches!(task, Task::Waiting(_,deadline) if *deadline <= now))
                .map(|(id, _)| id.clone())
                .collect();
            for id in expired {
                self.fail(id, Failure::at("AI_TIMEOUT", "AI_OPEN_CONFIG"))?;
            }
            if !progress {
                thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

fn main() -> io::Result<()> {
    let manifest = Manifest::parse_embedded(include_bytes!("../package/manifest.json"))?;
    let var = |name| env::var(name).map_err(Error::other);
    let pipe = connect_client(
        &var("LESPORTAL_PIPE_NAME")?,
        var("LESPORTAL_HOST_PID")?.parse().map_err(Error::other)?,
    )?;
    let (events, updates) = mpsc::channel(128);
    let mut session = Session {
        pipe,
        runtime_id: var("LESPORTAL_RUNTIME_ID")?,
        generation: var("LESPORTAL_GENERATION")?.parse().map_err(Error::other)?,
        live: HashMap::new(),
        finished: VecDeque::new(),
        events,
        runtime: tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?,
    };
    session.run(updates, manifest)
}
