use std::{error::Error, io, time::Duration};

use bytes::Bytes;
use http_body_util::{BodyExt, Empty};
use hyper::{Request, Uri, client::conn::http1, header};
use hyper_rustls::HttpsConnectorBuilder;
use tokio::{task::JoinHandle, time::timeout};
use tower_service::Service;
use url::form_urlencoded;

use crate::translation::{Example, MAX_INPUT_UTF16, Meaning};

mod parse;

pub const WEBSITE: &str = "https://fanyi.youdao.com/index.html#/TextTranslate";
const HOST: &str = "dict.youdao.com";
const TIMEOUT: Duration = Duration::from_secs(12);
const MAX_REPLY_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub headword: String,
    pub uk_phonetic: Option<String>,
    pub us_phonetic: Option<String>,
    pub phonetic: Option<String>,
    pub meanings: Vec<Meaning>,
    pub examples: Vec<Example>,
    pub translation: Option<String>,
}

#[derive(Clone, Debug)]
pub enum LookupResult {
    Entry(Entry),
    NotFound,
    NoTranslation,
}

#[derive(Debug)]
pub struct LookupError {
    pub step: &'static str,
    pub message: &'static str,
    pub system_code: Option<u32>,
    pub http_status: Option<u16>,
}

impl LookupError {
    fn new(step: &'static str, message: &'static str) -> Self {
        Self {
            step,
            message,
            system_code: None,
            http_status: None,
        }
    }

    fn network(step: &'static str, error: &(dyn Error + 'static)) -> Self {
        let mut failure = Self::new(step, "无法连接有道或读取回复，请检查网络后重试。");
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

    fn status(status: u16) -> Self {
        let (step, message) = match status {
            401 | 403 => ("YOUDAO_ACCESS_DENIED", "有道暂未允许此次查询。"),
            408 | 504 => ("YOUDAO_TIMEOUT", "有道查询超时，请稍后重试。"),
            413 | 414 => (
                "YOUDAO_QUERY_TOO_LONG",
                "有道无法接收这么长的原文，请分段查询。",
            ),
            429 => ("YOUDAO_RATE_LIMIT", "有道查询过于频繁，请稍后重试。"),
            _ => ("YOUDAO_HTTP_STATUS", "有道查询暂时不可用，请稍后重试。"),
        };
        Self {
            http_status: Some(status),
            ..Self::new(step, message)
        }
    }

    fn invalid_reply() -> Self {
        Self::new("YOUDAO_INVALID_REPLY", "有道返回了无法解析的查询结果。")
    }
}

// A cancelled lookup owns the driver as well as the response body.
struct Connection(JoinHandle<Result<(), hyper::Error>>);

impl Drop for Connection {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub async fn lookup(source: &str) -> Result<LookupResult, LookupError> {
    if source.trim().is_empty() {
        return Err(LookupError::new("YOUDAO_EMPTY", "请输入要查询的原文。"));
    }
    if source.encode_utf16().count() > MAX_INPUT_UTF16 {
        return Err(LookupError::new(
            "YOUDAO_QUERY_TOO_LONG",
            "原文超过 10,000 个 UTF-16 单元，请分段查询。",
        ));
    }
    let bytes = timeout(TIMEOUT, fetch(source))
        .await
        .map_err(|_| LookupError::new("YOUDAO_TIMEOUT", "有道查询超时，请稍后重试。"))??;
    parse::entry(&bytes, source)
}

async fn fetch(source: &str) -> Result<Vec<u8>, LookupError> {
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("q", source)
        .append_pair("le", "en")
        .append_pair("doctype", "json")
        .finish();
    let path = format!("/jsonapi?{query}");
    let request = Request::get(path)
        .header(header::HOST, HOST)
        .header(header::ACCEPT, "application/json")
        .header(
            header::USER_AGENT,
            concat!("LesPortal-Translation/", env!("CARGO_PKG_VERSION")),
        )
        .body(Empty::<Bytes>::new())
        .map_err(|_| LookupError::new("YOUDAO_BUILD_REQUEST", "无法创建有道查询。"))?;

    let mut https = HttpsConnectorBuilder::new()
        .with_native_roots()
        .map_err(|err| LookupError::network("YOUDAO_TLS_ROOTS", &err))?
        .https_only()
        .enable_http1()
        .build();
    let stream = https
        .call(Uri::from_static("https://dict.youdao.com/"))
        .await
        .map_err(|err| LookupError::network("YOUDAO_CONNECT", err.as_ref()))?;
    let (mut sender, driver) = http1::handshake(stream)
        .await
        .map_err(|err| LookupError::network("YOUDAO_HTTP_HANDSHAKE", &err))?;
    let _connection = Connection(tokio::spawn(driver));
    let response = sender
        .send_request(request)
        .await
        .map_err(|err| LookupError::network("YOUDAO_SEND", &err))?;
    if !response.status().is_success() {
        return Err(LookupError::status(response.status().as_u16()));
    }

    let mut bytes = Vec::new();
    let mut body = response.into_body();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|err| LookupError::network("YOUDAO_READ", &err))?;
        if let Ok(data) = frame.into_data() {
            if data.len() > MAX_REPLY_BYTES - bytes.len() {
                return Err(LookupError::new(
                    "YOUDAO_REPLY_TOO_LARGE",
                    "有道回复过大，请缩短原文后重试。",
                ));
            }
            bytes.extend_from_slice(&data);
        }
    }
    Ok(bytes)
}
