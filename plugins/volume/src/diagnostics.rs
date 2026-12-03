use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::PathBuf,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

static LOG: Mutex<()> = Mutex::new(());

/// Keep only Host execution IDs, stable step names and numeric native errors.
pub(crate) fn record(execution: Option<&str>, step: &str, system_code: Option<u32>) {
    let Some(cache) = std::env::var_os("LESPORTAL_PLUGIN_CACHE_DIR") else {
        return;
    };
    let _guard = LOG.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let path = PathBuf::from(cache).join("volume-diagnostics.log");
    if fs::metadata(&path).is_ok_and(|m| m.len() >= 1024 * 1024) {
        let previous = path.with_extension("previous.log");
        let _ = fs::remove_file(&previous);
        let _ = fs::rename(&path, previous);
    }
    let execution = execution.filter(|id| {
        id.len() == 36
            && id.bytes().enumerate().all(|(i, b)| match i {
                8 | 13 | 18 | 23 => b == b'-',
                _ => b.is_ascii_hexdigit(),
            })
    });
    let event = serde_json::json!({
        "unixMs": SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64,
        "execution": execution,
        "step": step,
        "systemCode": system_code,
    });
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{event}");
    }
}
