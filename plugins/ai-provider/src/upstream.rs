use std::{error::Error, io, time::Duration};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{Method, Request, Uri, body::Incoming, client::conn::http1, header};
use hyper_rustls::HttpsConnectorBuilder;
use lesportal_protocol::{
    AI_CHAT_ACTION, AI_MODELS_ACTION, AI_VERIFY_ACTION, AiMessage, valid_ai_messages,
};
use serde_json::{Value, json};
use tokio::{sync::mpsc::Sender, time::timeout};
use tower_service::Service;
use url::Url;

use crate::{Event, response};

const HEADER_TIMEOUT: Duration = Duration::from_secs(45);
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(105);

pub struct Failure {
    pub code: &'static str,
    pub step: &'static str,
    pub cause: Option<String>,
}

impl Failure {
    pub fn at(code: &'static str, step: &'static str) -> Self {
        Self {
            code,
            step,
            cause: None,
        }
    }

    fn transport(code: &'static str, step: &'static str, err: &(dyn Error + 'static)) -> Self {
        let mut source = Some(err);
        let mut fail = Self::at(code, step);
        while let Some(error) = source {
            if let Some(n) = error
                .downcast_ref::<io::Error>()
                .and_then(io::Error::raw_os_error)
            {
                fail.cause = Some(format!("WIN32_{:08X}", n as u32));
                break;
            }
            source = error.source();
        }
        fail
    }

    fn http(status: u16) -> Self {
        let code = match status {
            300..=399 => "AI_REDIRECT",
            401 | 403 => "AI_AUTH",
            402 => "AI_BALANCE",
            408 | 504 => "AI_TIMEOUT",
            429 => "AI_RATE_LIMIT",
            _ => "AI_HTTP_ERROR",
        };
        Self {
            code,
            step: "AI_HTTP_STATUS",
            cause: Some(format!("HTTP_{status}")),
        }
    }
}

async fn model_error(body: &mut Incoming) -> bool {
    let mut bytes = Vec::new();
    while let Ok(Some(chunk)) = read_chunk(body, false).await {
        if bytes.len() + chunk.len() > 16 * 1024 {
            return false;
        }
        bytes.extend_from_slice(&chunk);
    }
    let parsed = serde_json::from_slice::<Value>(&bytes).ok();
    matches!(
        parsed
            .as_ref()
            .and_then(|v| v.pointer("/error/code"))
            .and_then(Value::as_str),
        Some("model_not_found" | "model_not_available" | "invalid_model" | "model_not_supported")
    )
}

pub enum Operation {
    Models,
    Verify,
    Chat {
        messages: Vec<AiMessage>,
        stream: bool,
    },
}

impl Operation {
    pub fn from_parameters(action: &str, mut parameters: Value) -> Result<Self, Failure> {
        let invalid = || Failure::at("AI_REQUEST_INVALID", "AI_VALIDATE_INPUT");
        match action {
            AI_MODELS_ACTION | AI_VERIFY_ACTION
                if parameters.as_object().is_some_and(|v| v.is_empty()) =>
            {
                Ok(if action == AI_MODELS_ACTION {
                    Self::Models
                } else {
                    Self::Verify
                })
            }
            AI_CHAT_ACTION => {
                let stream = parameters
                    .get("stream")
                    .and_then(Value::as_bool)
                    .ok_or_else(invalid)?;
                let messages: Vec<AiMessage> =
                    serde_json::from_value(parameters["messages"].take()).map_err(|_| invalid())?;
                if !valid_ai_messages(&messages) {
                    return Err(invalid());
                }
                Ok(Self::Chat { messages, stream })
            }
            _ => Err(invalid()),
        }
    }
}

pub struct Config {
    pub base_url: String,
    pub key: String,
    pub model: Option<String>,
}

struct ConnectionTask(tokio::task::JoinHandle<Result<(), hyper::Error>>);

impl Drop for ConnectionTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn endpoint(base: &str, listing: bool) -> Result<Url, Failure> {
    let invalid = || Failure::at("AI_CONFIG_INVALID", "AI_VALIDATE_ENDPOINT");
    let mut url = Url::parse(base).map_err(|_| invalid())?;
    if url.scheme() != "https"
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }
    let mut parts = url.path_segments_mut().map_err(|_| invalid())?;
    parts.pop_if_empty();
    if listing {
        parts.push("models");
    } else {
        parts.extend(["chat", "completions"]);
    }
    drop(parts);
    Ok(url)
}

pub async fn run(
    operation: Operation,
    config: Config,
    id: String,
    events: Sender<Event>,
) -> Result<Value, Failure> {
    timeout(TOTAL_TIMEOUT, execute(operation, config, id, events))
        .await
        .map_err(|_| Failure::at("AI_TIMEOUT", "AI_TOTAL_TIMEOUT"))?
}

async fn execute(
    operation: Operation,
    config: Config,
    id: String,
    events: Sender<Event>,
) -> Result<Value, Failure> {
    let listing = matches!(operation, Operation::Models);
    let verifying = matches!(operation, Operation::Verify);
    let streaming = matches!(operation, Operation::Chat { stream: true, .. });
    let address = endpoint(&config.base_url, listing)?;
    let uri: Uri = address
        .as_str()
        .parse()
        .map_err(|_| Failure::at("AI_CONFIG_INVALID", "AI_VALIDATE_ENDPOINT"))?;
    let mut auth = header::HeaderValue::from_str(&format!("Bearer {}", config.key))
        .map_err(|_| Failure::at("AI_CONFIG_INVALID", "AI_VALIDATE_KEY"))?;
    auth.set_sensitive(true);
    let mut request = Request::builder()
        .uri(uri.path())
        .header(
            header::HOST,
            uri.authority()
                .ok_or_else(|| Failure::at("AI_CONFIG_INVALID", "AI_VALIDATE_ENDPOINT"))?
                .as_str(),
        )
        .header(header::AUTHORIZATION, auth)
        .header(
            header::ACCEPT,
            if streaming {
                "text/event-stream"
            } else {
                "application/json"
            },
        );
    let payload = if listing {
        request = request.method(Method::GET);
        Bytes::new()
    } else {
        let model = config
            .model
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| Failure::at("AI_CONFIG_INVALID", "AI_VALIDATE_MODEL"))?;
        let body = match operation {
            Operation::Verify => {
                let mut probe = json!({"model":model,"messages":[{"role":"user","content":"Reply with OK."}],"stream":false,"max_tokens":64});
                if address.domain() == Some("api.deepseek.com") {
                    probe["thinking"] = json!({"type":"disabled"});
                }
                probe
            }
            Operation::Chat { messages, stream } => {
                json!({"model":model,"messages":messages,"stream":stream})
            }
            Operation::Models => unreachable!(),
        };
        request = request
            .method(Method::POST)
            .header(header::CONTENT_TYPE, "application/json");
        Bytes::from(
            serde_json::to_vec(&body)
                .map_err(|_| Failure::at("AI_REQUEST_INVALID", "AI_ENCODE_REQUEST"))?,
        )
    };
    let request = request
        .body(Full::new(payload))
        .map_err(|_| Failure::at("AI_CONFIG_INVALID", "AI_BUILD_REQUEST"))?;

    // The request owns the socket and its driver. Dropping this future aborts the
    // driver even if the upstream is stalled before headers or between SSE chunks.
    let mut https = HttpsConnectorBuilder::new()
        .with_native_roots()
        .map_err(|err| Failure::transport("AI_NETWORK", "AI_TLS_ROOTS", &err))?
        .https_only()
        .enable_http1()
        .build();
    let (mut sender, _connection) = timeout(HEADER_TIMEOUT, async {
        let io = https
            .call(uri)
            .await
            .map_err(|err| Failure::transport("AI_NETWORK", "AI_CONNECT_TLS", err.as_ref()))?;
        let (sender, driver) = http1::handshake(io)
            .await
            .map_err(|err| Failure::transport("AI_NETWORK", "AI_CONNECT_HTTP", &err))?;
        Ok::<_, Failure>((sender, ConnectionTask(tokio::spawn(driver))))
    })
    .await
    .map_err(|_| Failure::at("AI_TIMEOUT", "AI_CONNECT_TLS"))??;
    let mut response = timeout(HEADER_TIMEOUT, sender.send_request(request))
        .await
        .map_err(|_| Failure::at("AI_TIMEOUT", "AI_WAIT_HEADERS"))?
        .map_err(|err| Failure::transport("AI_NETWORK", "AI_SEND_REQUEST", &err))?;
    if !response.status().is_success() {
        let status = response.status().as_u16();
        let mut failure = Failure::http(status);
        if !listing
            && matches!(status, 400 | 404 | 422)
            && timeout(Duration::from_secs(2), model_error(response.body_mut()))
                .await
                .unwrap_or(false)
        {
            failure.code = "AI_MODEL_UNAVAILABLE";
        }
        return Err(failure);
    }
    let mut body = response.into_body();
    if streaming {
        response::stream(&mut body, &id, &events).await
    } else {
        let mut bytes = Vec::new();
        while let Some(chunk) = read_chunk(&mut body, false).await? {
            if bytes.len() + chunk.len() > 4 * 1024 * 1024 {
                return Err(Failure::at("AI_RESPONSE_TOO_LARGE", "AI_READ_BODY"));
            }
            bytes.extend_from_slice(&chunk);
        }
        response::complete(&bytes, listing, verifying)
    }
}

pub async fn read_chunk(body: &mut Incoming, streaming: bool) -> Result<Option<Bytes>, Failure> {
    let step = if streaming {
        "AI_READ_STREAM"
    } else {
        "AI_READ_BODY"
    };
    loop {
        let Some(frame) = timeout(IDLE_TIMEOUT, body.frame())
            .await
            .map_err(|_| Failure::at("AI_TIMEOUT", step))?
        else {
            return Ok(None);
        };
        let data = frame.map_err(|err| {
            Failure::transport(
                if streaming {
                    "AI_STREAM_INTERRUPTED"
                } else {
                    "AI_NETWORK"
                },
                step,
                &err,
            )
        })?;
        if let Ok(bytes) = data.into_data() {
            return Ok(Some(bytes));
        }
    }
}
