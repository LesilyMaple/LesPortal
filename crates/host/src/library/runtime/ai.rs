use super::*;
use crate::catalog::ai::{AiConnection, AiProviderIdentity};
use lesportal_protocol::{
    AI_CAPABILITY, AI_CHAT_ACTION, AI_MODELS_ACTION, AI_PROVIDER, AI_VERIFY_ACTION,
};
use serde_json::json;

#[derive(Default)]
pub(super) struct Routes {
    prompt: Option<(String, Submission)>,
    running: BTreeMap<String, Active>,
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
    action: &'static str,
    input: Value,
    stream: bool,
}

struct Active {
    destination: Destination,
    provider_runtime: String,
    identity: AiProviderIdentity,
    sealed: Option<Vec<u8>>,
    endpoint: String,
    model: String,
    stream: bool,
    confirmed: bool,
    cancelled: bool,
    delivery_error: Option<&'static str>,
    started: Instant,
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
            .filter(|s| s.snapshot().runtime_id == *runtime)
    }

    fn matches(&self, caller: &str, generation: &str, id: &str) -> bool {
        matches!(self, Self::Plugin {plugin,runtime,request,..}
            if plugin == caller && runtime == generation && request == id)
    }
}

impl LibraryState {
    pub(super) fn ai_background_granted(&self, caller: &InstalledPackage, active: bool) -> bool {
        active
            && self.ai.background_allowed(caller)
            && self
                .runtime
                .choices
                .get(&(caller.manifest.plugin_id.clone(), "background".into()))
                .is_some_and(|s| s == "true")
            && caller
                .manifest
                .roles
                .iter()
                .any(|r| r == "backgroundServices")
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
            action: if list_models {
                AI_MODELS_ACTION
            } else {
                AI_VERIFY_ACTION
            },
            input: json!({}),
            stream: false,
        };
        self.admit_ai(catalog, request)
    }

    fn ai_policy(&self, destination: &Destination) -> Result<bool, String> {
        let provider = self
            .state
            .activity
            .prefs
            .get(AI_PROVIDER)
            .map(|p| p.risk.as_str())
            .unwrap_or("allow");
        if provider == "deny" {
            return Err("AI_PERMISSION_DENIED".into());
        }
        let Destination::Plugin { plugin, parent, .. } = destination else {
            return Ok(provider == "confirm");
        };
        let s = destination
            .client(self)
            .ok_or("AI_CALLER_UNAVAILABLE")?
            .snapshot();
        if !s.ready_for_calls()
            || !self.state.runtime_discoverable(plugin)
            || self.state.activity.closing
        {
            return Err("AI_CALLER_UNAVAILABLE".into());
        }
        let caller = self
            .state
            .packages
            .iter()
            .find(|p| p.enabled && p.manifest.plugin_id == *plugin)
            .ok_or("AI_CALLER_UNAVAILABLE")?;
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
        let parent_action = if let Some(parent) = parent {
            let execution = s
                .executions
                .iter()
                .find(|e| &e.id == parent && e.state == ExecutionState::Running)
                .ok_or("AI_PARENT_UNAVAILABLE")?;
            Some(execution.action_id.as_str())
        } else {
            if !self.state.ai_background_granted(caller, s.background) {
                return Err("AI_BACKGROUND_DENIED".into());
            }
            if policy == "confirm" || provider == "confirm" {
                return Err("AI_CONFIRMATION_REQUIRED".into());
            }
            None
        };
        let provider_package = self
            .state
            .packages
            .iter()
            .find(|p| p.enabled && p.manifest.plugin_id == AI_PROVIDER)
            .ok_or("AI_PROVIDER_UNAVAILABLE")?;
        let authorized = caller.manifest.dependencies.iter().any(|d| {
            d.kind == "capability"
                && d.target_id == AI_CAPABILITY
                && parent_action.is_none_or(|action| {
                    d.affected_action_ids.is_empty()
                        || d.affected_action_ids.iter().any(|id| id == action)
                })
                && provider_package.manifest.capabilities.iter().any(|c| {
                    c.capability_id == AI_CAPABILITY
                        && c.action_id == AI_CHAT_ACTION
                        && d.accepts(&c.version)
                        && d.required_features.iter().all(|f| c.features.contains(f))
                })
        });
        if !authorized {
            return Err("AI_DEPENDENCY_UNAVAILABLE".into());
        }
        Ok(policy == "confirm" || provider == "confirm")
    }

    fn ai_identity(&self, profile: &AiConnection) -> Result<AiProviderIdentity, String> {
        let identity = profile.provider.as_ref().ok_or("AI_PROVIDER_UNBOUND")?;
        if !self.state.packages.iter().any(|p| {
            p.manifest.plugin_id == AI_PROVIDER
                && p.enabled
                && self.state.package_discoverable(p)
                && p.content_hash == identity.hash
                && p.source == identity.source
                && p.manifest
                    .requested_permissions
                    .iter()
                    .any(|f| f == "ai.provider")
        }) {
            return Err("AI_PROVIDER_UNAVAILABLE".into());
        }
        Ok(identity.clone())
    }

    fn admit_ai(&mut self, catalog: &Catalog, request: Submission) -> Result<String, String> {
        if self.state.activity.closing {
            return Err("AI_ACTION_UNAVAILABLE".into());
        }
        if !request.profile.key_ready {
            return Err("AI_KEY_REQUIRED".into());
        }
        if request.action != AI_MODELS_ACTION && request.profile.model.is_empty() {
            return Err("AI_MODEL_REQUIRED".into());
        }
        self.ai_identity(&request.profile)?;
        let confirm = self.ai_policy(&request.destination)?;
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
            let caller = match &request.destination {
                Destination::Plugin { plugin, .. } => plugin.as_str(),
                Destination::Settings { .. } => AI_PROVIDER,
            };
            let description = format!(
                "{} · {} · {}",
                if request.action == AI_MODELS_ACTION {
                    "获取模型列表"
                } else if request.action == AI_VERIFY_ACTION {
                    "发送最小计费验证"
                } else {
                    "发送 AI 请求"
                },
                request.profile.name,
                request.profile.model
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
        if let Destination::Settings { profile } = &destination
            && let Some((id, _, outcome)) = self.state.ai_probe.get_mut(profile)
            && id == token
        {
            match &result {
                Ok(child) => *id = child.clone(),
                Err(code) => *outcome = Some(Err(code.clone())),
            }
        }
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
        let identity = self.ai_identity(&request.profile)?;
        if !self
            .state
            .packages
            .iter()
            .find(|p| p.manifest.plugin_id == AI_PROVIDER)
            .and_then(|p| {
                p.manifest
                    .actions
                    .iter()
                    .find(|a| a.action_id == request.action)
            })
            .is_some_and(|a| {
                matches!(a.risk.as_str(), "privileged" | "destructive")
                    && a.cancellation == "cooperative"
            })
        {
            return Err("AI_PROVIDER_INCOMPATIBLE".into());
        }
        let sealed = catalog
            .ai_sealed_key(&request.profile.id, request.profile.revision, &identity)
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
        let child = self.invoke_traced(
            catalog,
            AI_PROVIDER,
            request.action,
            request.input,
            parent,
            None,
            Default::default(),
        )?;
        let provider_runtime = self.live[AI_PROVIDER].snapshot().runtime_id;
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
            "event=ai_request_started execution_id={child} caller={caller} provider={AI_PROVIDER} connection_id={} model={model_label:?} action={}",
            request.profile.id, request.action
        ));
        self.runtime.ai.running.insert(
            child.clone(),
            Active {
                destination: request.destination,
                provider_runtime,
                identity,
                sealed: Some(sealed),
                endpoint: request.profile.endpoint,
                model: request.profile.model,
                stream: request.stream,
                confirmed,
                cancelled: false,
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
        for (child, active) in &mut self.runtime.ai.running {
            if active.destination.matches(plugin, runtime, request_id) {
                active.cancelled = true;
                active.sealed = None;
                if let Some(provider) = self.live.get(AI_PROVIDER) {
                    let _ = provider.cancel(child);
                }
            }
        }
    }

    fn open_ai_provider(&mut self, generation: &str, id: String) {
        let allowed = self.runtime.ai.running.get(&id).is_some_and(|a| {
            !a.cancelled
                && a.provider_runtime == generation
                && self
                    .ai_policy(&a.destination)
                    .is_ok_and(|confirm| !confirm || a.confirmed)
                && self.state.packages.iter().any(|p| {
                    p.manifest.plugin_id == AI_PROVIDER
                        && p.enabled
                        && p.content_hash == a.identity.hash
                        && p.source == a.identity.source
                        && self.state.package_discoverable(p)
                })
        });
        let mut reply = Message::AiProviderConfig {
            execution_id: id.clone(),
            base_url: None,
            api_key: None,
            model: None,
            error: Some("AI_PERMISSION_DENIED".into()),
        };
        if allowed
            && let Some(active) = self.runtime.ai.running.get_mut(&id)
            && let Some(sealed) = active.sealed.take()
        {
            let clear = crate::private_data::open(&sealed);
            if let Err(err) = &clear {
                host_log(format_args!(
                    "event=ai_request_failed execution_id={id} step=decrypt code=AI_KEY_UNAVAILABLE system_code={:?}",
                    err.raw_os_error()
                ));
            }
            match clear.ok().and_then(|bytes| String::from_utf8(bytes).ok()) {
                Some(key) if !key.is_empty() => {
                    reply = Message::AiProviderConfig {
                        execution_id: id.clone(),
                        base_url: Some(active.endpoint.clone()),
                        api_key: Some(key),
                        model: Some(active.model.clone()),
                        error: None,
                    }
                }
                _ => {
                    if let Message::AiProviderConfig { error, .. } = &mut reply {
                        *error = Some("AI_KEY_UNAVAILABLE".into());
                    }
                }
            }
        }
        if let Some(session) = self.live.get(AI_PROVIDER) {
            session.reply_public(reply);
        }
    }

    pub(super) fn advance_ai(&mut self, catalog: &Catalog) -> bool {
        self.runtime
            .ai
            .consent
            .retain(|root, _| self.runtime.ancestry.contains_key(root));
        // Snapshot terminal states before draining. A terminal receipt is emitted after all deltas.
        let provider = self.live.get(AI_PROVIDER).map(Session::snapshot);
        let events: Vec<_> = self
            .live
            .iter()
            .flat_map(|(plugin, s)| {
                let queued = s.take_ai_requests();
                let runtime = (!queued.is_empty()).then(|| s.snapshot().runtime_id);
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
                                action: AI_CHAT_ACTION,
                                input: json!({"messages": messages, "stream":stream}),
                                stream,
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
                Message::AiProviderOpen { execution_id } if plugin == AI_PROVIDER => {
                    self.open_ai_provider(&runtime, execution_id)
                }
                Message::AiProviderDelta { execution_id, text } if plugin == AI_PROVIDER => {
                    if let Some(active) = self.runtime.ai.running.get(&execution_id)
                        && active.provider_runtime == runtime
                        && active.stream
                        && !active.cancelled
                        && self
                            .ai_policy(&active.destination)
                            .is_ok_and(|confirm| !confirm || active.confirmed)
                        && let Destination::Plugin { request, .. } = &active.destination
                        && let Some(peer) = active.destination.client(self)
                        && !peer.send_ai_delta(request, text)
                    {
                        let active = self.runtime.ai.running.get_mut(&execution_id).unwrap();
                        active.cancelled = true;
                        active.delivery_error = Some("AI_CONSUMER_SLOW");
                        if let Some(s) = self.live.get(AI_PROVIDER) {
                            let _ = s.cancel(&execution_id);
                        }
                    }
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
            let state = provider
                .as_ref()
                .filter(|s| s.runtime_id == active.provider_runtime)
                .and_then(|s| s.executions.iter().find(|e| e.id == id))
                .map(|e| &e.state)
                .or_else(|| {
                    self.state
                        .previous
                        .get(AI_PROVIDER)?
                        .iter()
                        .find(|e| e.id == id)
                        .map(|e| &e.state)
                });
            // A child submitted during this pass is present in the live generation but not in its earlier snapshot.
            if state.is_none()
                && self.live.get(AI_PROVIDER).is_some_and(|s| {
                    s.snapshot().runtime_id == active.provider_runtime
                        && s.execution_state(&id).is_some()
                })
            {
                self.runtime.ai.running.insert(id, active);
                continue;
            }
            if state.is_some_and(|s| s.active()) {
                if !active.cancelled
                    && !self
                        .ai_policy(&active.destination)
                        .is_ok_and(|confirm| !confirm || active.confirmed)
                {
                    if let Some(s) = self.live.get(AI_PROVIDER) {
                        let _ = s.cancel(&id);
                    }
                    active.cancelled = true;
                    active.sealed = None;
                }
                self.runtime.ai.running.insert(id, active);
                continue;
            }
            changed = true;
            let (output, error) = match state {
                _ if active.delivery_error.is_some() => {
                    (None, active.delivery_error.map(str::to_owned))
                }
                Some(ExecutionState::Succeeded(v))
                    if !active.cancelled
                        && self
                            .ai_policy(&active.destination)
                            .is_ok_and(|confirm| !confirm || active.confirmed) =>
                {
                    (Some((**v).clone()), None)
                }
                Some(ExecutionState::Succeeded(_)) => (None, Some("AI_CANCELLED".into())),
                Some(ExecutionState::Failed { code, .. }) => (None, Some(code.clone())),
                Some(ExecutionState::Cancelled | ExecutionState::InteractionDismissed) => {
                    (None, Some("AI_CANCELLED".into()))
                }
                _ if active.cancelled => (None, Some("AI_CANCELLED".into())),
                _ => (None, Some("AI_OUTCOME_UNKNOWN".into())),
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
        changed
    }
}
