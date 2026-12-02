use lesportal_sdk_runtime::{ActionContext, ActionError, AiMessage, Plugin, serve};
use serde_json::{Value, json};
use std::{io, ops::ControlFlow, time::Duration};

#[derive(Default)]
struct Example {
    background_enabled: bool,
    pending: bool,
    last_status: Option<Value>,
}

fn request(cx: &mut ActionContext<'_>, stream: bool) -> Result<Value, ActionError> {
    let messages = vec![AiMessage {
        role: "user".into(),
        content: "请依次写出一月至十二月的中文名称。".into(),
    }];
    let mut chunks = 0;
    let reply = if stream {
        cx.ai().stream(messages, |_| {
            chunks += 1;
            ControlFlow::Continue(())
        })?
    } else {
        cx.ai().complete(messages)?
    };
    Ok(json!({
        "status": "completed", "characters": reply.text.chars().count(), "chunks": chunks,
        "finishReason": reply.finish_reason, "executionId": reply.execution_id
    }))
}

impl Plugin for Example {
    fn invoke(
        &mut self,
        action: &str,
        _: Value,
        cx: &mut ActionContext<'_>,
    ) -> Result<Value, ActionError> {
        match action {
            "complete" => request(cx, false),
            "stream" => request(cx, true),
            "schedule-once" if self.background_enabled && !self.pending => {
                self.pending = true;
                self.last_status = Some(json!({"status": "queued"}));
                Ok(json!({"status": "queued"}))
            }
            "schedule-once" if self.pending => Err(ActionError::new("AI_ALREADY_QUEUED")),
            "schedule-once" => Err(ActionError::new("BACKGROUND_DISABLED")),
            "status" => Ok(self
                .last_status
                .clone()
                .unwrap_or_else(|| json!({"status": "idle"}))),
            _ => Err(ActionError::new("ACTION_UNKNOWN")),
        }
    }

    fn set_background(&mut self, enabled: bool) {
        self.background_enabled = enabled;
        if !enabled && std::mem::take(&mut self.pending) {
            self.last_status = Some(json!({"status": "cancelled"}));
        }
    }
    fn background_interval(&self) -> Option<Duration> {
        Some(Duration::from_secs(1))
    }
    fn background_tick(&mut self, cx: &mut ActionContext<'_>) {
        if std::mem::take(&mut self.pending) {
            self.last_status = Some(request(cx, false).unwrap_or_else(|error| {
                let mut result = json!({"status": error.code()});
                if let Some(id) = error.execution_id() {
                    result["executionId"] = id.into();
                }
                result
            }));
        }
    }
}

fn main() -> io::Result<()> {
    serve(
        include_bytes!("../package/manifest.json"),
        Example::default(),
    )
}
