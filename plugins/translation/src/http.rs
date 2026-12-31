use std::{error::Error, io, time::Duration};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{Request, Uri, body::Body, client::conn::http1, header};
use hyper_rustls::HttpsConnectorBuilder;
use tokio::{task::JoinHandle, time::timeout};
use tower_service::Service;

const TIMEOUT: Duration = Duration::from_secs(12);
const MAX_REPLY_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug)]
pub struct LookupError {
    pub step: &'static str,
    pub message: &'static str,
    pub system_code: Option<u32>,
    pub http_status: Option<u16>,
}

impl LookupError {
    pub(crate) fn new(step: &'static str, message: &'static str) -> Self {
        Self {
            step,
            message,
            system_code: None,
            http_status: None,
        }
    }

    fn network(step: &'static str, error: &(dyn Error + 'static)) -> Self {
        let mut failure = Self::new(step, "无法连接翻译服务或读取回复，请检查网络后重试。");
        let mut source = Some(error);
        while let Some(error) = source {
            if let Some(code) = error
                .downcast_ref::<io::Error>()
                .and_then(io::Error::raw_os_error)
            {
                failure.system_code = Some(code as u32);
                break;
            }
            source = error.source();
        }
        failure
    }
}

// A cancelled lookup owns the driver as well as the response body.
struct Connection(JoinHandle<Result<(), hyper::Error>>);

impl Drop for Connection {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub struct Reply {
    pub status: hyper::StatusCode,
    pub bytes: Bytes,
}

pub async fn send(
    host: &'static str,
    builder: hyper::http::request::Builder,
    body: Bytes,
) -> Result<Reply, LookupError> {
    let request = builder
        .header(header::HOST, host)
        .header(header::ACCEPT, "application/json")
        .header(
            header::USER_AGENT,
            concat!("LesPortal-Translation/", env!("CARGO_PKG_VERSION")),
        )
        .body(Full::new(body))
        .map_err(|_| LookupError::new("BUILD_REQUEST", "无法创建翻译请求。"))?;
    let origin = Uri::builder()
        .scheme("https")
        .authority(host)
        .path_and_query("/")
        .build()
        .map_err(|_| LookupError::new("BUILD_REQUEST", "翻译服务地址无效。"))?;
    timeout(TIMEOUT, exchange(origin, request))
        .await
        .map_err(|_| LookupError::new("TIMEOUT", "翻译请求超时，请稍后重试。"))?
}

async fn exchange(origin: Uri, request: Request<Full<Bytes>>) -> Result<Reply, LookupError> {
    let mut https = HttpsConnectorBuilder::new()
        .with_native_roots()
        .map_err(|err| LookupError::network("TLS_ROOTS", &err))?
        .https_only()
        .enable_http1()
        .build();
    let stream = https
        .call(origin)
        .await
        .map_err(|err| LookupError::network("CONNECT", err.as_ref()))?;
    let (mut sender, driver) = http1::handshake(stream)
        .await
        .map_err(|err| LookupError::network("HTTP_HANDSHAKE", &err))?;
    let _connection = Connection(tokio::spawn(driver));
    let response = sender
        .send_request(request)
        .await
        .map_err(|err| LookupError::network("SEND", &err))?;
    let status = response.status();
    let mut bytes = Vec::new();
    let mut body = response.into_body();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|err| LookupError::network("READ", &err))?;
        if let Ok(data) = frame.into_data() {
            if data.len() > MAX_REPLY_BYTES - bytes.len() {
                return Err(LookupError::new(
                    "REPLY_TOO_LARGE",
                    "翻译回复过大，请缩短原文后重试。",
                ));
            }
            // A complete first frame already owns the contiguous JSON payload.
            if bytes.is_empty() && body.is_end_stream() {
                return Ok(Reply {
                    status,
                    bytes: data,
                });
            }
            bytes.extend_from_slice(&data);
        }
    }
    Ok(Reply {
        status,
        bytes: bytes.into(),
    })
}
