use serde_json::json;
use std::{
    io::{self, Write},
    panic,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

// There is one active invocation per screenshot process. Keep only host-issued
// IDs and fixed operation names so a panic never copies user content or paths.
static ACTIVE: Mutex<Option<(Uuid, &'static str)>> = Mutex::new(None);

pub fn begin(id: &str) {
    if let Ok(mut active) = ACTIVE.lock() {
        *active = Uuid::parse_str(id).ok().map(|id| (id, "CAPTURE_BEGIN"));
    }
}

pub fn stage(id: &str, stage: &'static str) {
    if let Ok(mut active) = ACTIVE.lock()
        && let Some((current, operation)) = active.as_mut()
        && Uuid::parse_str(id).ok() == Some(*current)
    {
        *operation = stage;
    }
}

pub fn end() {
    if let Ok(mut active) = ACTIVE.lock() {
        *active = None;
    }
}

fn snapshot(name: &str, fault: serde_json::Value) -> io::Result<()> {
    let cache = std::env::var_os("LESPORTAL_PLUGIN_CACHE_DIR")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("缺少插件缓存目录"))?;
    let active = ACTIVE.try_lock().ok().and_then(|value| *value);
    let runtime = std::env::var("LESPORTAL_RUNTIME_ID")
        .ok()
        .and_then(|v| Uuid::parse_str(&v).ok());
    let entry = json!({
        "unixMs": SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64,
        "version": env!("CARGO_PKG_VERSION"), "pid": std::process::id(),
        "runtime": runtime.map(|id| id.to_string()),
        "execution": active.map(|(id, _)| id.to_string()),
        "operation": active.map(|(_, operation)| operation), "fault": fault,
    });
    let mut temp = tempfile::NamedTempFile::new_in(&cache)?;
    writeln!(temp, "{entry}")?;
    temp.as_file().sync_all()?;
    temp.persist(cache.join(name))?;
    Ok(())
}

pub fn install_panic_hook() {
    static WRITING: AtomicBool = AtomicBool::new(false);
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
            .unwrap_or_default();
        // Preserve the original location if unwinding reaches a Win32 callback.
        if !message.contains("panic in a function that cannot unwind")
            && !WRITING.swap(true, Ordering::AcqRel)
        {
            let location = info.location().map(|at| {
                json!({
                    "file": Path::new(at.file()).file_name().and_then(|f| f.to_str()),
                    "line": at.line(), "column": at.column()
                })
            });
            let kind = if message.contains("already borrowed")
                || message.contains("already mutably borrowed")
                || message.contains("BorrowMutError")
            {
                "BORROW_CONFLICT"
            } else {
                "RUST_PANIC"
            };
            let fault = json!({"type": kind, "location": location});
            let _ = snapshot("last-panic.json", fault);
            WRITING.store(false, Ordering::Release);
        }
        previous(info);
    }));
}

pub fn ipc_error(error: &io::Error) {
    let fault = json!({"type": "IPC_ERROR", "kind": format!("{:?}", error.kind()), "win32": error.raw_os_error()});
    let _ = snapshot("last-ipc-error.json", fault);
}
