use super::*;
use crate::catalog::ai::AiConnection;
use lesportal_protocol::AI_CAPABILITY;
use transport::{Failure, Operation};

mod transport;

impl Operation {
    fn action(&self) -> &'static str {
        match self {
            Self::Chat { .. } => AI_CAPABILITY,
            Self::Models => "ai.models",
            Self::Verify => "ai.verify",
        }
    }
}

#[derive(Default)]
pub(super) struct Routes {
    prompt: Option<(String, Submission)>,
    running: BTreeMap<String, Active>,
    worker: transport::Worker,
    // A user's approval of a foreground action may cover its first, explicitly disclosed AI call.
    consent: BTreeMap<String, (String, i64)>,
}

#[derive(Clone)]
enum Destination {
    Plugin {
        plugin: String,
        runtime: String,
        request: String,
        parent: Option<String>,
    },
    Settings {
        profile: String,
    },
}

struct Submission {
    destination: Destination,
    profile: AiConnection,
    operation: Operation,
}

struct Active {
    destination: Destination,
    task: transport::Task,
    action: &'static str,
    confirmed: bool,
    delivery_error: Option<&'static str>,
    started: Instant,
}

fn finish_task(catalog: &Catalog, id: &str, failure: Option<&Failure>) {
    let mut diagnostics = Vec::new();
    if let Some(err) = failure.filter(|e| e.code != "AI_CANCELLED") {
        host_log(format_args!(
            "event=ai_request_failed execution_id={id} step={} code={} cause={:?}",
            err.step, err.code, err.cause
        ));
        diagnostics.extend([err.step, err.code]);
        if let Some(cause) = &err.cause {
            diagnostics.push(cause.as_str());
        }
    }
    if catalog
        .finish_ai_task(id, failure.map(|e| e.code), &diagnostics)
        .is_err()
    {
        crate::platform_log::record("ai_task_history", Some(id), None);
    }
}

fn safe_code(reason: &str) -> &str {
    reason
        .split_whitespace()
        .next()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 64
                && s.bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        })
        .unwrap_or("AI_ACTION_UNAVAILABLE")
}

impl Destination {
    fn client<'a>(&self, library: &'a Library) -> Option<&'a Session> {
        let Self::Plugin {
            plugin, runtime, ..
        } = self
        else {
            return None;
        };
        library
            .live
            .get(plugin)
            .filter(|s| s.inspect(|state| state.runtime_id == *runtime))
    }

    fn matches(&self, caller: &str, generation: &str, id: &str) -> bool {
        matches!(self, Self::Plugin {plugin,runtime,request,..}
            if plugin == caller && runtime == generation && request == id)
    }
}

impl LibraryState {
    pub(super) fn ai_background_granted(&self, caller: &InstalledPackage, active: bool) -> bool {
        active && self.ai.background_allowed(caller) && self.runtime.background_enabled(caller)
    }
}

impl Library {
    pub(in crate::library) fn remember_ai_consent(&mut self, root: String, profile: (String, i64)) {
        self.runtime.ai.consent.insert(root, profile);
    }
    pub(in crate::library) fn start_ai_probe(
        &mut self,
        catalog: &Catalog,
        connection: &AiConnection,
        list_models: bool,
    ) -> Result<String, String> {
        let request = Submission {
            destination: Destination::Settings {
                profile: connection.id.clone(),
            },
            profile: connection.clone(),
            operation: if list_models {
                Operation::Models
            } else {
                Operation::Verify
            },
        };
        self.admit_ai(catalog, request)
    }

    fn ai_policy(&self, destination: &Destination) -> Result<bool, String> {
        if !self.state.ai.enabled {
            return Err("AI_DISABLED".into());
        }
        let Destination::Plugin {
            plugin,
            runtime,
            parent,
            ..
        } = destination
        else {
            return Ok(false);
        };
        let session = self.live.get(plugin).ok_or("AI_CALLER_UNAVAILABLE")?;
        let (background, running_action) = session.inspect(|s| {
            if !s.ready_for_runtime(runtime) {
                return Err("AI_CALLER_UNAVAILABLE");
            }
            let action = parent.as_deref().and_then(|id| s.running_action(id));
            Ok((s.background, action.map(str::to_owned)))
        })?;
        let caller = self
            .state
            .packages
            .iter()
            .find(|p| p.enabled && p.manifest.plugin_id == *plugin)
            .ok_or("AI_CALLER_UNAVAILABLE")?;
        if !self.state.runtime_registered(caller) {
            return Err("AI_CALLER_UNAVAILABLE".into());
        }
        let policy = self
            .state
            .activity
            .prefs
            .get(plugin)
            .map(|p| p.risk.as_str())
            .unwrap_or("allow");
        if policy == "deny"
            || !caller
                .manifest
                .requested_permissions
                .iter()
                .any(|p| p == AI_CAPABILITY)
        {
            return Err("AI_PERMISSION_DENIED".into());
        }
        let parent_action = if parent.is_some() {
            Some(running_action.as_deref().ok_or("AI_PARENT_UNAVAILABLE")?)
        } else {
            if !self.state.ai_background_granted(caller, background) {
                return Err("AI_BACKGROUND_DENIED".into());
            }
            if policy == "confirm" || self.state.ai.confirm {
                return Err("AI_CONFIRMATION_REQUIRED".into());
            }
            None
        };
        let authorized = caller.manifest.dependencies.iter().any(|d| {
            super::super::governance::accepts_ai(d)
                && parent_action.is_none_or(|action| {
                    d.affected_action_ids.is_empty()
                        || d.affected_action_ids.iter().any(|id| id == action)
                })
        });
        if !authorized {
            return Err("AI_DEPENDENCY_UNAVAILABLE".into());
        }
        Ok(policy == "confirm" || self.state.ai.confirm)
    }

    fn admit_ai(&mut self, catalog: &Catalog, request: Submission) -> Result<String, String> {
        if self.state.activity.closing {
            return Err("AI_ACTION_UNAVAILABLE".into());
        }
        let confirm = self.ai_policy(&request.destination)?;
        if !request.profile.key_ready {
            return Err("AI_KEY_REQUIRED".into());
        }
        if !matches!(request.operation, Operation::Models) && request.profile.model.is_empty() {
            return Err("AI_MODEL_REQUIRED".into());
        }
        if let Destination::Plugin {
            parent: Some(parent),
            ..
        } = &request.destination
            && let Some((root, _, _)) = self.runtime.ancestry.get(parent)
            && self.runtime.ai.consent.get(root).is_some_and(|(id, rev)| {
                id == &request.profile.id && *rev == request.profile.revision
            })
        {
            self.runtime.ai.consent.remove(root);
            return self.dispatch_ai(catalog, request, true);
        }
        if confirm {
            if self.state.activity.prompt.is_some() || self.runtime.ai.prompt.is_some() {
                return Err("AI_CONFIRMATION_BUSY".into());
            }
            let token = Uuid::new_v4().to_string();
            let Destination::Plugin { plugin: caller, .. } = &request.destination else {
                return Err("AI_PERMISSION_DENIED".into());
            };
            let description = format!(
                "发送 AI 请求 · {} · {}",
                request.profile.name, request.profile.model
            );
            self.state.activity.prompt = Some(super::super::activity::RiskPrompt::ai(
                token.clone(),
                caller.into(),
                description,
                request.profile.endpoint.clone(),
            ));
            self.runtime.ai.prompt = Some((token.clone(), request));
            return Ok(token);
        }
        self.dispatch_ai(catalog, request, false)
    }

    pub(in crate::library) fn confirm_ai(
        &mut self,
        catalog: &Catalog,
        token: &str,
    ) -> Option<Result<String, String>> {
        if !self
            .runtime
            .ai
            .prompt
            .as_ref()
            .is_some_and(|(t, _)| t == token)
        {
            return None;
        }
        let (_, request) = self.runtime.ai.prompt.take()?;
        let destination = request.destination.clone();
        let result = self.dispatch_ai(catalog, request, true);
        if let Err(error) = &result {
            self.ai_failure(&destination, Some(token), error);
        }
        Some(result)
    }

    fn dispatch_ai(
        &mut self,
        catalog: &Catalog,
        request: Submission,
        confirmed: bool,
    ) -> Result<String, String> {
        if self.state.activity.closing {
            return Err("AI_ACTION_UNAVAILABLE".into());
        }
        if self.ai_policy(&request.destination)? && !confirmed {
            return Err("AI_CONFIRMATION_REQUIRED".into());
        }
        let action = request.operation.action();
        let limit = if action == AI_CAPABILITY { 8 } else { 1 };
        if self
            .runtime
            .ai
            .running
            .values()
            .filter(|a| a.action == action)
            .count()
            >= limit
        {
            return Err("QUEUE_FULL".into());
        }
        let profile = &request.profile;
        let sealed = catalog
            .ai_sealed_key(&profile.id, profile.revision, &profile.endpoint)
            .map_err(|_| "AI_KEY_UNAVAILABLE")?;
        let parent = match &request.destination {
            Destination::Plugin {
                parent: Some(id), ..
            } => Some((
                id.clone(),
                self.runtime
                    .ancestry
                    .get(id)
                    .ok_or("AI_PARENT_UNAVAILABLE")?
                    .0
                    .clone(),
            )),
            _ => None,
        };
        let child = Uuid::new_v4().to_string();
        let (parent, root) = parent
            .as_ref()
            .map_or((None, child.as_str()), |(parent, root)| {
                (Some(parent.as_str()), root.as_str())
            });
        catalog
            .record_ai_task(&child, action, root, parent)
            .map_err(|_| "STORAGE_BUSY")?;
        let task = (|| {
            let key = crate::private_data::open(&sealed)
                .map_err(|err| Failure::transport("AI_KEY_UNAVAILABLE", "AI_DECRYPT", &err))?;
            let key = String::from_utf8(key)
                .map_err(|_| Failure::at("AI_KEY_UNAVAILABLE", "AI_DECRYPT"))?;
            self.runtime.ai.worker.start(
                request.operation,
                transport::Config {
                    base_url: profile.endpoint.clone(),
                    key,
                    model: Some(profile.model.clone()),
                },
            )
        })();
        let task = match task {
            Ok(task) => task,
            Err(failure) => {
                finish_task(catalog, &child, Some(&failure));
                return Err(failure.code.into());
            }
        };
        let caller = match &request.destination {
            Destination::Plugin { plugin, .. } => plugin.as_str(),
            Destination::Settings { .. } => "host.settings",
        };
        // Model is the configured identifier, never a hostname, credential, chat message or upstream error body.
        let model = request.profile.model.as_str();
        let model_label = if model.len() <= 128
            && !model.starts_with("sk-")
            && model
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._:/-".contains(&b))
        {
            model
        } else {
            "[redacted]"
        };
        host_log(format_args!(
            "event=ai_request_started execution_id={child} caller={caller} service=host.ai connection_id={} model={model_label:?} action={}",
            request.profile.id, action
        ));
        self.runtime.ai.running.insert(
            child.clone(),
            Active {
                destination: request.destination,
                task,
                action,
                confirmed,
                delivery_error: None,
                started: Instant::now(),
            },
        );
        Ok(child)
    }

    fn ai_failure(&mut self, destination: &Destination, ticket: Option<&str>, reason: &str) {
        let code = safe_code(reason);
        match destination {
            Destination::Plugin {
                plugin,
                request,
                parent,
                ..
            } => {
                let trace = parent
                    .as_deref()
                    .or(ticket)
                    .map(str::to_owned)
                    .unwrap_or_else(|| Uuid::new_v4().to_string());
                if let Some(peer) = destination.client(self) {
                    peer.reply_public(Message::AiChatResult {
                        request_id: request.clone(),
                        child: Some(trace.clone()),
                        output: None,
                        error: Some(code.into()),
                    });
                }
                self.diagnostics.host(plugin, "AI_ADMISSION_FAILED");
                host_log(format_args!(
                    "event=ai_request_failed plugin_id={plugin} execution_id={trace} step=admission code={code}"
                ));
            }
            Destination::Settings { profile } => {
                if let Some((id, _, outcome)) = self.state.ai_probe.get_mut(profile)
                    && Some(id.as_str()) == ticket
                {
                    *outcome = Some(Err(code.into()));
                }
            }
        }
    }

    fn cancel_ai(&mut self, plugin: &str, runtime: &str, request_id: &str) {
        if self
            .runtime
            .ai
            .prompt
            .as_ref()
            .is_some_and(|(_, r)| r.destination.matches(plugin, runtime, request_id))
        {
            let (token, request) = self.runtime.ai.prompt.take().unwrap();
            if self
                .state
                .activity
                .prompt
                .as_ref()
                .is_some_and(|p| p.token == token)
            {
                self.state.activity.prompt = None;
            }
            self.ai_failure(&request.destination, Some(&token), "AI_CANCELLED");
        }
        for active in self.runtime.ai.running.values_mut() {
            if active.destination.matches(plugin, runtime, request_id) {
                active.task.cancel();
            }
        }
    }

    pub(in crate::library) fn cancel_all_ai(&mut self) {
        for active in self.runtime.ai.running.values_mut() {
            active.task.cancel();
        }
    }

    pub(super) fn cancel_ai_task(&mut self, id: &str) -> Result<String, String> {
        let active = self
            .runtime
            .ai
            .running
            .get_mut(id)
            .ok_or("该请求已经结束，请查看最终结果。")?;
        active.task.cancel();
        Ok(String::new())
    }

    pub(super) fn advance_ai(&mut self, catalog: &Catalog) -> bool {
        self.runtime
            .ai
            .consent
            .retain(|root, _| self.runtime.ancestry.contains_key(root));
        let events: Vec<_> = self
            .live
            .iter()
            .flat_map(|(plugin, s)| {
                let queued = s.take_ai_requests();
                let runtime = (!queued.is_empty()).then(|| s.runtime_id());
                queued
                    .into_iter()
                    .map(move |m| (plugin.clone(), runtime.as_ref().unwrap().clone(), m))
            })
            .collect();
        let mut changed = !events.is_empty();
        for (plugin, runtime, message) in events {
            match message {
                Message::AiChatStart {
                    request_id,
                    parent,
                    messages,
                    stream,
                } => {
                    let destination = Destination::Plugin {
                        plugin,
                        runtime,
                        request: request_id,
                        parent,
                    };
                    let result = (|| {
                        if !lesportal_protocol::valid_ai_messages(&messages) {
                            return Err("AI_REQUEST_INVALID".into());
                        }
                        if !self.state.ai.enabled {
                            return Err("AI_DISABLED".into());
                        }
                        let profile = self
                            .state
                            .ai
                            .default_connection()
                            .ok_or("AI_CONNECTION_REQUIRED")?
                            .clone();
                        self.admit_ai(
                            catalog,
                            Submission {
                                destination: destination.clone(),
                                profile,
                                operation: Operation::Chat { messages, stream },
                            },
                        )
                    })();
                    if let Err(reason) = result {
                        self.ai_failure(&destination, None, &reason);
                    }
                }
                Message::AiChatCancel { request_id } => {
                    self.cancel_ai(&plugin, &runtime, &request_id)
                }
                _ => {}
            }
        }
        if self.runtime.ai.prompt.as_ref().is_some_and(|(token, r)| {
            !self
                .state
                .activity
                .prompt
                .as_ref()
                .is_some_and(|p| &p.token == token)
                || self.ai_policy(&r.destination).is_err()
                || self.state.activity.closing
        }) {
            let (token, request) = self.runtime.ai.prompt.take().unwrap();
            if self
                .state
                .activity
                .prompt
                .as_ref()
                .is_some_and(|p| p.token == token)
            {
                self.state.activity.prompt = None;
            }
            self.ai_failure(&request.destination, Some(&token), "AI_CANCELLED");
            changed = true;
        }
        let running = std::mem::take(&mut self.runtime.ai.running);
        for (id, mut active) in running {
            if !self
                .ai_policy(&active.destination)
                .is_ok_and(|confirm| !confirm || active.confirmed)
            {
                active.task.cancel();
            }
            // Drain one bounded queue per tick, preserving order without starving other calls.
            let mut result = None;
            for _ in 0..=128 {
                match active.task.try_recv() {
                    None => break,
                    Some(transport::Event::End(outcome)) => {
                        result = Some(outcome);
                        break;
                    }
                    Some(transport::Event::Delta(text)) => {
                        if let Destination::Plugin { request, .. } = &active.destination
                            && let Some(peer) = active.destination.client(self)
                            && !peer.send_ai_delta(request, text)
                        {
                            active.delivery_error = Some("AI_CONSUMER_SLOW");
                            active.task.cancel();
                        }
                    }
                }
            }
            let Some(result) = result else {
                self.runtime.ai.running.insert(id, active);
                continue;
            };
            changed = true;
            let result = match active.delivery_error {
                Some(code) => Err(Failure::at(code, "AI_DELIVERY")),
                None => result,
            };
            finish_task(catalog, &id, result.as_ref().err());
            let (output, error) = match result {
                Ok(output) => (Some(output), None),
                Err(failure) => {
                    if matches!(active.destination, Destination::Settings { .. })
                        && failure.code != "AI_CANCELLED"
                    {
                        let system = failure.cause.as_deref().and_then(|cause| {
                            cause
                                .strip_prefix("HTTP_")
                                .and_then(|n| n.parse::<i32>().ok())
                                .or_else(|| {
                                    cause
                                        .strip_prefix("WIN32_")
                                        .and_then(|n| u32::from_str_radix(n, 16).ok())
                                        .map(|n| n as i32)
                                })
                        });
                        if catalog
                            .ai_setup_failure(&id, failure.step, failure.code, system)
                            .is_ok()
                            && let Ok(settings) = catalog.ai_settings()
                        {
                            self.state.ai.recent_failure = settings.recent_failure;
                        }
                    }
                    (None, Some(failure.code.to_owned()))
                }
            };
            let usage = output.as_ref().and_then(|v| v.get("usage"));
            let tokens = |key: &str| usage.and_then(|v| v.get(key)).and_then(Value::as_u64);
            host_log(format_args!(
                "event=ai_request_finished execution_id={id} elapsed_ms={} code={} prompt_tokens={:?} completion_tokens={:?} total_tokens={:?}",
                active.started.elapsed().as_millis(),
                error.as_deref().unwrap_or("OK"),
                tokens("promptTokens"),
                tokens("completionTokens"),
                tokens("totalTokens")
            ));
            match &active.destination {
                Destination::Plugin { request, .. } => {
                    if let Some(peer) = active.destination.client(self) {
                        peer.reply_public(Message::AiChatResult {
                            request_id: request.clone(),
                            child: Some(id),
                            output,
                            error,
                        });
                    }
                }
                Destination::Settings { profile } => {
                    if let Some((ticket, list, outcome)) = self.state.ai_probe.get_mut(profile)
                        && *ticket == id
                    {
                        *outcome = Some(match error {
                            Some(code) => Err(code),
                            None if *list => output
                                .as_ref()
                                .and_then(|v| v["models"].as_array())
                                .and_then(|v| {
                                    v.iter()
                                        .map(|m| m.as_str().map(str::to_owned))
                                        .collect::<Option<Vec<_>>>()
                                })
                                .ok_or_else(|| "AI_RESPONSE_INVALID".into()),
                            None => Ok(Vec::new()),
                        });
                    }
                }
            }
        }
        self.state.ai_running = self.runtime.ai.running.len();
        changed
    }
}
