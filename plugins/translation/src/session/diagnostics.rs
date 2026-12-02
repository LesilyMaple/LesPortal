use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

/// Only Host execution IDs, stable operation/error codes, and numeric OS codes reach this file.
pub(super) fn record(
    execution: Option<&str>,
    child: Option<&str>,
    step: &'static str,
    code: &str,
    system_code: Option<u32>,
) {
    let Some(dir) = std::env::var_os("LESPORTAL_PLUGIN_CACHE_DIR") else {
        return;
    };
    let path = PathBuf::from(dir).join("translation-diagnostics.log");
    if fs::metadata(&path).is_ok_and(|m| m.len() >= 1024 * 1024) {
        let previous = path.with_extension("previous.log");
        let _ = fs::remove_file(&previous);
        let _ = fs::rename(&path, previous);
    }
    fn id(value: &str) -> bool {
        value.len() == 36
            && value.bytes().enumerate().all(|(i, b)| match i {
                8 | 13 | 18 | 23 => b == b'-',
                _ => b.is_ascii_hexdigit(),
            })
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let event = serde_json::json!({
            "unixMs": SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64,
            "execution": execution.filter(|s| id(s)),
            "childExecution": child.filter(|s| id(s)),
            "step": step, "code": code, "systemCode": system_code
        });
        let _ = writeln!(file, "{event}");
    }
}

pub(super) fn ai_message(code: &str) -> &'static str {
    match code {
        "AI_CONNECTION_REQUIRED"
        | "AI_NOT_CONFIGURED"
        | "AI_MODEL_REQUIRED"
        | "AI_KEY_REQUIRED" => "请在「平台设置 → AI 服务」设置默认连接、模型和 API Key。",
        "AI_PROVIDER_UNAVAILABLE"
        | "AI_PROVIDER_UNBOUND"
        | "AI_PROVIDER_INCOMPATIBLE"
        | "AI_CAPABILITY_UNAVAILABLE"
        | "AI_DEPENDENCY_UNAVAILABLE" => {
            "请启用 AI 文本服务提供者，并在「平台设置 → AI 服务」核对连接绑定。"
        }
        "AI_PERMISSION_DENIED" | "AI_CONFIRMATION_REQUIRED" | "AI_BACKGROUND_DENIED" => {
            "本次 AI 调用未获授权，请检查插件权限。"
        }
        "AI_AUTH" | "AI_KEY_UNAVAILABLE" => "AI 服务凭据不可用，请在平台 AI 设置中检查 API Key。",
        "AI_MODEL_UNAVAILABLE" => "当前模型不可用，请在平台 AI 设置中重新选择模型。",
        "AI_BALANCE" => "AI 服务账户余额不足，请检查服务商账户。",
        "AI_RATE_LIMIT" | "QUEUE_FULL" | "AI_CONFIRMATION_BUSY" => "AI 服务正忙，请稍后重试。",
        "AI_NETWORK" | "AI_TIMEOUT" | "AI_STREAM_INTERRUPTED" => {
            "AI 服务请求未完成，请检查网络后重试。"
        }
        "AI_CANCELLED" => "翻译已取消。",
        _ => "翻译请求失败，可按执行 ID 查看任务中心和本地诊断。",
    }
}
