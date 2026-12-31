use bytes::Bytes;
use hyper::{Request, header};
use serde::{Deserialize, Serialize};

use crate::{
    http::{self, LookupError},
    translation::Direction,
};

const HOST: &str = "uapis.cn";
const MAX_CHARS: usize = 3_000;

#[derive(Serialize)]
struct TranslationInput<'a> {
    text: &'a str,
}

#[derive(Deserialize)]
struct Translation {
    translate: String,
}

pub async fn translate(source: &str, direction: Direction) -> Result<String, LookupError> {
    if source.trim().is_empty() {
        return Err(LookupError::new("EMPTY", "请输入要翻译的原文。"));
    }
    if source.len() > MAX_CHARS && source.chars().nth(MAX_CHARS).is_some() {
        return Err(LookupError::new(
            "INPUT_TOO_LONG",
            "UApiPro 每次最多翻译 3,000 个字符，请分段翻译。",
        ));
    }
    let target = if direction.targets_english(source) {
        "en"
    } else {
        "zh"
    };
    let path = format!("/api/v1/translate/text?to_lang={target}");
    let body = serde_json::to_vec(&TranslationInput { text: source })
        .map_err(|_| LookupError::new("BUILD_REQUEST", "无法创建翻译请求。"))?;
    let reply = http::send(
        HOST,
        Request::post(path).header(header::CONTENT_TYPE, "application/json"),
        Bytes::from(body),
    )
    .await?;
    if !reply.status.is_success() {
        let status = reply.status.as_u16();
        let exhausted = status == 429
            && serde_json::from_slice::<serde_json::Value>(&reply.bytes)
                .is_ok_and(|v| v["code"] == "VISITOR_MONTHLY_QUOTA_EXHAUSTED");
        let (step, message) = match status {
            400 | 413 => ("INVALID_INPUT", "UApiPro 未接受原文，请缩短或分段翻译。"),
            401 | 403 => (
                "ACCESS_DENIED",
                "UApiPro 暂时不允许访客翻译，请选择其他来源。",
            ),
            408 | 504 => ("TIMEOUT", "UApiPro 请求超时，请稍后重试。"),
            429 if exhausted => (
                "QUOTA_EXHAUSTED",
                "当前网络本月的 UApiPro 访客额度已用完，请换用其他来源。",
            ),
            429 => ("RATE_LIMIT", "UApiPro 请求过于频繁，请稍后重试。"),
            _ => ("HTTP_STATUS", "UApiPro 翻译暂时不可用，请稍后重试。"),
        };
        return Err(LookupError {
            http_status: Some(status),
            ..LookupError::new(step, message)
        });
    }
    serde_json::from_slice::<Translation>(&reply.bytes)
        .ok()
        .map(|t| t.translate)
        .filter(|text| !text.trim().is_empty() && !text.contains('\0'))
        .ok_or_else(|| LookupError::new("INVALID_REPLY", "UApiPro 未返回有效译文，请稍后重试。"))
}
