use std::collections::BTreeSet;

use hyper::body::Incoming;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc::Sender;

use crate::{
    Event,
    upstream::{Failure, read_chunk},
};

const MAX_RESULT: usize = 768 * 1024;
const MAX_SSE_EVENT: usize = 512 * 1024;

fn invalid(step: &'static str) -> Failure {
    Failure::at("AI_RESPONSE_INVALID", step)
}

fn finish_reason(v: &Value) -> Result<Option<&'static str>, Failure> {
    if v.is_null() {
        return Ok(None);
    }
    let value = v.as_str().ok_or_else(|| invalid("AI_FINISH_REASON"))?;
    Ok(Some(match value {
        "stop" => "stop",
        "length" => "length",
        "content_filter" => "content_filter",
        "tool_calls" => "tool_calls",
        "insufficient_system_resource" | "aborted" | "error" => {
            return Err(Failure::at(
                "AI_STREAM_INTERRUPTED",
                "AI_UPSTREAM_INTERRUPTED",
            ));
        }
        _ => "other",
    }))
}

fn usage(v: &Value) -> Option<Value> {
    let fields: Map<String, Value> = [
        ("prompt_tokens", "promptTokens"),
        ("completion_tokens", "completionTokens"),
        ("total_tokens", "totalTokens"),
    ]
    .into_iter()
    .filter_map(|(src, dst)| Some((dst.to_owned(), v.get(src)?.as_u64()?.into())))
    .collect();
    (!fields.is_empty()).then_some(Value::Object(fields))
}

#[derive(Default)]
struct Answer {
    text: String,
    reason: Option<&'static str>,
    usage: Option<Value>,
}

impl Answer {
    fn output(self) -> Result<Value, Failure> {
        let reason = self.reason.ok_or_else(|| invalid("AI_FINISH_REASON"))?;
        let mut result = json!({"text":self.text,"finishReason":reason});
        if let Some(usage) = self.usage {
            result["usage"] = usage;
        }
        bounded_result(result)
    }
}

fn bounded_result(result: Value) -> Result<Value, Failure> {
    let bytes = serde_json::to_vec(&result).map_err(|_| invalid("AI_ENCODE_RESULT"))?;
    if bytes.len() > MAX_RESULT {
        return Err(Failure::at("AI_RESPONSE_TOO_LARGE", "AI_ENCODE_RESULT"));
    }
    Ok(result)
}

pub fn complete(bytes: &[u8], listing: bool, verifying: bool) -> Result<Value, Failure> {
    let value: Value = serde_json::from_slice(bytes).map_err(|_| invalid("AI_DECODE_JSON"))?;
    if !value["error"].is_null() {
        return Err(Failure::at("AI_HTTP_ERROR", "AI_UPSTREAM_ERROR"));
    }
    if listing {
        let data = value["data"]
            .as_array()
            .ok_or_else(|| invalid("AI_DECODE_MODELS"))?;
        let mut seen = BTreeSet::new();
        let mut models = Vec::new();
        for entry in data {
            let id = entry["id"]
                .as_str()
                .filter(|id| {
                    !id.is_empty()
                        && id.len() <= 256
                        && id.trim() == *id
                        && !id.chars().any(char::is_control)
                })
                .ok_or_else(|| invalid("AI_DECODE_MODELS"))?;
            if seen.insert(id) {
                models.push(id);
            }
        }
        return bounded_result(json!({"models":models}));
    }
    let choice = &value["choices"][0];
    let reason = finish_reason(&choice["finish_reason"])?;
    let text = choice["message"]["content"]
        .as_str()
        .ok_or_else(|| invalid("AI_DECODE_CHAT"))?;
    if verifying && text.trim().is_empty() {
        return Err(invalid("AI_VERIFY_EMPTY"));
    }
    Answer {
        text: text.into(),
        reason,
        usage: usage(&value["usage"]),
    }
    .output()
}

// Delimit SSE records before decoding UTF-8 or JSON. HTTP chunks may split
// a multibyte character, a CRLF sequence, or several independent events.
#[derive(Default)]
struct Sse {
    line: Vec<u8>,
    data: Vec<u8>,
    first_line: bool,
    previous_cr: bool,
}

impl Sse {
    fn push(&mut self, byte: u8) -> Result<Option<Vec<u8>>, Failure> {
        if std::mem::take(&mut self.previous_cr) && byte == b'\n' {
            return Ok(None);
        }
        if byte != b'\r' && byte != b'\n' {
            if self.line.len() + self.data.len() >= MAX_SSE_EVENT {
                return Err(Failure::at("AI_RESPONSE_TOO_LARGE", "AI_DECODE_STREAM"));
            }
            self.line.push(byte);
            return Ok(None);
        }
        self.previous_cr = byte == b'\r';
        let mut line = self.line.as_slice();
        if std::mem::take(&mut self.first_line) {
            line = line.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(line);
        }
        let mut event = None;
        if line.is_empty() && !self.data.is_empty() {
            self.data.pop(); // SSE joins consecutive data fields with one newline.
            event = Some(std::mem::take(&mut self.data));
        } else if let Some(value) = line.strip_prefix(b"data:") {
            self.data
                .extend_from_slice(value.strip_prefix(b" ").unwrap_or(value));
            self.data.push(b'\n');
        } else if line == b"data" {
            self.data.push(b'\n');
        } else if let Some(kind) = line.strip_prefix(b"event:")
            && kind.strip_prefix(b" ").unwrap_or(kind) == b"error"
        {
            return Err(Failure::at("AI_STREAM_INTERRUPTED", "AI_UPSTREAM_ERROR"));
        }
        self.line.clear();
        Ok(event)
    }
}

pub async fn stream(
    body: &mut Incoming,
    id: &str,
    events: &Sender<Event>,
) -> Result<Value, Failure> {
    let mut sse = Sse {
        first_line: true,
        ..Default::default()
    };
    let mut answer = Answer::default();
    let mut total = 0usize;
    while let Some(chunk) = read_chunk(body, true).await? {
        total += chunk.len();
        if total > 16 * 1024 * 1024 {
            return Err(Failure::at("AI_RESPONSE_TOO_LARGE", "AI_READ_STREAM"));
        }
        for byte in chunk {
            let Some(data) = sse.push(byte)? else {
                continue;
            };
            if data == b"[DONE]" {
                return answer.output();
            }
            let data: Value =
                serde_json::from_slice(&data).map_err(|_| invalid("AI_DECODE_STREAM"))?;
            if !data["error"].is_null() {
                return Err(Failure::at("AI_STREAM_INTERRUPTED", "AI_UPSTREAM_ERROR"));
            }
            let choices = data["choices"]
                .as_array()
                .ok_or_else(|| invalid("AI_DECODE_STREAM"))?;
            if let Some(usage) = usage(&data["usage"]) {
                answer.usage = Some(usage);
            }
            let Some(choice) = choices.first() else {
                continue;
            };
            if let Some(reason) = finish_reason(&choice["finish_reason"])? {
                answer.reason = Some(reason);
            }
            let delta = &choice["delta"]["content"];
            if delta.is_null() {
                continue;
            }
            let mut text = delta.as_str().ok_or_else(|| invalid("AI_DECODE_STREAM"))?;
            if answer.text.len() + text.len() > MAX_RESULT {
                return Err(Failure::at("AI_RESPONSE_TOO_LARGE", "AI_READ_STREAM"));
            }
            answer.text.push_str(text);
            while !text.is_empty() {
                let end = text.floor_char_boundary(text.len().min(8192));
                let (part, rest) = text.split_at(end);
                events
                    .send(Event::Delta(id.to_owned(), part.to_owned()))
                    .await
                    .map_err(|_| Failure::at("AI_CANCELLED", "AI_DELIVER_STREAM"))?;
                text = rest;
            }
        }
    }
    Err(Failure::at("AI_STREAM_INTERRUPTED", "AI_READ_STREAM"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_multiline_record_preserves_unicode_across_crlf() {
        let mut parser = Sse {
            first_line: true,
            ..Default::default()
        };
        let mut records = Vec::new();
        for &b in
            "\u{feff}: keepalive\r\n\r\ndata: 中\r\ndata: 文\r\n\r\ndata: [DONE]\n\n".as_bytes()
        {
            if let Some(record) = parser.push(b).unwrap_or_else(|e| panic!("{}", e.code)) {
                records.push(record);
            }
        }
        assert_eq!(
            records,
            vec!["中\n文".as_bytes().to_vec(), b"[DONE]".to_vec()]
        );
    }

    #[test]
    fn interrupted_answer_is_a_failure_even_when_it_has_text() {
        for reason in ["aborted", "insufficient_system_resource"] {
            let body =
                json!({"choices":[{"message":{"content":"partial"},"finish_reason":reason}]});
            let error = complete(body.to_string().as_bytes(), false, false)
                .err()
                .unwrap();
            assert_eq!(error.code, "AI_STREAM_INTERRUPTED");
        }
    }

    #[test]
    fn model_probe_requires_visible_content() {
        let body = json!({"choices":[{"message":{"content":"  ","reasoning_content":"private"},"finish_reason":"length"}]});
        let error = complete(body.to_string().as_bytes(), false, true)
            .err()
            .unwrap();
        assert_eq!(error.step, "AI_VERIFY_EMPTY");
    }
}
