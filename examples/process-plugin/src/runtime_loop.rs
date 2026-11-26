use super::*;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;

enum Work {
    WindowTimeout(Instant),
    Basic(Pending),
    Checkpoint {
        due: Instant,
        write: bool,
        ignore_cancel: bool,
    },
    Child,
}

impl Session {
    pub(super) fn runtime_loop(&mut self, diagnostics: bool) -> io::Result<()> {
        let data = PathBuf::from(
            env::var_os("LESPORTAL_PLUGIN_DATA_DIR").ok_or_else(|| invalid("缺少标准数据目录"))?,
        );
        let fault = env::var("LESPORTAL_RUNTIME_SAMPLE_FAULT").unwrap_or_default();
        if fault == format!("crash:{}", self.manifest.plugin_id) {
            std::process::exit(72);
        }
        let mut jobs: BTreeMap<String, (String, Work)> = BTreeMap::new();
        let mut seen: VecDeque<(Instant, String)> = VecDeque::new();
        let mut background = false;
        let mut next_tick = Instant::now();
        let interval = Duration::from_secs(
            self.manifest
                .runtime
                .as_ref()
                .and_then(|r| r.interval_seconds)
                .unwrap_or(1),
        );
        let mut ticks = 0u64;
        loop {
            while seen
                .front()
                .is_some_and(|(t, _)| t.elapsed() > REPLAY_WINDOW)
            {
                seen.pop_front();
            }
            if background && Instant::now() >= next_tick {
                ticks = ticks.saturating_add(1);
                next_tick = Instant::now() + interval;
                crate::log(format_args!("background_tick count={ticks}"));
            }
            let mut outcomes = Vec::new();
            for (id, (_, job)) in &jobs {
                let outcome = match job {
                    Work::WindowTimeout(deadline) if Instant::now() >= *deadline => {
                        Some(Err("WINDOW_OPEN_TIMEOUT"))
                    }
                    Work::Basic(task) => task.finished(),
                    Work::Checkpoint { due, write, .. } if Instant::now() >= *due => {
                        let result = if *write {
                            File::options()
                                .create(true)
                                .append(true)
                                .open(data.join("runtime-checkpoints.txt"))
                                .and_then(|mut f| writeln!(f, "checkpoint {}", log_id(id)))
                                .map_err(|_| "CHECKPOINT_WRITE_FAILED")
                        } else {
                            Ok(())
                        };
                        Some(result.map(|_| json!({"text":"checkpoint complete"})))
                    }
                    _ => None,
                };
                if let Some(outcome) = outcome {
                    outcomes.push((id.clone(), outcome));
                }
            }
            for (id, outcome) in outcomes {
                let (action, _) = jobs.remove(&id).unwrap();
                match outcome {
                    Ok(output) => {
                        self.send(Message::Result {
                            execution_id: id.clone(),
                            output: output.clone(),
                        })?;
                        if fault == "duplicate-late" {
                            self.send(Message::Accepted {
                                execution_id: id.clone(),
                            })?;
                            self.send(Message::Result {
                                execution_id: id.clone(),
                                output,
                            })?;
                        }
                    }
                    Err(code) => self.reject(&id, &action, code)?,
                }
            }
            if !client_has_data(&self.pipe)? {
                thread::sleep(Duration::from_millis(25));
                continue;
            }
            match self.receive()? {
                Message::Stop => return Ok(()),
                Message::Ping { sequence } => {
                    if fault != "ignore-heartbeat" {
                        self.send(Message::Pong { sequence })?;
                    }
                }
                Message::SetBackground { enabled } => {
                    background = enabled;
                    next_tick = Instant::now();
                    self.send(Message::BackgroundState { enabled })?;
                }
                Message::Cancel { execution_id } => {
                    if let Some((action, job)) = jobs.get(&execution_id)
                        && self
                            .manifest
                            .actions
                            .iter()
                            .any(|a| &a.action_id == action && a.cancellation == "cooperative")
                        && !matches!(
                            job,
                            Work::Checkpoint {
                                ignore_cancel: true,
                                ..
                            }
                        )
                    {
                        jobs.remove(&execution_id);
                        self.send(Message::Cancelled { execution_id })?;
                    }
                }
                Message::PublicResult {
                    parent,
                    output,
                    error,
                    ..
                } => {
                    if let Some((action, Work::Child)) = jobs.remove(&parent) {
                        if let Some(output) = output {
                            self.send(Message::Result {
                                execution_id: parent,
                                output,
                            })?;
                        } else {
                            crate::log(format_args!(
                                "child_failed parent={} reported={}",
                                log_id(&parent),
                                error.is_some()
                            ));
                            self.reject(&parent, &action, "CHILD_FAILED")?;
                        }
                    }
                }
                Message::Invoke {
                    execution_id,
                    action_id,
                    parameters,
                } => {
                    if seen.iter().any(|(_, id)| id == &execution_id)
                        || jobs.contains_key(&execution_id)
                    {
                        continue;
                    }
                    let def = self
                        .manifest
                        .actions
                        .iter()
                        .find(|a| a.action_id == action_id)
                        .ok_or_else(|| invalid("未知动作"))?;
                    def.input.validate(&parameters)?;
                    if seen.len() >= REPLAY_LIMIT {
                        seen.pop_front();
                    }
                    seen.push_back((Instant::now(), execution_id.clone()));
                    self.send(Message::Accepted {
                        execution_id: execution_id.clone(),
                    })?;
                    if diagnostics && matches!(action_id.as_str(), "checkpoint" | "relay") {
                        let leaf_error = action_id == "relay"
                            && self.manifest.plugin_id.ends_with("-c")
                            && parameters["fail"] == true;
                        self.send(Message::Diagnostic {
                            level: if leaf_error { "error" } else { "info" }.into(),
                            code: if leaf_error {
                                "LEAF_FAILED"
                            } else if action_id == "relay" {
                                "CHILD_REQUEST"
                            } else {
                                "CHECKPOINT_STARTED"
                            }
                            .into(),
                            execution_id: Some(execution_id.clone()),
                        })?;
                    }
                    let work = match action_id.as_str() {
                        "open-window" if fault == "window-timeout" => {
                            Work::WindowTimeout(Instant::now() + WINDOW_DEADLINE)
                        }
                        "echo" | "open-window" => match self.start(&action_id, &parameters) {
                            Ok(p) => Work::Basic(p),
                            Err(code) => {
                                self.reject(&execution_id, &action_id, code)?;
                                continue;
                            }
                        },
                        "checkpoint" | "stall" | "write-sample" => Work::Checkpoint {
                            due: Instant::now()
                                + Duration::from_millis(
                                    parameters["delayMs"].as_u64().unwrap_or(15000),
                                ),
                            write: action_id == "write-sample",
                            ignore_cancel: action_id == "stall",
                        },
                        "crash" => std::process::exit(72),
                        "background-status" => {
                            self.send(Message::Result{execution_id,output:json!({"text":format!("background={background}, ticks={ticks}")})})?;
                            continue;
                        }
                        "relay" if self.manifest.plugin_id.ends_with("-c") => {
                            if parameters["fail"] == true {
                                self.reject(&execution_id, &action_id, "LEAF_FAILED")?;
                            } else {
                                self.send(Message::Result {
                                    execution_id,
                                    output: json!({"text":"chain complete"}),
                                })?;
                            }
                            continue;
                        }
                        "relay" => {
                            let plugin = if self.manifest.plugin_id.ends_with("-a") {
                                "org.lesportal.runtime-b"
                            } else {
                                "org.lesportal.runtime-c"
                            };
                            self.send(Message::PublicInvoke{request_id:format!("{execution_id}-relay"),parent:execution_id.clone(),plugin:plugin.into(),action:"relay".into(),
                                input:json!({"fail":parameters["fail"].as_bool().unwrap_or(false)})})?;
                            Work::Child
                        }
                        _ => {
                            self.reject(&execution_id, &action_id, "UNKNOWN_ACTION")?;
                            continue;
                        }
                    };
                    jobs.insert(execution_id, (action_id, work));
                }
                _ => return Err(invalid("不支持的服务消息")),
            }
        }
    }
}
