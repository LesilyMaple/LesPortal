use super::*;
use lesportal_protocol::{AI_CAPABILITY, AI_STREAM};

// Only sample more often for one normal poll interval after a successful write.
const ACK_POLL: Duration = Duration::from_millis(2);
const FRAMES_PER_TURN: usize = 16;

pub(crate) struct PublicCall {
    pub request_id: String,
    pub parent: String,
    pub plugin: String,
    pub action: String,
    pub input: Value,
}

#[derive(Default)]
struct Interaction {
    origin: std::sync::Weak<crate::desktop::interaction::Origin>,
    foreground: Option<foreground::Handoff>,
    risk: Option<RiskReceipt>,
    lease: Option<crate::desktop::interaction::Lease>,
    used: bool,
    paste_panel: bool,
    paste: Option<crate::desktop::paste::Target>,
    paste_reply: Option<Message>,
    foreground_target: Option<crate::desktop::foreground::ForegroundTarget>,
    chord: Option<lesportal_protocol::AppChord>,
    script_chord: Option<ScriptChordGrant>,
    chord_reply: Option<Message>,
    topmost_reply: Option<Message>,
}

impl Interaction {
    fn topmost_failure(&self) -> Option<String> {
        let Message::ForegroundTopmostResult {
            status,
            step,
            system_code,
            ..
        } = self.topmost_reply.as_ref()?
        else {
            return None;
        };
        if status != "failed" {
            return None;
        }
        let reason = match (step.as_str(), *system_code) {
            ("PERMISSION", _) => "本次调用的窗口置顶授权已撤销",
            ("OTHER_OWNER", _) => lesportal_ui::zh!("host.topmost.otherOwner"),
            ("PIN_PENDING", _) => lesportal_ui::zh!("host.topmost.pending"),
            ("RELEASE_PREVIOUS" | "VERIFY_PREVIOUS", _) => {
                lesportal_ui::zh!("host.topmost.releaseFailed")
            }
            ("USER_SCOPE" | "FIND_PREVIOUS" | "MARK_PIN" | "UNMARK_PIN", _) => {
                lesportal_ui::zh!("host.topmost.trackingFailed")
            }
            (_, Some(windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED)) => {
                "Windows 拒绝了对该窗口的访问"
            }
            ("VERIFY_TOPMOST", _) => "已提交层级变更，但窗口未及时回应，请先核实当前置顶状态",
            ("SET_WINDOW_POS", _) => "Windows 未接受窗口层级变更",
            ("READ_WINDOW_STYLE", _) => "无法读取窗口的置顶状态",
            _ => "无法确认触发窗口，已停止置顶操作",
        };
        Some(match system_code {
            Some(code) => format!("{reason}（系统错误 {code}）"),
            None => reason.into(),
        })
    }

    fn toggle_topmost_once(
        &mut self,
        id: &str,
        state: &Shared,
        stopping: &StopSignal,
        runtime: &str,
    ) -> Message {
        if let Some(reply) = &self.topmost_reply {
            return reply.clone();
        }
        let policy = stopping.risk.lock().unwrap();
        let running = || {
            state_of(state, id) == Some(ExecutionState::Running)
                && !stopping.requested.load(Ordering::Acquire)
                && !stopping.wait_for_exit.load(Ordering::Acquire)
        };
        let outcome = match &self.foreground_target {
            _ if !self.risk.is_some_and(|r| policy.valid(r)) => Err(("failed", "PERMISSION", None)),
            _ if !running() => Err(("cancelled", "EXECUTION_STOPPED", None)),
            None => Err(("cancelled", "NO_TRIGGER_TARGET", None)),
            Some(origin) => origin.toggle_topmost(running),
        };
        drop(policy);
        let (status, step, system_code) = match outcome {
            Ok((topmost, point)) => {
                if let Err(error) = crate::library_ui::show_topmost_hint(point, topmost, id) {
                    host_log(format_args!(
                        "event=topmost_hint_failed execution_id={id} step=QUEUE_HINT system_code={:?} error_kind={:?}",
                        error.raw_os_error(),
                        error.kind()
                    ));
                }
                (
                    if topmost { "pinned" } else { "unpinned" },
                    "VERIFIED",
                    None,
                )
            }
            Err(error) => error,
        };
        host_log(format_args!(
            "event=foreground_topmost runtime_id={runtime} execution_id={id} status={status} step={step} system_code={system_code:?}"
        ));
        let reply = Message::ForegroundTopmostResult {
            execution_id: id.to_owned(),
            status: status.to_owned(),
            step: step.to_owned(),
            system_code,
        };
        self.topmost_reply = Some(reply.clone());
        reply
    }

    fn chord_once(
        &mut self,
        id: &str,
        chord: lesportal_protocol::AppChord,
        state: &Shared,
        stopping: &StopSignal,
        runtime: &str,
    ) -> Message {
        if let Some(reply) = &self.chord_reply {
            return reply.clone();
        }
        let policy = stopping.risk.lock().unwrap();
        let current = self
            .script_chord
            .as_ref()
            .map(|grant| grant.current.lock().unwrap());
        let running = || {
            state_of(state, id) == Some(ExecutionState::Running)
                && !stopping.requested.load(Ordering::Acquire)
                && !stopping.wait_for_exit.load(Ordering::Acquire)
        };
        let (status, step, system_code) = match self.foreground_target.take() {
            _ if !self.risk.is_some_and(|r| policy.valid(r)) => ("cancelled", "PERMISSION", None),
            _ if current.as_deref() == Some(&false) => {
                ("cancelled", "SCRIPT_VERSION_CHANGED", None)
            }
            _ if !running() => ("cancelled", "EXECUTION_STOPPED", None),
            None => ("cancelled", "NO_TRIGGER_TARGET", None),
            Some(origin) => match origin.target() {
                Ok(target) => {
                    let route = origin.clone();
                    target.send_chord(chord, origin.trigger_key(), move || route.guard(), running)
                }
                Err((step, code)) => ("cancelled", step, code),
            },
        };
        drop(current);
        drop(policy);
        host_log(format_args!(
            "event=foreground_chord runtime_id={runtime} execution_id={id} status={status} step={step} system_code={system_code:?}"
        ));
        let reply = Message::ForegroundChordResult {
            execution_id: id.to_owned(),
            status: status.to_owned(),
            step: step.to_owned(),
            system_code,
        };
        self.chord_reply = Some(reply.clone());
        reply
    }

    fn foreground_block(
        &self,
        stopping: &StopSignal,
        policy: &DispatchRisk,
    ) -> Option<&'static str> {
        if self.risk.is_some_and(|r| !policy.valid(r)) {
            Some("permission_revoked")
        } else if stopping.requested.load(Ordering::Acquire)
            || stopping.wait_for_exit.load(Ordering::Acquire)
        {
            Some("session_stopping")
        } else {
            None
        }
    }

    fn foreground_allowed(&self, stopping: &StopSignal, policy: &DispatchRisk) -> bool {
        self.foreground_block(stopping, policy).is_none()
    }

    fn presentation_complete(&self) -> bool {
        self.foreground
            .as_ref()
            .is_none_or(|f| f.status() == Some("activated"))
    }
    fn paste_once(
        &mut self,
        id: &str,
        panel: u64,
        sequence: u32,
        state: &Shared,
        stopping: &StopSignal,
        runtime: &str,
    ) -> Message {
        if let Some(prior) = &self.paste_reply {
            return prior.clone();
        }
        // Commit a policy change and send input under the same authorization boundary.
        let risk = stopping.risk.lock().unwrap();
        let authorized = self.paste_panel
            && self.risk.is_some_and(|r| risk.valid(r))
            && !stopping.requested.load(Ordering::Acquire)
            && !stopping.wait_for_exit.load(Ordering::Acquire);
        let phase = state.lock().unwrap().phase.clone();
        let running = || {
            state_of(state, id) == Some(ExecutionState::Running)
                && !stopping.requested.load(Ordering::Acquire)
                && !stopping.wait_for_exit.load(Ordering::Acquire)
        };
        let (status, system_code) = match (authorized && running(), phase, self.paste.take()) {
            (true, SessionPhase::Ready { pid }, _)
                if !crate::desktop::paste::clipboard_current(sequence, pid) =>
            {
                ("clipboardChanged", None)
            }
            (true, SessionPhase::Ready { pid }, Some(target)) => {
                target.paste(panel, pid, sequence, running)
            }
            _ => ("targetUnavailable", None),
        };
        host_log(format_args!(
            "event=clipboard_paste runtime_id={runtime} execution_id={id} status={status} system_code={system_code:?}"
        ));
        if authorized && status != "sent" {
            let mut snapshot = state.lock().unwrap();
            // The UI receives coalesced snapshots. Keep short bursts of independent
            // user requests; the cached IPC reply above cannot enqueue a duplicate.
            if snapshot.paste_notices.len() >= 32 {
                snapshot.paste_notices.pop_front();
            }
            snapshot.paste_notices.push_back((id.into(), status));
            snapshot.revision += 1;
        }
        let reply = Message::ClipboardPasteResult {
            execution_id: id.into(),
            status: status.into(),
            system_code,
        };
        self.paste_reply = Some(reply.clone());
        reply
    }

    fn admitted(&self, stopping: &StopSignal) -> bool {
        self.risk
            .is_some_and(|r| stopping.risk.lock().unwrap().valid(r))
            && !stopping.wait_for_exit.load(Ordering::Acquire)
            && !stopping.requested.load(Ordering::Acquire)
    }

    fn begin(&mut self) -> Option<Result<(), &'static str>> {
        if self.used {
            return if self.lease.is_none() {
                Some(Err("INTERACTION_CLOSED"))
            } else {
                None
            };
        }
        match crate::desktop::interaction::Lease::begin(self.origin.clone()) {
            Ok(lease) => {
                self.lease = Some(lease);
                self.used = true;
                None
            }
            Err(code) => Some(Err(code)),
        }
    }
}

fn interaction_reply(id: &str, result: Result<(), &str>) -> Message {
    Message::InteractionReady {
        execution_id: id.to_owned(),
        error: result.err().map(str::to_owned),
    }
}

struct InFlight {
    interaction: Interaction,
    action: String,
    limit: usize,
    timing: CallTiming,
    written_at: Instant,
    accepted: bool,
    cancelling: bool,
    child_requests: BTreeMap<String, Option<Message>>,
}

use super::receipts::{Check, CompletedCalls};

fn set_health(state: &Shared, detail: Option<String>) {
    let mut s = state.lock().unwrap();
    if s.health != detail {
        s.health = detail;
        s.revision += 1;
    }
}

fn state_of(state: &Shared, id: &str) -> Option<ExecutionState> {
    state
        .lock()
        .unwrap()
        .executions
        .iter()
        .find(|e| e.id == id)
        .map(|e| e.state.clone())
}

fn receive(
    message: Message,
    pending: &mut BTreeMap<String, InFlight>,
    completed: &mut CompletedCalls,
    identity: &Instance,
    manifest: &Manifest,
    negotiated: &[String],
    state: &Shared,
    stopping: &StopSignal,
) -> io::Result<()> {
    let id = match &message {
        Message::Accepted { execution_id }
        | Message::Result { execution_id, .. }
        | Message::Error { execution_id, .. }
        | Message::Cancelled { execution_id }
        | Message::BeginInteraction { execution_id }
        | Message::ForegroundReady { execution_id, .. }
        | Message::ForegroundAttempted { execution_id, .. }
        | Message::ForegroundChordRequest { execution_id }
        | Message::ForegroundTopmostRequest { execution_id }
        | Message::ClipboardPasteRequest { execution_id, .. }
        | Message::EndInteraction { execution_id } => execution_id.clone(),
        Message::OpenBackgroundSettings { execution_id } => execution_id.clone(),
        Message::PublicInvoke { parent, .. } => parent.clone(),
        _ => return Err(invalid("调用阶段收到不支持的消息")),
    };
    let Some(call) = pending.get_mut(&id) else {
        if state_of(state, &id).is_some_and(|s| !s.active())
            || completed.check(&id, Check::Reply, &identity.runtime_id) != Some(false)
        {
            return Ok(());
        }
        return Err(invalid("响应未绑定到本运行代的执行"));
    };
    if let Some(handoff) = &call.interaction.foreground {
        match &message {
            Message::Cancelled { .. } if call.cancelling => handoff.closing("cancel_requested"),
            Message::Cancelled { .. } => handoff.closing("peer_cancelled"),
            Message::Error { .. } => handoff.closing("peer_error"),
            Message::Result { .. } => handoff.closing("premature_result"),
            _ => {}
        }
    }
    let next = match message {
        Message::Accepted { .. } => {
            if call.accepted {
                return Ok(());
            }
            call.accepted = true;
            let accepted_at = Instant::now();
            call.timing.accepted(call.written_at, accepted_at);
            if let Some(handoff) = &mut call.interaction.foreground {
                handoff.accepted(accepted_at);
            }
            ExecutionState::Running
        }
        Message::Result { output, .. } if call.accepted => {
            let action = find_action(&manifest.actions, &call.action)
                .ok_or_else(|| invalid("动作契约缺失"))?;
            if call.interaction.chord.is_some()
                && !matches!(&call.interaction.chord_reply, Some(Message::ForegroundChordResult { status, .. }) if status == "sent")
            {
                ExecutionState::platform_error("CHORD_NOT_SENT", "未确认向原目标窗口发出按键")
            } else if manifest.foreground_topmost(&call.action)
                && !matches!(&call.interaction.topmost_reply, Some(Message::ForegroundTopmostResult { status, .. }) if matches!(status.as_str(), "pinned" | "unpinned"))
            {
                ExecutionState::platform_error("TOPMOST_UNCONFIRMED", "未确认原窗口的置顶状态")
            } else if !call.interaction.presentation_complete() {
                ExecutionState::platform_error("WINDOW_NOT_FOREGROUND", "窗口未确认在前台")
            } else if action.output.validate(&output).is_ok() {
                ExecutionState::Succeeded(Arc::new(output))
            } else {
                ExecutionState::platform_error(
                    "OUTPUT_INVALID",
                    "插件返回的数据不符合已发布的输出契约",
                )
            }
        }
        Message::ForegroundReady {
            window_id, hwnd, ..
        } if call.accepted => {
            let policy = stopping.risk.lock().unwrap();
            let block = call
                .cancelling
                .then_some("cancel_requested")
                .or_else(|| call.interaction.foreground_block(stopping, &policy))
                .or_else(|| {
                    (state_of(state, &id) != Some(ExecutionState::Running))
                        .then_some("execution_not_running")
                });
            let handoff = call
                .interaction
                .foreground
                .as_mut()
                .ok_or_else(|| invalid("窗口不属于本次交接"))?;
            if handoff.status().is_some() {
                return Ok(());
            }
            let reply = if let Some(reason) = block {
                handoff.closing(reason);
                Some(handoff.finish("cancel", "cancelled", None))
            } else {
                handoff.ready(&window_id, hwnd)
            };
            if handoff.status().is_some() {
                call.interaction.lease.take();
            }
            if let Some(reply) = reply {
                stopping.reply_local(reply);
            }
            return Ok(());
        }
        Message::ForegroundAttempted {
            activated,
            system_code,
            ..
        } if call.accepted => {
            let handoff = call
                .interaction
                .foreground
                .as_mut()
                .ok_or_else(|| invalid("窗口不属于本次交接"))?;
            if let Some(reply) = handoff.attempted(activated, system_code) {
                call.interaction.lease.take();
                stopping.reply_local(reply);
            }
            return Ok(());
        }
        Message::ForegroundTopmostRequest { .. }
            if call.accepted
                && manifest.foreground_topmost(&call.action)
                && negotiated
                    .iter()
                    .any(|f| f == lesportal_protocol::FOREGROUND_TOPMOST) =>
        {
            let reply =
                call.interaction
                    .toggle_topmost_once(&id, state, stopping, &identity.runtime_id);
            stopping.reply_local(reply);
            return Ok(());
        }
        Message::ForegroundChordRequest { .. }
            if call.accepted
                && negotiated
                    .iter()
                    .any(|f| f == lesportal_protocol::FOREGROUND_CHORD) =>
        {
            let chord = call
                .interaction
                .chord
                .ok_or_else(|| invalid("当前动作未声明前台组合键"))?;
            let reply =
                call.interaction
                    .chord_once(&id, chord, state, stopping, &identity.runtime_id);
            stopping.reply_local(reply);
            return Ok(());
        }
        Message::ClipboardPasteRequest {
            sequence,
            panel_window,
            ..
        } if call.accepted && call.interaction.presentation_complete() => {
            let reply = call.interaction.paste_once(
                &id,
                panel_window,
                sequence,
                state,
                stopping,
                &identity.runtime_id,
            );
            stopping.reply_local(reply);
            return Ok(());
        }
        Message::BeginInteraction { .. }
            if call.accepted && negotiated.iter().any(|f| f == "desktop.interaction") =>
        {
            let declared = manifest
                .required_features
                .iter()
                .chain(&manifest.optional_features)
                .any(|feature| feature == "desktop.interaction");
            let policy = stopping.risk.lock().unwrap();
            let allowed = declared
                && manifest
                    .requested_permissions
                    .iter()
                    .any(|p| p == "screen.capture")
                && find_action(&manifest.actions, &call.action)
                    .is_some_and(|a| a.risk == "privileged" && a.cancellation == "cooperative")
                && !call.cancelling
                && call.interaction.risk.is_some()
                && call.interaction.foreground_allowed(stopping, &policy)
                && state_of(state, &id) == Some(ExecutionState::Running);
            let result = if allowed
                && call
                    .interaction
                    .foreground
                    .as_ref()
                    .is_none_or(|f| f.status().is_none())
            {
                let already_begun = call.interaction.used;
                let result = call.interaction.begin();
                if !already_begun
                    && result.is_none()
                    && let Some(handoff) = &mut call.interaction.foreground
                    && let Err(reply) = handoff.grant_capture()
                {
                    call.interaction.lease.take();
                    stopping.reply_local(reply);
                    return Ok(());
                }
                result
            } else {
                Some(Err("INTERACTION_DENIED"))
            };
            if let Some(result) = result {
                stopping.reply_local(interaction_reply(&id, result));
            }
            return Ok(());
        }
        Message::EndInteraction { .. } if call.interaction.used => {
            call.interaction.lease.take();
            return Ok(());
        }
        Message::Cancelled { .. } if call.interaction.used => ExecutionState::InteractionDismissed,
        Message::Cancelled { .. } if call.cancelling => ExecutionState::Cancelled,
        Message::Cancelled { .. }
            if call.accepted
                && identity.plugin_id == lesportal_protocol::SCRIPT_PLUGIN
                && call.action == lesportal_protocol::SCRIPT_RUN
                && negotiated
                    .iter()
                    .any(|f| f == lesportal_protocol::SCRIPT_CATALOG) =>
        {
            ExecutionState::InteractionDismissed
        }
        Message::Cancelled { .. } if matches!(&call.interaction.chord_reply, Some(Message::ForegroundChordResult { status, .. }) if status == "cancelled") => {
            ExecutionState::InteractionDismissed
        }
        Message::Cancelled { .. } if matches!(&call.interaction.topmost_reply, Some(Message::ForegroundTopmostResult { status, .. }) if status == "cancelled") => {
            ExecutionState::InteractionDismissed
        }
        Message::Cancelled { .. } if call.accepted && call.interaction.foreground.is_some() => {
            ExecutionState::InteractionDismissed
        }
        Message::Cancelled { .. } if call.accepted && call.interaction.paste_panel => {
            ExecutionState::InteractionDismissed
        }
        Message::Error {
            namespace,
            code,
            message,
            ..
        } if namespace == format!("plugin:{}", identity.plugin_id)
            && (1..=64).contains(&code.len())
            && code
                .bytes()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_') =>
        {
            if message
                .as_ref()
                .is_some_and(|m| m.len() > 4096 || m.chars().any(char::is_control))
            {
                return Err(invalid("错误说明无效"));
            }
            // A screenshot toolbar can acknowledge only its own completed,
            // user-dismissed recording error. Ordinary errors keep all fallbacks.
            let mut code = code;
            let mut acknowledged = false;
            if identity.plugin_id == "org.lesportal.screenshot"
                && call.action == "screenshot.region"
                && call.accepted
                && !call.cancelling
                && call.interaction.used
                && call.interaction.presentation_complete()
                && let Some(original) = code.strip_suffix("_ACK")
                && matches!(
                    original,
                    "RECORDING_START_FAILED"
                        | "RECORDING_CAPTURE_FAILED"
                        | "RECORDING_FINALIZE_FAILED"
                        | "RECORDING_PREVIEW_FAILED"
                )
            {
                code = original.to_owned();
                acknowledged = true;
            }
            ExecutionState::Failed {
                acknowledged,
                namespace,
                code,
                message: message
                    .or_else(|| call.interaction.topmost_failure())
                    .unwrap_or_else(|| "插件报告动作失败".into()),
            }
        }
        Message::OpenBackgroundSettings { .. }
            if call.accepted
                && !call.cancelling
                && call.interaction.presentation_complete()
                && negotiated.iter().any(|f| f == "runtime.backgroundSettings")
                && manifest.roles.iter().any(|r| r == "backgroundServices")
                && call.interaction.admitted(stopping) =>
        {
            let mut snapshot = state.lock().unwrap();
            if snapshot.background_settings_request.as_ref() != Some(&id) {
                snapshot.background_settings_request = Some(id.clone());
                snapshot.revision += 1;
            }
            return Ok(());
        }
        Message::PublicInvoke {
            request_id,
            parent,
            plugin,
            action,
            input,
        } if call.accepted
            && negotiated.iter().any(|f| f == "publicAction.invoke")
            && (1..=128).contains(&request_id.len())
            && request_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            && manifest
                .required_features
                .iter()
                .chain(&manifest.optional_features)
                .any(|f| f == "publicAction.invoke") =>
        {
            if let Some(prior) = call.child_requests.get(&request_id) {
                if let Some(reply) = prior {
                    stopping.reply_local(reply.clone());
                }
                return Ok(());
            }
            let queue = stopping.public_calls.lock().unwrap();
            if queue.len() >= 32 || call.child_requests.len() >= 1024 {
                stopping.reply_local(Message::PublicResult {
                    request_id,
                    parent,
                    child: None,
                    output: None,
                    error: Some("QUEUE_FULL".into()),
                });
                return Ok(());
            }
            call.child_requests.insert(request_id.clone(), None);
            stopping.enqueue_for_manager(
                queue,
                PublicCall {
                    request_id,
                    parent,
                    plugin,
                    action,
                    input,
                },
            );
            return Ok(());
        }
        _ => return Err(invalid("应答顺序、错误命名空间或取消确认无效")),
    };
    let terminal = !next.active();
    let code = match &next {
        ExecutionState::Succeeded(_) => "succeeded",
        ExecutionState::Failed { code, .. } => code.as_str(),
        ExecutionState::Cancelled | ExecutionState::InteractionDismissed => "cancelled",
        _ => "running",
    };
    host_log(format_args!(
        "event=execution_state runtime_id={} execution_id={id} state={code}",
        identity.runtime_id
    ));
    let dismissed = matches!(next, ExecutionState::InteractionDismissed);
    record_state(state, stopping, &id, next)?;
    // A blocked shortcut is acknowledged as cancelled, so the ordinary failure
    // channel will not explain it. Only use a verified, local input receipt.
    if dismissed
        && !call.cancelling
        && call.interaction.script_chord.is_some()
        && let Some(Message::ForegroundChordResult { status, step, .. }) =
            &call.interaction.chord_reply
        && status == "cancelled"
    {
        crate::library_ui::report_blocked_chord(&identity.plugin_id, &id, step);
    }
    if terminal {
        pending.remove(&id);
        completed.insert(id, &identity.runtime_id);
    }
    Ok(())
}

pub(super) fn drive(
    package: &RuntimePackage,
    identity: &Instance,
    pipe: &Server,
    mut child_exited: impl FnMut() -> io::Result<bool>,
    requests: &Receiver<Invocation>,
    state: &Shared,
    stopping: &StopSignal,
    features: &[String],
) -> io::Result<()> {
    let manifest = &package.manifest;
    let _peer = if identity.probe_from.is_none()
        && manifest
            .optional_features
            .iter()
            .chain(&manifest.required_features)
            .any(|f| f == lesportal_protocol::FOREGROUND_HANDOFF)
        && let SessionPhase::Ready { pid } = state.lock().unwrap().phase
    {
        crate::desktop::foreground::Peer::register(&manifest.plugin_id, pid, features)
    } else {
        None
    };
    let stop = &stopping.requested;
    let controlled =
        identity.probe_from.is_none() && features.iter().any(|f| f == "runtime.control");
    let clipboard = controlled
        && identity.plugin_id == crate::catalog::CLIPBOARD_PLUGIN
        && manifest
            .required_features
            .iter()
            .any(|f| f == lesportal_protocol::clipboard::FEATURE)
        && features
            .iter()
            .any(|f| f == lesportal_protocol::clipboard::FEATURE);
    let clipboard_privacy =
        clipboard && lesportal_protocol::clipboard::privacy_negotiated(manifest, features);
    let selection_guard =
        clipboard && lesportal_protocol::clipboard::selection_negotiated(manifest, features);
    let history = (identity.probe_from.is_none()
        && identity.plugin_id == crate::catalog::CLIPBOARD_PLUGIN)
        .then(|| {
            crate::desktop::copy_history::Peer::register(identity.generation, selection_guard)
        });
    let sent = |message| {
        write_frame(
            &mut pipe.until(Instant::now() + ACK, stop),
            &identity.frame(message),
        )
    };
    let mut queue = VecDeque::<Invocation>::new();
    let mut pending = BTreeMap::<String, InFlight>::new();
    let mut completed = CompletedCalls::default();
    let mut sequence = 0_u64;
    let mut last_pong = 0;
    let mut ping_at = Instant::now();
    let mut previous = Instant::now();
    let mut background = false;
    let mut ai_request_ids = std::collections::BTreeSet::<String>::new();
    let mut recent_ai_ids = std::collections::BTreeSet::<String>::new();
    let mut ai_expiry = VecDeque::<(Instant, String)>::new();
    let handles_ai = features.iter().any(|f| f == AI_CAPABILITY);
    // Ignore replayed recent run requests within this negotiated session.
    let mut recent_script_runs = VecDeque::<String>::new();
    let mut final_lookup_deadline = None;
    let mut write_drain = None;
    // Submission checks this snapshot under the same lock both before and after persistence.
    // Leave the read side running for terminal replies to previously dispatched calls.
    let write_failed = |result: io::Result<()>, drain: &mut Option<(Instant, io::Error)>| {
        let Err(error) = result else { return false };
        let mut snapshot = state.lock().unwrap();
        snapshot.write_closed = true;
        snapshot.health =
            Some("IPC_WRITE_CLOSED · 写入通道已关闭，正在接收已派发任务的回执".into());
        snapshot.revision += 1;
        *drain = Some((Instant::now() + ACK, error));
        true
    };
    'drive: while !stop.load(Ordering::Acquire) {
        let now = Instant::now();
        while ai_expiry
            .front()
            .is_some_and(|(deadline, _)| *deadline <= now)
        {
            let (_, id) = ai_expiry.pop_front().unwrap();
            recent_ai_ids.remove(&id);
        }
        if now.duration_since(previous) > Duration::from_secs(15) {
            last_pong = sequence;
            ping_at = now;
        }
        previous = now;
        if write_drain.is_none() {
            completed.advance(&identity.runtime_id, |diagnostic| {
                let mut queue = stopping.diagnostics.lock().unwrap();
                if queue.len() < 64 {
                    queue.push_back(diagnostic);
                }
            })?;
        }
        let mut frames = 0;
        while frames < FRAMES_PER_TURN && now.elapsed() < POLL && !stop.load(Ordering::Acquire) {
            // This thread is the only producer. Reserve one slot before reading
            // a frame, so even a control request can be delivered without loss.
            // While waiting for the manager, keep sending replies and cancellations.
            if handles_ai
                && write_drain.is_none()
                && stopping.ai_requests.lock().unwrap().len() >= 128
            {
                break;
            }
            let deadline = write_drain
                .as_ref()
                .map_or_else(|| Instant::now() + ACK, |(at, _)| *at);
            if Instant::now() >= deadline {
                break;
            }
            match pipe.has_data() {
                Ok(true) => {}
                Ok(false) => break,
                Err(error) if error.kind() == io::ErrorKind::BrokenPipe && child_exited()? => {
                    break;
                }
                Err(error) => return Err(error),
            }
            frames += 1;
            let readable_at = Instant::now();
            for call in pending.values_mut().filter(|call| !call.accepted) {
                call.timing.readable(call.written_at, readable_at);
            }
            let frame = identity.receive(pipe, deadline, stop)?;
            if write_drain.is_some() {
                // Only finish invocations whose complete frames were written. Never
                // enqueue new peer requests once their answers can no longer be sent.
                let id = match &frame {
                    Message::Accepted { execution_id }
                    | Message::Result { execution_id, .. }
                    | Message::Error { execution_id, .. }
                    | Message::Cancelled { execution_id } => execution_id,
                    _ => continue,
                };
                if !pending.contains_key(id) {
                    continue;
                }
            }
            match frame {
                Message::ClipboardSelectionReady { request_id } if selection_guard => {
                    if let Some(peer) = &history {
                        peer.ready(request_id);
                    }
                }
                Message::ClipboardSettingsResult { request_id, result } if clipboard => {
                    stopping.clipboard_result(request_id, result, clipboard_privacy);
                }
                message @ (Message::ScriptIconData { .. } | Message::ScriptIconNext) => {
                    if identity.plugin_id != lesportal_protocol::SCRIPT_PLUGIN
                        || identity.probe_from.is_some()
                        || !manifest.supports_script_icons()
                        || !features
                            .iter()
                            .any(|f| f == lesportal_protocol::SCRIPT_ICONS)
                    {
                        return Err(invalid("脚本图标会话未经协商"));
                    }
                    // Finish a stream even while an upgrade is waiting for exit.
                    // Rollback can reuse this session. The catalog gate below still
                    // rejects writes during draining and discards their staged data.
                    super::script_icons::receive(
                        stopping,
                        message,
                        manifest.supports_script_icon_style(),
                    )?;
                }
                message @ (Message::ScriptEditorData { .. }
                | Message::ScriptEditorNext { .. }
                | Message::ScriptEditorUnavailable { .. }
                | Message::ScriptEditorSavedRun { .. }) => {
                    if identity.plugin_id != lesportal_protocol::SCRIPT_PLUGIN
                        || identity.probe_from.is_some()
                        || !features
                            .iter()
                            .any(|f| f == lesportal_protocol::script_editor::FEATURE)
                        || !manifest
                            .requested_permissions
                            .iter()
                            .any(|p| p == lesportal_protocol::SCRIPT_CATALOG)
                    {
                        return Err(invalid("脚本设置会话未经协商"));
                    }
                    if (!identity.standby || stopping.published.load(Ordering::Acquire))
                        && !stopping.app_draining.load(Ordering::Acquire)
                        && !stopping.wait_for_exit.load(Ordering::Acquire)
                    {
                        super::script_editor::receive(stopping, message)?;
                    }
                }
                message
                @ (Message::ScriptCatalogSync { .. } | Message::ScriptRunRequest { .. }) => {
                    use lesportal_protocol::{SCRIPT_CATALOG, SCRIPT_MANAGE, SCRIPT_PLUGIN};
                    let (request_id, valid, management) = match &message {
                        Message::ScriptCatalogSync { request_id, items } => (
                            request_id,
                            items.len() <= lesportal_protocol::MAX_SCRIPT_ITEMS
                                && (items.iter().all(|item| item.chord.is_none())
                                    || (manifest.supports_script_chords()
                                        && features
                                            .iter()
                                            .any(|f| f == lesportal_protocol::SCRIPT_CHORD))),
                            None,
                        ),
                        Message::ScriptRunRequest {
                            request_id,
                            management_execution_id,
                            script_id,
                            revision,
                        } => (
                            request_id,
                            script_id.len() == 36 && *revision > 0,
                            Some(management_execution_id),
                        ),
                        _ => unreachable!(),
                    };
                    let allowed = identity.plugin_id == SCRIPT_PLUGIN
                        && identity.probe_from.is_none()
                        && (!identity.standby || stopping.published.load(Ordering::Acquire))
                        && !stopping.app_draining.load(Ordering::Acquire)
                        && !stopping.wait_for_exit.load(Ordering::Acquire)
                        && features.iter().any(|f| f == SCRIPT_CATALOG)
                        && manifest
                            .requested_permissions
                            .iter()
                            .any(|p| p == SCRIPT_CATALOG);
                    let error = if !allowed
                        || management.is_some_and(|id| {
                            !pending.get(id).is_some_and(|p| {
                                p.accepted && !p.cancelling && p.action == SCRIPT_MANAGE
                            })
                        }) {
                        Some("PERMISSION_DENIED")
                    } else if !valid
                        || request_id.is_empty()
                        || request_id.len() > 128
                        || !request_id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                    {
                        Some("INPUT_INVALID")
                    } else if management.is_some() && recent_script_runs.contains(request_id) {
                        Some("DUPLICATE_REQUEST")
                    } else if stopping.script_requests.lock().unwrap().len() >= 8 {
                        Some("QUEUE_FULL")
                    } else {
                        None
                    };
                    if let Some(code) = error {
                        if matches!(message, Message::ScriptCatalogSync { .. }) {
                            super::script_icons::discard(stopping, request_id);
                        }
                        if write_failed(
                            sent(Message::ScriptHostResult {
                                request_id: request_id.chars().take(128).collect(),
                                status: "failed".into(),
                                execution_id: None,
                                error: Some(code.into()),
                            }),
                            &mut write_drain,
                        ) {
                            continue 'drive;
                        }
                    } else {
                        if management.is_some() {
                            recent_script_runs.push_back(request_id.clone());
                            if recent_script_runs.len() > 1024 {
                                recent_script_runs.pop_front();
                            }
                        }
                        stopping
                            .enqueue_for_manager(stopping.script_requests.lock().unwrap(), message);
                    }
                }
                message @ (Message::AiChatStart { .. } | Message::AiChatCancel { .. }) => {
                    let declared = handles_ai
                        && identity.probe_from.is_none()
                        && (!identity.standby || stopping.published.load(Ordering::Acquire))
                        && manifest
                            .requested_permissions
                            .iter()
                            .any(|p| p == AI_CAPABILITY);
                    match &message {
                        Message::AiChatStart {
                            request_id,
                            parent,
                            stream,
                            ..
                        } => {
                            let accepted = match parent {
                                Some(id) => {
                                    pending.get(id).is_some_and(|p| p.accepted && !p.cancelling)
                                }
                                None => {
                                    background
                                        && stopping.desired_background.load(Ordering::Acquire)
                                }
                            };
                            let error = if !declared
                                || !accepted
                                || (*stream && !features.iter().any(|f| f == AI_STREAM))
                            {
                                Some("AI_PERMISSION_DENIED")
                            } else if request_id.is_empty()
                                || request_id.len() > 128
                                || !request_id
                                    .bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
                            {
                                Some("INPUT_INVALID")
                            } else if ai_request_ids.contains(request_id) {
                                continue;
                            } else if recent_ai_ids.contains(request_id) {
                                Some("RESULT_ALREADY_DELIVERED")
                            } else if ai_request_ids.len() >= 64
                                || ai_request_ids.len() + recent_ai_ids.len() >= 8192
                            {
                                Some("QUEUE_FULL")
                            } else {
                                None
                            };
                            if let Some(code) = error {
                                let trace = parent
                                    .as_ref()
                                    .filter(|id| pending.contains_key(*id))
                                    .cloned()
                                    .unwrap_or_else(|| Uuid::new_v4().to_string());
                                host_log(format_args!(
                                    "event=ai_request_failed plugin_id={} execution_id={trace} step=ipc_admission code={code}",
                                    identity.plugin_id
                                ));
                                if write_failed(
                                    sent(Message::AiChatResult {
                                        request_id: request_id.clone(),
                                        child: Some(trace),
                                        output: None,
                                        error: Some(code.into()),
                                    }),
                                    &mut write_drain,
                                ) {
                                    continue 'drive;
                                }
                                continue;
                            }
                            ai_request_ids.insert(request_id.clone());
                        }
                        Message::AiChatCancel { request_id } => {
                            if !declared || !ai_request_ids.contains(request_id) {
                                continue;
                            }
                        }
                        _ => unreachable!(),
                    }
                    stopping.enqueue_for_manager(stopping.ai_requests.lock().unwrap(), message);
                }
                Message::Diagnostic {
                    level,
                    code,
                    execution_id,
                } if identity.probe_from.is_none()
                    && features.iter().any(|f| f == "diagnostics.events")
                    && matches!(level.as_str(), "info" | "warn" | "error")
                    && (1..=32).contains(&code.len())
                    && code
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_') =>
                {
                    let known = if let Some(id) = &execution_id {
                        let recorded = state.lock().unwrap().executions.iter().any(|e| &e.id == id);
                        recorded
                            || match completed.check(
                                id,
                                Check::Diagnostic(level.clone(), code.clone()),
                                &identity.runtime_id,
                            ) {
                                Some(true) => true,
                                Some(false) => return Err(invalid("诊断未绑定到本运行代的执行")),
                                None => false,
                            }
                    } else {
                        true
                    };
                    if known {
                        let mut queue = stopping.diagnostics.lock().unwrap();
                        if queue.len() < 64 {
                            queue.push_back((level, code, execution_id));
                        }
                    }
                }
                Message::QueryCapability {
                    request_id,
                    capability_id,
                } if identity.probe_from.is_none()
                    && features.iter().any(|s| s == "capability.query")
                    && request_id.len() <= 128
                    && capability_id.len() <= 128 =>
                {
                    let requests = stopping.capability_queries.lock().unwrap();
                    if requests.len() >= 32 {
                        return Err(invalid("能力查询超过队列容量"));
                    }
                    stopping.enqueue_for_manager(requests, (request_id, capability_id));
                }
                Message::ReadSecret { request_id, key }
                    if request_id.len() <= 128 && key.len() <= 128 =>
                {
                    // The peer may already have sent other buffered terminal frames.
                    if child_exited()? {
                        continue;
                    }
                    let allowed = identity.probe_from.is_none()
                        && (!stopping.app_draining.load(Ordering::Acquire) || !pending.is_empty())
                        && !stopping.wait_for_exit.load(Ordering::Acquire)
                        && !stopping.requested.load(Ordering::Acquire)
                        && (!identity.standby || stopping.published.load(Ordering::Acquire))
                        && features.iter().any(|f| f == "settings.secret.read")
                        && manifest
                            .requested_permissions
                            .iter()
                            .any(|p| p == "settings.secret.read");
                    let reply = sent(Message::SecretRead {
                        request_id,
                        value: if allowed {
                            package.read_secret(&key)
                        } else {
                            None
                        },
                    });
                    if write_failed(reply, &mut write_drain) {
                        continue 'drive;
                    }
                }
                Message::Pong { sequence: n } if controlled && n <= sequence => {
                    last_pong = last_pong.max(n)
                }
                Message::BackgroundState { enabled } if controlled => {
                    let mut s = state.lock().unwrap();
                    if s.background != enabled {
                        s.background = enabled;
                        s.revision += 1;
                    }
                }
                other => receive(
                    other,
                    &mut pending,
                    &mut completed,
                    identity,
                    manifest,
                    features,
                    state,
                    stopping,
                )?,
            }
        }
        if let Some((deadline, error)) = write_drain.take() {
            if pending.is_empty() || Instant::now() >= deadline {
                return Err(error);
            }
            // Check exit before peeking: a child can write its final result just before exiting.
            let exited = child_exited()?;
            match pipe.has_data() {
                Ok(true) => {}
                Ok(false) if !exited => {
                    thread::sleep(POLL.min(deadline.saturating_duration_since(Instant::now())));
                }
                _ => return Err(error),
            }
            write_drain = Some((deadline, error));
            continue;
        }
        if child_exited()? {
            let buffered = pipe.has_data().unwrap_or(false);
            if buffered {
                // The manager can still be backpressuring a full AI inbox.
                if frames == 0 {
                    thread::park_timeout(POLL);
                }
                continue;
            }
            if completed.has_checks() {
                let deadline = final_lookup_deadline.get_or_insert_with(|| Instant::now() + ACK);
                if Instant::now() >= *deadline {
                    // All IPC frames are drained; an unavailable history worker
                    // cannot invalidate terminal results accepted from the peer.
                    host_log(format_args!(
                        "event=receipt_lookup_abandoned_after_exit runtime_id={}",
                        identity.runtime_id
                    ));
                    return Ok(());
                }
                thread::sleep(POLL);
                continue;
            }
            return Ok(());
        }
        let desired = stopping.desired_background.load(Ordering::Acquire);
        if controlled
            && desired != background
            && (!desired || history.as_ref().is_none_or(|peer| peer.can_listen()))
        {
            if write_failed(
                sent(Message::SetBackground { enabled: desired }),
                &mut write_drain,
            ) {
                continue;
            }
            background = desired;
        }
        if let Some(request) = history.as_ref().and_then(|peer| peer.next())
            && write_failed(sent(request), &mut write_drain)
        {
            continue;
        }
        if clipboard
            && let Some(request) = stopping.clipboard_request(background, clipboard_privacy)
            && write_failed(sent(request), &mut write_drain)
        {
            continue;
        }
        if controlled && ping_at.elapsed() >= Duration::from_secs(5) {
            sequence += 1;
            if write_failed(sent(Message::Ping { sequence }), &mut write_drain) {
                continue;
            }
            ping_at = Instant::now();
        }
        let warning = if controlled && sequence - last_pong >= 3 {
            Some("RUNTIME_UNRESPONSIVE · 连续三次心跳未确认，进程和业务结果仍待核实".into())
        } else if pending
            .values()
            .any(|p| !p.accepted && p.written_at.elapsed() >= ACK)
        {
            Some("REQUEST_TIMEOUT · 插件尚未确认接受，等待当前执行的证据".into())
        } else if pending
            .values()
            .any(|p| p.action == "open-window" && p.written_at.elapsed() >= Duration::from_secs(10))
        {
            Some("WINDOW_OPEN_TIMEOUT · 等待窗口创建结果".into())
        } else if completed.degraded() {
            Some("RECEIPT_HISTORY_DEGRADED · 完成记录暂不完整，无法核实的旧回执将被忽略".into())
        } else {
            None
        };
        set_health(state, warning);
        for (id, call) in &mut pending {
            if call
                .interaction
                .foreground
                .as_ref()
                .is_some_and(|f| f.status().is_none())
            {
                let policy = stopping.risk.lock().unwrap();
                let block = call
                    .cancelling
                    .then_some("cancel_requested")
                    .or_else(|| call.interaction.foreground_block(stopping, &policy))
                    .or_else(|| {
                        (state_of(state, id) == Some(ExecutionState::CancelRequested))
                            .then_some("cancel_requested")
                    });
                let handoff = call.interaction.foreground.as_mut().unwrap();
                if let Some(reason) = block {
                    handoff.closing(reason);
                }
                if let Some(reply) = handoff.poll(block.is_some()) {
                    if handoff.status().is_some_and(|s| s != "activated") {
                        call.interaction.lease.take();
                    }
                    stopping.reply_local(reply);
                }
            }
            if (call.interaction.used || call.interaction.paste_panel)
                && !call.cancelling
                && !call.interaction.admitted(stopping)
            {
                // A revoked grant or a draining plugin must relinquish the wheel
                // immediately. The execution still awaits its real terminal receipt.
                call.interaction.lease.take();
                let mut snapshot = state.lock().unwrap();
                if let Some(e) = snapshot.executions.iter_mut().find(|e| e.id == *id)
                    && e.state == ExecutionState::Running
                {
                    e.request_cancellation(stopping);
                    snapshot.revision += 1;
                }
            }
            if !call.cancelling && state_of(state, id) == Some(ExecutionState::CancelRequested) {
                call.interaction.lease.take();
                if write_failed(
                    sent(Message::Cancel {
                        execution_id: id.clone(),
                    }),
                    &mut write_drain,
                ) {
                    continue 'drive;
                }
                call.cancelling = true;
            }
            if let Some(mut result) = call
                .interaction
                .lease
                .as_mut()
                .and_then(|lease| lease.poll(id))
            {
                let risk = stopping.risk.lock().unwrap();
                if !call
                    .interaction
                    .risk
                    .is_some_and(|receipt| risk.valid(receipt))
                {
                    result = Err("INTERACTION_DENIED");
                }
                if result.is_ok() {
                    // Ready.pid comes from the Child whose identity was verified
                    // against the named-pipe client; the peer never supplies this PID.
                    let phase = state.lock().unwrap().phase.clone();
                    if let SessionPhase::Ready { pid } = phase
                        && !child_exited()?
                        && !stopping.wait_for_exit.load(Ordering::Acquire)
                        && !stopping.requested.load(Ordering::Acquire)
                    {
                        // A background Host may lack foreground rights. Leave the
                        // visible plugin surface usable by an explicit user click.
                        if let Some(handoff) = &mut call.interaction.foreground {
                            handoff.capture_cleared();
                        } else {
                            unsafe {
                                windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(pid)
                            };
                        }
                    } else {
                        result = Err("INTERACTION_UNAVAILABLE");
                    }
                }
                if result.is_err() {
                    call.interaction.lease.take();
                }
                if write_failed(sent(interaction_reply(id, result)), &mut write_drain) {
                    continue 'drive;
                }
            }
        }
        let replies = TransferQueue::take(&stopping.public_replies, Stage::ManagerToSession);
        for mut reply in replies {
            if let Message::AiChatResult {
                request_id,
                output,
                error,
                ..
            } = &mut reply
            {
                if ai_request_ids.remove(request_id) {
                    recent_ai_ids.insert(request_id.clone());
                    ai_expiry.push_back((
                        Instant::now() + Duration::from_secs(300),
                        request_id.clone(),
                    ));
                }
                if output.as_ref().is_some_and(|v| {
                    serde_json::to_vec(v).map_or(true, |b| {
                        b.len() > lesportal_protocol::MAX_FRAME_BYTES - 1024
                    })
                }) {
                    *output = None;
                    *error = Some("AI_RESPONSE_TOO_LARGE".into());
                }
            }
            // Cancellation or revocation can win after Ready was read but before this write.
            if let Message::ForegroundProceed { execution_id, .. } = &reply {
                let Some(call) = pending.get(execution_id) else {
                    continue;
                };
                let risk = stopping.risk.lock().unwrap();
                let allowed = !call.cancelling
                    && call
                        .interaction
                        .foreground
                        .as_ref()
                        .is_some_and(|f| f.status().is_none())
                    && call.interaction.foreground_allowed(stopping, &risk)
                    && state_of(state, execution_id) == Some(ExecutionState::Running);
                if allowed && write_failed(sent(reply), &mut write_drain) {
                    continue 'drive;
                }
                continue;
            }
            if let Message::PublicResult {
                request_id,
                parent,
                output,
                error,
                child,
            } = &mut reply
            {
                // The parent can finish between manager handoff and this write.
                let Some(call) = pending.get_mut(parent) else {
                    continue;
                };
                if output.as_ref().is_some_and(|v| {
                    serde_json::to_vec(v).map_or(true, |b| {
                        b.len() > lesportal_protocol::MAX_FRAME_BYTES - 1024
                    })
                }) {
                    *output = None;
                    *error = Some("RESULT_UNAVAILABLE".into());
                }
                if let Some(slot) = call.child_requests.get_mut(request_id)
                    && slot.is_none()
                {
                    *slot = Some(Message::PublicResult {
                        request_id: request_id.clone(),
                        parent: parent.clone(),
                        child: child.clone(),
                        output: None,
                        error: error
                            .clone()
                            .or_else(|| Some("RESULT_ALREADY_DELIVERED".into())),
                    });
                }
            }
            if write_failed(sent(reply), &mut write_drain) {
                continue 'drive;
            }
        }
        let expired: Vec<_> = pending
            .iter()
            .filter_map(|(id, call)| {
                let terminal = call
                    .interaction
                    .foreground
                    .as_ref()?
                    .unacknowledged_failure()?;
                Some((id.clone(), terminal))
            })
            .collect();
        for (id, terminal) in expired {
            host_log(format_args!(
                "event=foreground_cleanup_timeout runtime_id={} execution_id={id}",
                identity.runtime_id
            ));
            record_state(state, stopping, &id, terminal)?;
            pending.remove(&id);
            completed.insert(id, &identity.runtime_id);
        }
        queue.extend(requests.try_iter());
        if !queue.is_empty() {
            let snapshot = state.lock().unwrap();
            queue.retain(|request| {
                let queued = snapshot
                    .executions
                    .iter()
                    .any(|e| e.id == request.id && e.state == ExecutionState::Queued);
                if !queued && let Some(launch) = &request.foreground {
                    launch.removed_from_queue(
                        snapshot
                            .executions
                            .iter()
                            .find(|e| e.id == request.id)
                            .map(|e| &e.state),
                    );
                }
                queued
            });
        }
        let dispatchable = if completed.saturated() {
            0
        } else {
            queue.len()
        };
        // Leave blocked requests in place so yielding cannot reorder them.
        // Allow one ready invocation even if the read side spent this turn's budget.
        let mut skipped = 0;
        let mut written = 0;
        for _ in 0..dispatchable {
            if stop.load(Ordering::Acquire)
                || written >= FRAMES_PER_TURN
                || (written > 0 && now.elapsed() >= POLL)
            {
                break;
            }
            let request = &queue[skipped];
            let mut count = 0usize;
            let mut limit = request.limit;
            for running in pending
                .values()
                .filter(|p| manifest.runtime.is_none() || p.action == request.action_id)
            {
                count += 1;
                limit = limit.min(running.limit);
            }
            if count >= limit {
                skipped += 1;
                continue;
            }
            let request = queue.remove(skipped).unwrap();
            {
                let mut snapshot = state.lock().unwrap();
                let Some(e) = snapshot.executions.iter_mut().find(|e| e.id == request.id) else {
                    if let Some(launch) = &request.foreground {
                        launch.removed_from_queue(None);
                    }
                    continue;
                };
                if e.state != ExecutionState::Queued {
                    if let Some(launch) = &request.foreground {
                        launch.removed_from_queue(Some(&e.state));
                    }
                    continue;
                }
                e.state = ExecutionState::Pending;
                snapshot.revision += 1;
            }
            request.timing.dispatching();
            let dispatching = Instant::now();
            let id = request.id;
            let action = request.action_id;
            let chord = if let Some(grant) = &request.origin.script_chord {
                if action != lesportal_protocol::SCRIPT_RUN
                    || !manifest.supports_script_chords()
                    || !features
                        .iter()
                        .any(|f| f == lesportal_protocol::SCRIPT_CHORD)
                    || !features
                        .iter()
                        .any(|f| f == lesportal_protocol::FOREGROUND_CHORD)
                    || request.risk.is_none()
                {
                    record_state(
                        state,
                        stopping,
                        &id,
                        ExecutionState::platform_error(
                            "SCRIPT_CHORD_UNSUPPORTED",
                            "脚本插件没有本次发送快捷键所需的授权",
                        ),
                    )?;
                    continue;
                }
                Some(grant.chord)
            } else if identity.plugin_id == lesportal_protocol::SCRIPT_PLUGIN
                && action == lesportal_protocol::SCRIPT_RUN
            {
                None
            } else {
                manifest.foreground_chord(&action).map(Into::into)
            };
            let mut launch = request.foreground;
            if let Some(source) = &mut launch
                && let Some(status) = source.interruption()
            {
                source.finish("queue", status, None);
                let end = if status == "cancelled" {
                    ExecutionState::InteractionDismissed
                } else {
                    ExecutionState::platform_error(
                        "WINDOW_NOT_FOREGROUND",
                        "无法核实调用来源，请重新呼出",
                    )
                };
                record_state(state, stopping, &id, end)?;
                continue;
            }
            let mut foreground = launch.and_then(|mut launch| {
                let phase = state.lock().unwrap().phase.clone();
                if let SessionPhase::Ready { pid } = phase
                    && features
                        .iter()
                        .any(|f| f == lesportal_protocol::FOREGROUND_HANDOFF)
                    && let Some(binding) = manifest.foreground_window(&action)
                {
                    Some(foreground::Handoff::new(launch, binding, pid))
                } else {
                    launch.finish("negotiate", "legacy", None);
                    None
                }
            });
            if foreground
                .as_mut()
                .is_some_and(foreground::Handoff::pregrant_failed)
            {
                record_state(
                    state,
                    stopping,
                    &id,
                    ExecutionState::platform_error(
                        "WINDOW_NOT_FOREGROUND",
                        "窗口未能取得前台，请重新呼出",
                    ),
                )?;
                continue;
            }
            let msg = if foreground.is_some() {
                Message::ForegroundInvoke {
                    execution_id: id.clone(),
                    action_id: action.clone(),
                    parameters: request.input,
                }
            } else {
                Message::Invoke {
                    execution_id: id.clone(),
                    action_id: action.clone(),
                    parameters: request.input,
                }
            };
            let mut bytes = Vec::new();
            if write_frame(&mut bytes, &identity.frame(msg)).is_err() {
                record_state(
                    state,
                    stopping,
                    &id,
                    ExecutionState::platform_error("INPUT_INVALID", "参数超过 IPC 帧容量"),
                )?;
                continue;
            }
            // A committed revocation and the bounded IPC send share this admission boundary.
            let risk_guard = (request.risk.is_some() || request.origin.policy_bound)
                .then(|| stopping.risk.lock().unwrap());
            if request.origin.policy_bound
                && state_of(state, &id) == Some(ExecutionState::CancelRequested)
            {
                record_state(state, stopping, &id, ExecutionState::Cancelled)?;
                continue;
            }
            if let (Some(receipt), Some(risk)) = (request.risk, risk_guard.as_ref())
                && !risk.valid(receipt)
            {
                record_state(
                    state,
                    stopping,
                    &id,
                    ExecutionState::platform_error(
                        "RISK_REVOKED",
                        "排队期间高风险授权已撤销，请重新发起。",
                    ),
                )?;
                continue;
            }
            host_log(format_args!(
                "event=action_invoke runtime_id={} execution_id={id} action_id={action}",
                identity.runtime_id
            ));
            let paste_panel = request.risk.is_some()
                && features.iter().any(|f| f == "clipboard.paste")
                && find_action(&manifest.actions, &action)
                    .is_some_and(|a| manifest.permits_clipboard_paste(a));
            if paste_panel
                && foreground.is_none()
                && let SessionPhase::Ready { pid } = state.lock().unwrap().phase
            {
                // Transfer the foreground-launch privilege to this specific user-invoked panel.
                unsafe {
                    windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(pid)
                };
            }
            let sent = pipe.until(Instant::now() + ACK, stop).write_all(&bytes);
            drop(risk_guard);
            if write_failed(sent, &mut write_drain) {
                record_state(
                    state,
                    stopping,
                    &id,
                    ExecutionState::platform_error("ACTION_UNAVAILABLE", "动作帧未完整写入管道"),
                )?;
                continue 'drive;
            }
            let written_at = Instant::now();
            written += 1;
            request
                .timing
                .written(written_at.duration_since(dispatching));
            pending.insert(
                id,
                InFlight {
                    timing: request.timing,
                    written_at,
                    interaction: Interaction {
                        foreground,
                        origin: request.origin.surface,
                        paste: request.origin.paste,
                        foreground_target: request.origin.foreground_target,
                        chord,
                        script_chord: request.origin.script_chord,
                        paste_panel,
                        risk: request.risk,
                        ..Default::default()
                    },
                    action,
                    limit: request.limit,
                    accepted: false,
                    cancelling: false,
                    child_requests: BTreeMap::new(),
                },
            );
        }
        // Recheck the pipe once immediately after sending. The pipe itself cannot
        // unpark this thread, so retain a bounded fallback for late replies.
        if frames == 0 && written == 0 && !stop.load(Ordering::Acquire) {
            let awaiting_ack = pending
                .values()
                .any(|call| !call.accepted && !call.cancelling && call.written_at.elapsed() < POLL);
            for call in pending
                .values_mut()
                .filter(|call| !call.accepted && !call.cancelling)
            {
                call.timing.waiting(awaiting_ack);
            }
            thread::park_timeout(if awaiting_ack { ACK_POLL } else { POLL });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ai_interleaved_streams_preserve_text_order_across_control_messages() {
        fn enqueue(queue: &mut VecDeque<Message>, id: usize, text: String) {
            let request_id = id.to_string();
            if !merge_ai_delta(queue, &request_id, &text) {
                queue.push_back(Message::AiChatDelta { request_id, text });
            }
        }
        let mut queue = VecDeque::new();
        for part in 0..64 {
            for id in 0..8 {
                enqueue(&mut queue, id, format!("{part},"));
            }
        }
        assert_eq!(queue.len(), 8);
        let expected = (0..64).map(|i| format!("{i},")).collect::<String>();
        for (i, msg) in queue.iter().enumerate() {
            assert!(matches!(msg, Message::AiChatDelta { request_id, text }
                if request_id == &i.to_string() && text == &expected));
        }
        queue.push_back(Message::AiChatResult {
            request_id: "1".into(),
            child: None,
            output: None,
            error: Some("AI_CANCELLED".into()),
        });
        enqueue(&mut queue, 0, "after".into());
        assert!(matches!(queue.back(), Some(Message::AiChatDelta { text, .. }) if text == "after"));
        enqueue(&mut queue, 0, "x".repeat(128 * 1024));
        enqueue(&mut queue, 0, "last".into());
        assert_eq!(queue.len(), 12);
        assert!(matches!(queue.back(), Some(Message::AiChatDelta { text, .. }) if text == "last"));
    }

    #[test]
    fn replayed_paste_receipt_does_not_issue_another_notification() {
        let identity = Instance {
            probe_from: None,
            standby: false,
            plugin_id: "fixture".into(),
            runtime_id: "fixture-runtime".into(),
            generation: 1,
        };
        let state = Arc::new(Mutex::new(SessionSnapshot::starting(&identity)));
        let stopping = StopSignal::default();
        let mut interaction = Interaction {
            paste_panel: true,
            risk: Some(stopping.risk.lock().unwrap().receipt(false)),
            ..Default::default()
        };
        // A session without a ready peer takes the pure copy-only fallback, with
        // no native window or clipboard access. Replaying it must be idempotent.
        for _ in 0..2 {
            let reply =
                interaction.paste_once("first", 0, 0, &state, &stopping, &identity.runtime_id);
            assert!(
                matches!(reply, Message::ClipboardPasteResult { status, .. } if status == "targetUnavailable")
            );
        }
        assert_eq!(state.lock().unwrap().paste_notices.len(), 1);
    }

    #[test]
    fn optional_public_invocation_requires_successful_feature_negotiation() {
        let mut raw: Value = serde_json::from_slice(include_bytes!(
            "../../../../examples/process-plugin/package-runtime-a/manifest.json"
        ))
        .unwrap();
        let name = "publicAction.invoke";
        raw["requiredFeatures"]
            .as_array_mut()
            .unwrap()
            .retain(|f| f != name);
        raw["optionalFeatures"]
            .as_array_mut()
            .unwrap()
            .push(name.into());
        let manifest = Manifest::parse(&serde_json::to_vec(&raw).unwrap()).unwrap();
        let identity = Instance {
            probe_from: None,
            standby: false,
            plugin_id: manifest.plugin_id.clone(),
            runtime_id: Uuid::new_v4().to_string(),
            generation: 1,
        };
        let state = Arc::new(Mutex::new(SessionSnapshot::starting(&identity)));
        let stopping = StopSignal::default();
        let mut completed = CompletedCalls::default();
        let mut pending = BTreeMap::from([(
            "parent".into(),
            InFlight {
                interaction: Interaction::default(),
                action: "relay".into(),
                limit: 1,
                timing: CallTiming::default(),
                written_at: Instant::now(),
                accepted: true,
                cancelling: false,
                child_requests: BTreeMap::new(),
            },
        )]);
        let send = |request: &str| Message::PublicInvoke {
            request_id: request.into(),
            parent: "parent".into(),
            plugin: "org.lesportal.runtime-b".into(),
            action: "relay".into(),
            input: serde_json::json!({}),
        };
        assert!(
            receive(
                send("unavailable"),
                &mut pending,
                &mut completed,
                &identity,
                &manifest,
                &[],
                &state,
                &stopping
            )
            .is_err()
        );
        assert!(stopping.public_calls.lock().unwrap().is_empty());
        let negotiated = [name.into()];
        receive(
            send("optional"),
            &mut pending,
            &mut completed,
            &identity,
            &manifest,
            &negotiated,
            &state,
            &stopping,
        )
        .unwrap();
        let queue = stopping.public_calls.lock().unwrap();
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].request_id, "optional");
    }
}
