use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

/// Caller supplies operation names and numeric results only. Script paths, arguments,
/// console output and user-provided action names stay outside the diagnostic record.
pub fn record(
    id: Option<&str>,
    step: &str,
    system: Option<i32>,
    exit: Option<i32>,
    elapsed_ms: Option<u64>,
) {
    let Some(directory) = std::env::var_os("LESPORTAL_PLUGIN_CACHE_DIR") else {
        return;
    };
    let path = PathBuf::from(directory).join("script-actions-diagnostics.log");
    if fs::metadata(&path).is_ok_and(|m| m.len() >= 1024 * 1024) {
        let previous = path.with_extension("previous.log");
        let _ = fs::remove_file(&previous);
        let _ = fs::rename(&path, previous);
    }
    let step = if !step.is_empty()
        && step.len() <= 64
        && step
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    {
        step
    } else {
        "SCRIPT_FAILED"
    };
    let event = serde_json::json!({
        "unixMs": SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64,
        "executionId": id.and_then(|s| uuid::Uuid::try_parse(s).ok()).map(|id| id.to_string()),
        "step": step, "systemCode": system, "exitCode": exit, "elapsedMs": elapsed_ms,
    });
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{event}");
    }
}
