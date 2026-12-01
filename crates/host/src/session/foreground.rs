use super::{ACK, ExecutionState, HANDSHAKE, host_log};
use crate::desktop::foreground::Source;
use lesportal_protocol::{ForegroundMode, ForegroundWindow, Message};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{GetLastError, HWND},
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

    pub(super) fn finish(&mut self, stage: &str, status: &'static str, code: Option<u32>) {
        if !self.finished {
            self.finished = true;
            self.log(stage, status, code);
            self.source.finish(status, code);
        }
    }

    pub(super) fn interruption(&self) -> Option<&'static str> {
        if !self.source.observable() {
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

enum Stage {
    Opening,
    Prepared {
        window: WindowMark,
        until: Instant,
    },
    Confirming {
        window: WindowMark,
        until: Instant,
        attempted: bool,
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
    capture_cleared: bool,
    stage: Stage,
}

impl Handoff {
    pub(super) fn new(launch: Launch, binding: ForegroundWindow, pid: u32) -> Self {
        launch.log("invoke", "waiting", None);
        Self {
            launch,
            binding,
            pid,
            prepare_deadline: Instant::now() + HANDSHAKE,
            capture_cleared: false,
            stage: Stage::Opening,
        }
    }

    pub(super) fn status(&self) -> Option<&'static str> {
        match &self.stage {
            Stage::Finished { status, .. } => Some(status),
            _ => None,
        }
    }

    pub(super) fn finish(
        &mut self,
        step: &str,
        status: &'static str,
        code: Option<u32>,
    ) -> Message {
        self.stage = Stage::Finished {
            status,
            at: Instant::now(),
        };
        self.launch.finish(step, status, code);
        Message::ForegroundResult {
            execution_id: self.launch.execution.clone(),
            status: status.to_owned(),
            system_code: code,
        }
    }

    fn grant(&mut self, capture: bool) -> Result<(), Message> {
        match self.launch.source.grant(self.pid, capture) {
            Ok(()) => {
                self.launch.log("grant", "granted", None);
                Ok(())
            }
            Err((status, code)) => Err(self.finish("grant", status, code)),
        }
    }

    pub(super) fn grant_capture(&mut self) -> Result<(), Message> {
        if self.binding.mode != ForegroundMode::Capture {
            return Err(self.finish("capture_mode", "denied", None));
        }
        self.grant(true)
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
            return Some(self.finish("window_binding", "denied", None));
        }
        let window = match WindowMark::pin(hwnd, self.pid) {
            Ok(mark) => mark,
            Err(code) => return Some(self.finish("window_identity", "unavailable", code)),
        };
        self.launch.source.expect(hwnd);
        let until = Instant::now() + Duration::from_millis(500);
        self.stage = Stage::Prepared { window, until };
        self.proceed()
    }

    fn proceed(&mut self) -> Option<Message> {
        // The window manager may temporarily expose no foreground window while a capture
        // prompt retires. A zero HWND is never a grant to whichever app comes next.
        if self.launch.source.transitioning() {
            return None;
        }
        if self.binding.mode == ForegroundMode::Normal
            && let Err(reply) = self.grant(false)
        {
            return Some(reply);
        }
        let Some(expected_foreground) = self.launch.source.expected_foreground() else {
            if self.launch.source.transitioning() {
                return None;
            }
            return Some(self.finish("source_focus", "cancelled", None));
        };
        let Stage::Prepared { window, until } = std::mem::replace(&mut self.stage, Stage::Opening)
        else {
            return None;
        };
        self.launch.log("window_ready", "proceed", None);
        self.stage = Stage::Confirming {
            window,
            until,
            attempted: false,
        };
        Some(Message::ForegroundProceed {
            execution_id: self.launch.execution.clone(),
            expected_foreground,
        })
    }

    pub(super) fn attempted(&mut self, activated: bool, code: Option<u32>) -> Option<Message> {
        let Stage::Confirming { attempted, .. } = &mut self.stage else {
            return None;
        };
        if *attempted {
            return None;
        }
        *attempted = true;
        self.launch.log(
            "activate",
            if activated { "requested" } else { "rejected" },
            code,
        );
        if activated {
            return None;
        }
        let status = if !self.launch.source.observable() {
            "unavailable"
        } else if self.launch.source.cancelled()
            || self.launch.source.expected_foreground().is_none()
        {
            "cancelled"
        } else {
            "denied"
        };
        Some(self.finish("activate", status, code))
    }

    pub(super) fn poll(&mut self, revoked: bool) -> Option<Message> {
        if self.status().is_some() {
            return None;
        }
        if revoked {
            return Some(self.finish("cancel", "cancelled", None));
        }
        if let Some(status) = self.launch.interruption() {
            return Some(self.finish("source_focus", status, None));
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
                attempted,
            } => {
                if Instant::now() >= *until {
                    return Some(self.finish("foreground_verified", "timeout", None));
                }
                if !window.live() {
                    return Some(self.finish("window_identity", "unavailable", None));
                }
                if *attempted && self.launch.source.verified_target(window.handle) {
                    return Some(self.finish("foreground_verified", "activated", None));
                }
                if self.launch.source.expected_foreground().is_none()
                    && !self.launch.source.transitioning()
                {
                    return Some(self.finish("source_focus", "cancelled", None));
                }
                None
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
