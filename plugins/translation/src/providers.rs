use bytes::Bytes;
use hyper::{Request, header};
use serde_json::{Value, json};
use url::form_urlencoded;

use crate::{
    http::{self, LookupError, Reply},
    translation::{Direction, TranslationError, input_too_long},
};

fn validate(source: &str) -> Result<(), LookupError> {
    if source.trim().is_empty() {
        return Err(LookupError::new("EMPTY", TranslationError::Empty.message()));
    }
    if input_too_long(source) {
        return Err(LookupError::new(
            "INPUT_TOO_LONG",
            TranslationError::TooLong.message(),
        ));
    }
    Ok(())
}

fn invalid_reply() -> LookupError {
    LookupError::new("INVALID_REPLY", "翻译服务未返回有效译文，请稍后重试。")
}

// Error bodies can include the entire source text. Only surface fixed messages.
fn decode(reply: Reply) -> Result<Value, LookupError> {
    if !reply.status.is_success() {
        let status = reply.status.as_u16();
        let (step, message) = match status {
            400 | 413 | 414 | 422 => ("INVALID_INPUT", "翻译服务未接受原文，请缩短或分段翻译。"),
            401 | 403 => ("ACCESS_DENIED", "翻译服务拒绝了请求，请选择其他来源。"),
            408 | 504 => ("TIMEOUT", "翻译请求超时，请稍后重试。"),
            429 => ("RATE_LIMIT", "翻译请求过于频繁，请稍后重试。"),
            _ => ("HTTP_STATUS", "翻译服务暂时不可用，请稍后重试。"),
        };
        return Err(LookupError {
            http_status: Some(status),
            ..LookupError::new(step, message)
        });
    }
    serde_json::from_slice(&reply.bytes).map_err(|_| invalid_reply())
}

fn translated_text(field: &Value) -> Result<String, LookupError> {
    field
        .as_str()
        .filter(|text| !text.trim().is_empty() && !text.contains('\0'))
        .map(str::to_owned)
        .ok_or_else(invalid_reply)
}

pub async fn index_translate(source: &str, direction: Direction) -> Result<String, LookupError> {
    validate(source)?;
    let target = if direction.targets_english(source) {
        "英语"
    } else {
        "中文"
    };
    let content =
        format!("请将以下文本翻译为{target}，直接输出翻译结果，不要进行任何解释。\n\n{source}");
    let body = json!({
        "model": "Index-Translate-35B-A3B",
        "temperature": 0.0,
        "stream": false,
        "chat_template_kwargs": { "enable_thinking": false },
        "messages": [{"role": "user", "content": content}]
    });
    let reply = http::send(
        "index-translate.bilibili.com",
        Request::post("/v1/chat/completions").header(header::CONTENT_TYPE, "application/json"),
        Bytes::from(body.to_string()),
    )
    .await?;
    let data = decode(reply)?;
    let choice = &data["choices"][0];
    match choice["finish_reason"].as_str() {
        Some("stop") => translated_text(&choice["message"]["content"]),
        Some("length") => Err(LookupError::new(
            "TRUNCATED",
            TranslationError::Truncated.message(),
        )),
        Some("content_filter") => Err(LookupError::new(
            "FILTERED",
            TranslationError::Filtered.message(),
        )),
        _ => Err(invalid_reply()),
    }
}

pub async fn qq(source: &str, direction: Direction) -> Result<String, LookupError> {
    validate(source)?;
    let (from, to) = if direction.targets_english(source) {
        ("中文", "英文")
    } else {
        ("英文", "中文")
    };
    let body = form_urlencoded::Serializer::new(String::new())
        .append_pair("type", "qqfy")
        .append_pair("from", from)
        .append_pair("to", to)
        .append_pair("msg", source)
        .finish();
    let reply = http::send(
        "xiaoapi.cn",
        Request::post("/v1/zs_fanyi.php")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded"),
        Bytes::from(body),
    )
    .await?;
    let data = decode(reply)?;
    if data["errcode"] == 11005 || data["code"] == 429 {
        return Err(LookupError::new(
            "RATE_LIMIT",
            "翻译请求过于频繁，请稍后重试。",
        ));
    }
    if data["code"] != 200 {
        if matches!(
            data["errcode"].as_u64(),
            Some(11006..=11010 | 11017 | 11021..=11022)
        ) {
            return Err(LookupError::new(
                "TEMPORARY",
                "慕名 API 暂时无法完成翻译，请稍后重试。",
            ));
        }
        return Err(invalid_reply());
    }
    // Identify the echo before choosing the other field as the translation.
    let original = source.trim();
    if data["text"].as_str().map(str::trim) == Some(original) {
        translated_text(&data["msg"])
    } else if data["msg"].as_str().map(str::trim) == Some(original) {
        translated_text(&data["text"])
    } else {
        Err(invalid_reply())
    }
}

fn my_memory_quota() -> LookupError {
    LookupError::new(
        "QUOTA_EXHAUSTED",
        "当前网络的 MyMemory 每日额度已用完，请换用其他来源。",
    )
}

pub async fn my_memory(source: &str, direction: Direction) -> Result<String, LookupError> {
    validate(source)?;
    // MyMemory accepts a single UTF-8 segment. Never split it into extra requests.
    if source.len() > 500 {
        return Err(LookupError::new(
            "INPUT_TOO_LONG",
            "MyMemory 每次最多接收 500 个 UTF-8 字节，请缩短原文。",
        ));
    }
    if source.trim().contains(['\r', '\n', '\u{2028}', '\u{2029}']) {
        return Err(LookupError::new(
            "INVALID_INPUT",
            "MyMemory 每次只支持一段原文，请分段翻译。",
        ));
    }
    let pair = if direction.targets_english(source) {
        "zh-CN|en"
    } else {
        "en|zh-CN"
    };
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("q", source)
        .append_pair("langpair", pair)
        .finish();
    let path = format!("/get?{query}");
    let reply = http::send(
        "api.mymemory.translated.net",
        Request::get(path),
        Bytes::new(),
    )
    .await?;
    if reply.status.as_u16() == 429
        && serde_json::from_slice::<Value>(&reply.bytes)
            .is_ok_and(|data| data["quotaFinished"] == true)
    {
        return Err(LookupError {
            http_status: Some(429),
            ..my_memory_quota()
        });
    }
    let data = decode(reply)?;
    if data["quotaFinished"] == true {
        return Err(my_memory_quota());
    }
    if data["responseStatus"] == 429 {
        return Err(LookupError::new(
            "RATE_LIMIT",
            "翻译请求过于频繁，请稍后重试。",
        ));
    }
    if data["responseStatus"] != 200 {
        return Err(invalid_reply());
    }
    translated_text(&data["responseData"]["translatedText"])
}
