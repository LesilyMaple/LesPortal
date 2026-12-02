use super::{ActionContext, ActionError};
use lesportal_protocol::{
    AI_CAPABILITY, AI_STREAM, AiMessage, Message, pipe::client_has_data, valid_ai_messages,
};
use serde_json::Value;
use std::{
    borrow::Cow,
    ops::ControlFlow,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[derive(Clone, Default)]
pub struct AiCancellation(Arc<AtomicBool>);

impl AiCancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }
    fn requested(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

pub struct AiReply {
    pub text: String,
    pub finish_reason: String,
    pub usage: Option<Value>,
    pub execution_id: String,
}

pub struct AiChat<'c, 'w> {
    cx: &'c mut ActionContext<'w>,
    cancellation: Option<AiCancellation>,
}

impl<'c, 'w> AiChat<'c, 'w> {
    pub(super) fn new(cx: &'c mut ActionContext<'w>) -> Self {
        Self {
            cx,
            cancellation: None,
        }
    }

    /// A UI or worker thread can cancel before the first token arrives.
    pub fn with_cancellation(mut self, cancellation: AiCancellation) -> Self {
        self.cancellation = Some(cancellation);
        self
    }

    pub fn complete(self, messages: Vec<AiMessage>) -> Result<AiReply, ActionError> {
        self.run(messages, false, |_| ControlFlow::Continue(()))
    }

    pub fn stream(
        self,
        messages: Vec<AiMessage>,
        on_text: impl FnMut(&str) -> ControlFlow<()>,
    ) -> Result<AiReply, ActionError> {
        self.run(messages, true, on_text)
    }

    fn run(
        self,
        messages: Vec<AiMessage>,
        stream: bool,
        mut on_text: impl FnMut(&str) -> ControlFlow<()>,
    ) -> Result<AiReply, ActionError> {
        let cx = self.cx;
        let wire = &mut *cx.wire;
        let cancelled = || {
            self.cancellation
                .as_ref()
                .is_some_and(AiCancellation::requested)
        };
        if cx.cancelled || cancelled() {
            return Err(ActionError::new("AI_CANCELLED"));
        }
        if !wire.feature(AI_CAPABILITY)
            || (stream && !wire.feature(AI_STREAM))
            || !cx
                .manifest
                .requested_permissions
                .iter()
                .any(|p| p == AI_CAPABILITY)
            || !cx
                .manifest
                .dependencies
                .iter()
                .any(|d| d.kind == "capability" && d.target_id == AI_CAPABILITY)
        {
            return Err(ActionError::new("AI_CAPABILITY_UNAVAILABLE"));
        }
        if !valid_ai_messages(&messages) {
            return Err(ActionError::new("AI_INPUT_INVALID"));
        }
        let io_error = |_| ActionError::new("AI_IPC_ERROR");
        let request_id = wire.request_id();
        wire.send(Message::AiChatStart {
            request_id: request_id.clone(),
            parent: cx.execution.map(str::to_owned),
            messages,
            stream,
        })
        .map_err(io_error)?;
        let mut stopping = false;
        let mut cancel_sent = false;
        loop {
            stopping |= cancelled();
            if stopping && !cancel_sent {
                wire.send(Message::AiChatCancel {
                    request_id: request_id.clone(),
                })
                .map_err(io_error)?;
                cancel_sent = true;
            }
            if self.cancellation.is_some() && !client_has_data(&wire.pipe).map_err(io_error)? {
                std::thread::sleep(Duration::from_millis(15));
                continue;
            }
            match wire.read_pipe().map_err(io_error)? {
                Message::AiChatDelta {
                    request_id: id,
                    text,
                } if id == request_id && stream => {
                    if !stopping && on_text(&text).is_break() {
                        stopping = true;
                    }
                }
                Message::AiChatResult {
                    request_id: id,
                    child,
                    output,
                    error,
                } if id == request_id => {
                    if stopping {
                        return Err(ActionError::new("AI_CANCELLED"));
                    }
                    if let Some(code) = error {
                        if code.len() <= 64
                            && !code.is_empty()
                            && code
                                .bytes()
                                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                        {
                            return Err(ActionError {
                                code: Cow::Owned(code),
                                execution_id: child,
                            });
                        }
                        return Err(ActionError::new("AI_REQUEST_FAILED"));
                    }
                    let invalid = || ActionError::new("AI_RESPONSE_INVALID");
                    let mut result = output.ok_or_else(invalid)?;
                    let mut string = |key: &str| match result.get_mut(key).map(Value::take) {
                        Some(Value::String(s)) => Ok(s),
                        _ => Err(invalid()),
                    };
                    return Ok(AiReply {
                        text: string("text")?,
                        finish_reason: string("finishReason")?,
                        usage: result
                            .get_mut("usage")
                            .map(Value::take)
                            .filter(|v| !v.is_null()),
                        execution_id: child.ok_or_else(invalid)?,
                    });
                }
                Message::Cancel { execution_id } if Some(execution_id.as_str()) == cx.execution => {
                    cx.cancelled = true;
                    stopping = true;
                }
                m @ Message::SetBackground { enabled: false } if cx.execution.is_none() => {
                    stopping = true;
                    wire.defer(m).map_err(io_error)?;
                }
                m => wire.defer(m).map_err(io_error)?,
            }
        }
    }
}
