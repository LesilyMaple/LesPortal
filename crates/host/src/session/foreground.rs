use super::{ACK, ExecutionState, HANDSHAKE, host_log};
use crate::{
    desktop::foreground::{Focus, SHELL_SELECTION, Source},
    performance::foreground_event,
};
use lesportal_protocol::{ForegroundMode, ForegroundWindow, Message};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_ACCESS_DENIED, GetLastError, HWND},
    UI::WindowsAndMessaging::{
        GA_ROOT, GetAncestor, GetPropW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
        RemovePropW, SetPropW,
    },
};

/// The UI must be released even if a queued call, a pipe, or the child goes away before Ready.
pub(super) struct Launch {
    source: Arc<Source>,
    execution: String,
    started: Instant,
    finished: bool,
}

impl Launch {
    pub(super) fn new(source: Arc<Source>, execution: &str) -> Self {
        source.trace(|t| t.phase = "queue");
        Self {
            source,
            execution: execution.to_owned(),
            started: Instant::now(),
            finished: false,
        }
    }

    fn log(&self, stage: &str, status: &str, code: Option<u32>) {
        host_log(format_args!(
            "event=foreground_handoff entry={} execution_id={} stage={stage} status={status} system_code={code:?} elapsed_ms={}",
            self.source.entry(),
            self.execution,
            self.started.elapsed().as_millis()
        ));
    }

    pub(super) fn finish(&mut self, stage: &'static str, status: &'static str, code: Option<u32>) {
        if !self.finished {
            self.finished = true;
            crate::performance::foreground(stage, status, self.started);
            self.log(stage, status, code);
            self.source.finish(stage, status, code);
        }
    }

    // A dropped launch may never receive a native result. Keep the observed
    // exit cause without changing the status returned to the plugin.
    pub(super) fn closing(&self, reason: &'static str) {
        if !self.finished {
            self.source.trace(|t| {
                if t.reason.is_empty() {
                    t.reason = reason;
                }
            });
        }
    }

    pub(super) fn removed_from_queue(&self, state: Option<&ExecutionState>) {
        self.closing(match state {
            Some(ExecutionState::Cancelled | ExecutionState::CancelRequested) => "queue_cancelled",
            _ => "queue_removed",
        });
    }

    pub(super) fn interruption(&self) -> Option<&'static str> {
        if !self.source.observable() {
            self.closing("observer_unavailable");
            Some("unavailable")
        } else if self.source.cancelled() {
            Some("cancelled")
        } else {
            None
        }
    }
}

impl Drop for Launch {
    fn drop(&mut self) {
        if !self.finished {
            let status = self.interruption().unwrap_or("unavailable");
            self.finish("execution_closed", status, None);
        }
    }
}

/// A destroyed and recycled HWND in the same plugin process must not satisfy a pending handshake.
struct WindowMark {
    handle: u64,
    pid: u32,
    property: Vec<u16>,
}

impl WindowMark {
    fn owns_visible(handle: u64, pid: u32) -> bool {
        let hwnd = handle as HWND;
        let mut owner = 0;
        !hwnd.is_null()
            && (hwnd as usize as u64) == handle
            && unsafe {
                GetWindowThreadProcessId(hwnd, &mut owner) != 0
                    && owner == pid
                    && GetAncestor(hwnd, GA_ROOT) == hwnd
                    && IsWindowVisible(hwnd) != 0
                    && IsIconic(hwnd) == 0
            }
    }

    fn pin(handle: u64, pid: u32) -> Result<Self, Option<u32>> {
        if !Self::owns_visible(handle, pid) {
            return Err(None);
        }
        let property: Vec<_> = format!("LesPortal.Foreground.{}", uuid::Uuid::new_v4())
            .encode_utf16()
            .chain(Some(0))
            .collect();
        if unsafe { SetPropW(handle as HWND, property.as_ptr(), 1usize as _) } == 0 {
            let code = unsafe { GetLastError() };
            return Err((code != 0).then_some(code));
        }
        let mark = Self {
            handle,
            pid,
            property,
        };
        mark.live().then_some(mark).ok_or(None)
    }

    fn live(&self) -> bool {
        Self::owns_visible(self.handle, self.pid)
            && unsafe { !GetPropW(self.handle as HWND, self.property.as_ptr()).is_null() }
    }
}

impl Drop for WindowMark {
    fn drop(&mut self) {
        // Unique name, never remove a mark belonging to another execution.
        unsafe { RemovePropW(self.handle as HWND, self.property.as_ptr()) };
    }
}

#[derive(Clone, Copy)]
enum Receipt {
    Pending,
    Requested,
    Rejected(Option<u32>),
}

enum Stage {
    Opening,
    Prepared {
        window: WindowMark,
        until: Instant,
    },
    Confirming {
        window: WindowMark,
        until: Instant,
        sent: Instant,
        receipt: Receipt,
    },
    Finished {
        status: &'static str,
        at: Instant,
    },
}

pub(super) struct Handoff {
    launch: Launch,
    binding: ForegroundWindow,
    pid: u32,
    prepare_deadline: Instant,
    accepted_at: Option<Instant>,
    capture_cleared: bool,
    direct_activation: bool,
    recheck_transfer: bool,
    grant_recorded: bool,
    waited_for_switch: bool,
    stage: Stage,
}

impl Handoff {
    pub(super) fn new(launch: Launch, binding: ForegroundWindow, pid: u32) -> Self {
        launch.source.trace(|t| t.phase = "opening");
        launch.log("invoke", "waiting", None);
        Self {
            launch,
            binding,
            pid,
            prepare_deadline: Instant::now() + HANDSHAKE,
            accepted_at: None,
            capture_cleared: false,
            direct_activation: false,
            recheck_transfer: false,
            grant_recorded: false,
            waited_for_switch: false,
            stage: Stage::Opening,
        }
    }

    // AllowSetForegroundWindow checks the Host's right to delegate. It does
    // not decide whether the window owner can activate its own window. Only
    // a wheel selection or a verified Shell preview may use the latter path.
    fn can_request_directly(&self, status: &str, code: Option<u32>) -> bool {
        status == "denied"
            && code == Some(ERROR_ACCESS_DENIED)
            && self.binding.mode == ForegroundMode::Normal
            && matches!(self.launch.source.entry(), "wheel" | SHELL_SELECTION)
    }

    pub(super) fn pregrant_failed(&mut self) -> bool {
        let Some((status, code)) = self.launch.source.pregrant_failure(self.pid) else {
            return false;
        };
        if self.can_request_directly(status, code) {
            return false;
        }
        // Nothing went to the pipe. Finish locally, without creating and
        // tearing down a plugin window for a grant already known to be invalid.
        self.launch.finish("pregrant", status, code);
        true
    }

    pub(super) fn accepted(&mut self, at: Instant) {
        self.launch.source.trace(|t| t.phase = "accepted");
        self.accepted_at = Some(at);
    }

    pub(super) fn closing(&self, reason: &'static str) {
        self.launch.closing(reason);
    }

    pub(super) fn status(&self) -> Option<&'static str> {
        match &self.stage {
            Stage::Finished { status, .. } => Some(status),
            _ => None,
        }
    }

    fn target_keyboard_sample(&self) -> Option<&'static str> {
        let Stage::Confirming { window, .. } = &self.stage else {
            return None;
        };
        (self.recheck_transfer && window.live())
            .then(|| crate::platform_log::keyboard_focus(window.handle as usize))
    }

    pub(super) fn finish(
        &mut self,
        step: &'static str,
        status: &'static str,
        code: Option<u32>,
    ) -> Message {
        // The decision is final. Sample before dropping the identity mark,
        // skipping revoked calls and never using keyboard focus to activate.
        if step != "cancel"
            && let Some(sample) = self.target_keyboard_sample()
        {
            foreground_event("final_keyboard", sample);
            if status != "activated" {
                self.launch.source.trace(|t| t.final_keyboard = sample);
            }
        }
        self.stage = Stage::Finished {
            status,
            at: Instant::now(),
        };
        let step = match (self.direct_activation, step) {
            (true, "activate") => "direct_activate",
            (true, "foreground_verified") => "direct_verified",
            _ => step,
        };
        if self.waited_for_switch {
            foreground_event("after_transition", status);
        }
        self.launch.finish(step, status, code);
        Message::ForegroundResult {
            execution_id: self.launch.execution.clone(),
            status: status.to_owned(),
            system_code: code,
        }
    }

    fn prepare_request(&mut self, capture: bool) -> Result<(), Message> {
        let grant = self.launch.source.grant(self.pid, capture);
        if !self.grant_recorded {
            self.grant_recorded = true;
            let result = match grant {
                Ok(_) => "granted",
                Err(("denied", Some(ERROR_ACCESS_DENIED))) => "access_denied",
                Err((status, _)) => status,
            };
            self.launch.source.trace(|t| {
                t.grant = result;
                t.grant_code = grant.err().and_then(|(_, code)| code);
            });
            foreground_event("grant", result);
        }
        match grant {
            Ok(()) => {
                self.launch.log("grant", "granted", None);
                Ok(())
            }
            Err((status, code)) if !capture && self.can_request_directly(status, code) => {
                self.launch.log("grant", status, code);
                self.direct_activation = true;
                Ok(())
            }
            Err((status, code)) => Err(self.finish("grant", status, code)),
        }
    }

    pub(super) fn grant_capture(&mut self) -> Result<(), Message> {
        if self.binding.mode != ForegroundMode::Capture {
            return Err(self.finish("capture_mode", "denied", None));
        }
        self.prepare_request(true)
    }

    pub(super) fn capture_cleared(&mut self) {
        self.capture_cleared = true;
    }

    /// A silent peer can't hold a failed execution or its desktop lease indefinitely.
    /// A cooperative peer has a bounded opportunity to report its precise native error.
    pub(super) fn unacknowledged_failure(&self) -> Option<ExecutionState> {
        let Stage::Finished { status, at } = &self.stage else {
            return None;
        };
        if at.elapsed() < ACK {
            return None;
        }
        match *status {
            "activated" => None,
            "cancelled" => Some(ExecutionState::InteractionDismissed),
            "timeout" => Some(ExecutionState::platform_error(
                "WINDOW_ACTIVATION_TIMEOUT",
                "等待窗口激活超时",
            )),
            _ => Some(ExecutionState::platform_error(
                "WINDOW_NOT_FOREGROUND",
                "窗口未能取得前台，请重新呼出",
            )),
        }
    }

    pub(super) fn ready(&mut self, window_id: &str, hwnd: u64) -> Option<Message> {
        if !matches!(self.stage, Stage::Opening) {
            return None;
        }
        if Instant::now() >= self.prepare_deadline {
            return Some(self.finish("window_ready", "timeout", None));
        }
        if self.binding.window_id != window_id
            || (self.binding.mode == ForegroundMode::Capture && !self.capture_cleared)
        {
            self.closing(if self.binding.window_id != window_id {
                "window_binding_mismatch"
            } else {
                "capture_not_cleared"
            });
            return Some(self.finish("window_binding", "denied", None));
        }
        let window = match WindowMark::pin(hwnd, self.pid) {
            Ok(mark) => mark,
            Err(code) => return Some(self.finish("window_identity", "unavailable", code)),
        };
        if let Some(at) = self.accepted_at.take() {
            crate::performance::Stage::AcceptToWindowReady.record(at);
        }
        let until = Instant::now() + Duration::from_millis(500);
        self.recheck_transfer =
            self.launch
                .source
                .expect(hwnd, self.binding.mode == ForegroundMode::Normal, until);
        self.stage = Stage::Prepared { window, until };
        self.proceed()
    }

    fn observe(&mut self, phase: &'static str) -> Focus {
        let focus = self.launch.source.focus();
        if !self.waited_for_switch
            && matches!(
                focus,
                Focus::Switching | Focus::AwaitingEvent | Focus::SourcePending
            )
        {
            self.waited_for_switch = true;
            self.launch.source.trace(|t| t.wait = focus.label());
            foreground_event(phase, focus.label());
            self.launch.log(phase, focus.label(), None);
        }
        focus
    }

    fn proceed(&mut self) -> Option<Message> {
        let focus = self.observe("prepare_wait");
        if let Some(status) = focus.interruption() {
            foreground_event("prepare_stop", focus.label());
            return Some(self.finish("source_focus", status, None));
        }
        if matches!(
            focus,
            Focus::Switching | Focus::AwaitingEvent | Focus::WheelPending | Focus::SourcePending
        ) {
            return None;
        }
        // A toggle on the focused HWND still needs the receipt and final verification.
        if self.binding.mode == ForegroundMode::Normal
            && focus != Focus::Verified
            && let Err(reply) = self.prepare_request(false)
        {
            return Some(reply);
        }
        // Re-sample after the grant. Never combine two different foreground readings
        // when deciding whether the source was lost.
        let expected_foreground = match self.observe("prepare_wait") {
            Focus::Switching
            | Focus::AwaitingEvent
            | Focus::WheelPending
            | Focus::SourcePending => return None,
            Focus::Source(hwnd) => hwnd,
            Focus::Verified => match &self.stage {
                Stage::Prepared { window, .. } => window.handle,
                _ => return None,
            },
            other => {
                foreground_event("prepare_stop", other.label());
                return Some(self.finish("source_focus", other.interruption()?, None));
            }
        };
        let Stage::Prepared { window, until } = std::mem::replace(&mut self.stage, Stage::Opening)
        else {
            return None;
        };
        if self.recheck_transfer && Instant::now() >= until {
            return Some(self.finish("source_focus", "timeout", None));
        }
        self.launch.source.trace(|t| {
            t.phase = if self.direct_activation {
                "direct_confirm"
            } else {
                "confirming"
            };
            t.attempt = "pending";
        });
        self.launch.log("window_ready", "proceed", None);
        self.stage = Stage::Confirming {
            window,
            until,
            sent: Instant::now(),
            receipt: Receipt::Pending,
        };
        Some(Message::ForegroundProceed {
            execution_id: self.launch.execution.clone(),
            expected_foreground,
        })
    }

    pub(super) fn attempted(&mut self, activated: bool, code: Option<u32>) -> Option<Message> {
        let Stage::Confirming { receipt, sent, .. } = &mut self.stage else {
            return None;
        };
        if !matches!(receipt, Receipt::Pending) {
            return None;
        }
        crate::performance::Stage::ProceedToAttempt.record(*sent);
        *receipt = if activated {
            Receipt::Requested
        } else {
            Receipt::Rejected(code)
        };
        let result = match (activated, code) {
            (true, _) => "requested",
            (false, None) => "rejected_no_code",
            (false, Some(ERROR_ACCESS_DENIED)) => "access_denied",
            (false, Some(_)) => "rejected_with_code",
        };
        foreground_event("attempt", result);
        let focus = self.observe("confirm_wait");
        let keyboard = self.target_keyboard_sample();
        if let Some(sample) = keyboard {
            foreground_event("receipt_keyboard", sample);
        }
        self.launch.source.trace(|t| {
            t.attempt = result;
            t.attempt_code = code;
            t.at_receipt = focus.label();
            t.receipt_sample = t.sample;
            if let Some(sample) = keyboard {
                t.receipt_keyboard = sample;
            }
        });
        foreground_event("at_receipt", focus.label());
        self.launch.log("activate", result, code);
        self.launch.log("at_receipt", focus.label(), None);
        if let Some(status) = focus.interruption() {
            return Some(self.finish("activate", status, code));
        }
        if !activated {
            if self.recheck_transfer {
                self.launch.source.trace(|t| t.recheck = "pending");
            } else if code.is_some() || matches!(focus, Focus::Source(_)) {
                return Some(self.finish("activate", "denied", code));
            }
        }
        // The window owner's return code cannot prove who owns the foreground.
        // Only the policy-checked poll may confirm it. Never repeat Proceed.
        None
    }

    pub(super) fn poll(&mut self, revoked: bool) -> Option<Message> {
        if self.status().is_some() {
            return None;
        }
        if revoked {
            return Some(self.finish("cancel", "cancelled", None));
        }
        if matches!(self.stage, Stage::Opening) {
            let focus = self.launch.source.focus();
            if let Some(status) = focus.interruption() {
                foreground_event("opening_stop", focus.label());
                return Some(self.finish("source_focus", status, None));
            }
        }
        match &self.stage {
            Stage::Opening if Instant::now() >= self.prepare_deadline => {
                Some(self.finish("window_ready", "timeout", None))
            }
            Stage::Prepared { window, until } => {
                if !window.live() {
                    return Some(self.finish("window_identity", "unavailable", None));
                }
                if Instant::now() >= *until {
                    return Some(self.finish("source_focus", "timeout", None));
                }
                self.proceed()
            }
            Stage::Confirming {
                window,
                until,
                receipt,
                ..
            } => {
                if !window.live() {
                    return Some(self.finish("window_identity", "unavailable", None));
                }
                let (until, receipt) = (*until, *receipt);
                let focus = self.observe("confirm_wait");
                // The wheel hides itself at this same deadline. Its retirement
                // must not replace an unconfirmed rejection with a user cancel.
                let expired = Instant::now() >= until;
                if expired
                    && self.recheck_transfer
                    && let Receipt::Rejected(code) = receipt
                {
                    self.launch.source.trace(|t| t.recheck = "unconfirmed");
                    foreground_event("recheck", "unconfirmed");
                    return Some(self.finish("activate", "denied", code));
                }
                if let Some(status) = focus.interruption() {
                    foreground_event("confirm_stop", focus.label());
                    return Some(self.finish("source_focus", status, None));
                }
                if expired {
                    foreground_event("confirm_timeout", focus.label());
                    return Some(self.finish("foreground_verified", "timeout", None));
                }
                match (receipt, focus) {
                    (Receipt::Pending, _) => None,
                    (Receipt::Rejected(code), Focus::Source(_)) if !self.recheck_transfer => {
                        Some(self.finish("activate", "denied", code))
                    }
                    (_, Focus::Verified) => {
                        if let Receipt::Rejected(code) = receipt {
                            foreground_event(
                                "recheck",
                                if code.is_some() {
                                    "verified_after_code"
                                } else {
                                    "verified_after_no_code"
                                },
                            );
                        }
                        Some(self.finish("foreground_verified", "activated", None))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::{foreground::Previous, interaction::Origin};

    fn handoff(mode: ForegroundMode) -> Handoff {
        let source = Source::panel(Previous::default(), Origin::from_handle(0));
        Handoff::new(
            Launch::new(source, "test-execution"),
            ForegroundWindow {
                window_id: "main".into(),
                mode,
            },
            0,
        )
    }

    #[test]
    fn capture_cannot_present_before_composition_is_clear() {
        let mut call = handoff(ForegroundMode::Capture);
        let result = call.ready("main", 0);
        assert!(
            matches!(result, Some(Message::ForegroundResult { status, .. }) if status == "denied")
        );
        assert!(call.ready("main", 0).is_none());
        assert!(call.attempted(true, None).is_none());
        assert!(call.poll(false).is_none());
    }

    #[test]
    fn cancelled_or_timed_out_call_retires_without_a_peer_receipt() {
        let mut call = handoff(ForegroundMode::Normal);
        call.finish("fixture", "cancelled", None);
        assert!(call.unacknowledged_failure().is_none());
        if let Stage::Finished { at, .. } = &mut call.stage {
            *at -= ACK;
        }
        assert_eq!(
            call.unacknowledged_failure(),
            Some(ExecutionState::InteractionDismissed)
        );
        assert!(call.ready("main", 0).is_none());
    }
}
