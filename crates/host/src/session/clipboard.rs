//! One settings exchange per clipboard session. The manager only admits and
//! expires requests. The session worker owns both directions of the pipe.
use super::*;
use lesportal_protocol::clipboard::{ClipboardRequest, ClipboardSettings};

// Initial reads may start a session. Return its actual generation so a late
// reply cannot populate a fresh settings page after a restart.
pub(crate) type ClipboardReply = async_channel::Sender<Result<(u64, ClipboardSettings), String>>;

pub(super) struct Pending {
    id: u64,
    generation: u64,
    request: ClipboardRequest,
    sent: bool,
    deadline: Instant,
    reply: ClipboardReply,
}

impl Session {
    pub(crate) fn request_clipboard_settings(
        &self,
        generation: u64,
        request: ClipboardRequest,
        reply: ClipboardReply,
    ) -> Result<(), String> {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let state = self.state.lock().unwrap();
        let current = if generation == 0 {
            request == ClipboardRequest::Read
                && matches!(
                    state.phase,
                    SessionPhase::Starting
                        | SessionPhase::Handshaking { .. }
                        | SessionPhase::Ready { .. }
                )
        } else {
            state.generation == generation && state.ready_for_calls()
        };
        if !current || state.write_closed || self.stopping.clipboard_stopping() {
            return Err("剪贴板会话已变更，请刷新设置。".into());
        }
        let mut slot = self.stopping.clipboard.lock().unwrap();
        if let Some(old) = slot.as_ref()
            && !(old.reply.is_closed() && old.request.read_only())
        {
            return Err("正在处理上次剪贴板操作，请稍后刷新。".into());
        }
        *slot = Some(Pending {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            generation: state.generation,
            sent: false,
            deadline: Instant::now()
                + if matches!(request, ClipboardRequest::Clean(..)) {
                    RESULT
                } else {
                    HANDSHAKE + ACK
                },
            request,
            reply,
        });
        Ok(())
    }

    // Also runs before registration and after a failed handshake. Never resend
    // a timed-out write, since the plugin may already have committed it.
    pub(crate) fn poll_clipboard_settings(&self) {
        let state = self.state.lock().unwrap();
        let mut slot = self.stopping.clipboard.lock().unwrap();
        let Some(pending) = slot.as_ref() else { return };
        let reason = if self.is_finished()
            || state.write_closed
            || matches!(
                state.phase,
                SessionPhase::Failed(_) | SessionPhase::Exited { .. }
            ) {
            "剪贴板连接已断开，请重新打开设置并核对结果。"
        } else if Instant::now() >= pending.deadline {
            "等待剪贴板插件超时，请刷新设置并核对结果。"
        } else {
            return;
        };
        let reason = if pending.sent && !pending.request.read_only() {
            format!("CLIPBOARD_STATE_CHANGED · {reason}")
        } else {
            reason.to_owned()
        };
        let _ = pending.reply.try_send(Err(reason));
        slot.take();
    }
}

impl StopSignal {
    fn clipboard_stopping(&self) -> bool {
        self.requested.load(Ordering::Acquire)
            || self.wait_for_exit.load(Ordering::Acquire)
            || self.app_draining.load(Ordering::Acquire)
    }

    pub(super) fn clipboard_request(&self, background: bool, privacy: bool) -> Option<Message> {
        let mut slot = self.clipboard.lock().unwrap();
        let pending = slot.as_mut()?;
        // If authorization changed while this iteration was writing frames,
        // send SetBackground first on the next iteration.
        if pending.sent || background != self.desired_background.load(Ordering::Acquire) {
            return None;
        }
        if self.clipboard_stopping()
            || (pending.request.read_only() && pending.reply.is_closed())
            || Instant::now() >= pending.deadline
        {
            let _ = pending
                .reply
                .try_send(Err("剪贴板请求已失效，请刷新设置。".into()));
            slot.take();
            return None;
        }
        if let Err(reason) = pending.request.validate(privacy) {
            let _ = pending.reply.try_send(Err(reason.into()));
            slot.take();
            return None;
        }
        pending.sent = true;
        Some(Message::ClipboardSettingsRequest {
            request_id: pending.id,
            request: pending.request.clone(),
        })
    }

    pub(super) fn clipboard_result(
        &self,
        id: u64,
        result: Result<ClipboardSettings, String>,
        privacy: bool,
    ) {
        let mut slot = self.clipboard.lock().unwrap();
        if let Some(pending) = slot.as_ref().filter(|p| p.sent && p.id == id) {
            let result = result.and_then(|settings| {
                let valid = match &settings.privacy {
                    Some(value) => privacy && value.validate().is_ok(),
                    None => !privacy,
                };
                if !valid {
                    // A write may already have succeeded. Retire the stale controls.
                    return Err(
                        "CLIPBOARD_STATE_CHANGED · 剪贴板隐私设置回执无效，请刷新核对。".into(),
                    );
                }
                Ok((pending.generation, settings))
            });
            let _ = pending.reply.try_send(result);
            slot.take();
        }
    }
}
