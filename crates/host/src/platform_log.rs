use lesportal_ui::zh;
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle,
};

pub(crate) const LIMIT: u64 = 1024 * 1024;

// Do not forward arbitrary error strings, paths, arguments or plugin output.
// Only fixed diagnostic labels, timestamps, verified execution UUIDs and numeric codes.
static WRITER: Mutex<Option<mpsc::SyncSender<String>>> = Mutex::new(None);
static UNAVAILABLE: AtomicBool = AtomicBool::new(false);

thread_local! {
    static IMPORT: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

pub(crate) fn import_request() -> Option<u64> {
    IMPORT.get()
}

// Stage and enable are also used for setup and background updates. Only
// attribute work explicitly dispatched by a manual import to this timeline.
pub(crate) fn during_import<T>(id: Option<u64>, run: impl FnOnce() -> T) -> T {
    let previous = IMPORT.replace(id);
    let _reset = std::mem::DropGuard::new(previous, |old| IMPORT.set(old));
    run()
}

pub(crate) fn import_step(stage: &'static str) {
    if let Some(id) = import_request() {
        import_event(id, stage);
    }
}

/// Keep the trace free of paths, manifests, arguments and error text.
pub(crate) fn import_event(id: u64, stage: &'static str) {
    use std::sync::OnceLock;
    static CLOCK: OnceLock<Option<Instant>> = OnceLock::new();
    static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let start = CLOCK.get_or_init(|| {
        (crate::installation::tracing_import()
            || (cfg!(test)
                && std::env::var_os("LESPORTAL_IMPORT_TRACE").as_deref()
                    == Some(std::ffi::OsStr::new("1"))))
        .then(Instant::now)
    });
    if let Some(start) = start {
        // Timestamp here, before queuing. The writer itself can be delayed by I/O.
        let line = format!(
            "import pid={} request={id} seq={} elapsed_ms={} stage={stage}\n",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed),
            start.elapsed().as_millis()
        );
        if let Some(tx) = WRITER.lock().unwrap().as_ref() {
            let _ = tx.try_send(line);
        }
    }
}

pub(crate) fn unavailable() -> bool {
    UNAVAILABLE.load(Ordering::Acquire)
}

pub(crate) struct Writer(Option<std::thread::JoinHandle<()>>);

pub(crate) fn start(platform: std::path::PathBuf) -> Option<Writer> {
    let (tx, rx) = mpsc::sync_channel::<String>(256);
    let worker = std::thread::Builder::new()
        .name("host-diagnostics".into())
        .spawn(move || {
            // Import tracing shares the Fast identity but has its own log.
            let mut summary = (crate::installation::is_fast()
                && !crate::installation::tracing_import())
            .then(crate::performance::LocalSummary::default);
            let interval = Duration::from_secs(5);
            let mut due = Instant::now() + interval;
            loop {
                let line = if let Some(summary) = summary.as_mut() {
                    // A steady stream of diagnostics cannot postpone the check.
                    if Instant::now() >= due {
                        summary.flush(&platform);
                        due = Instant::now() + interval;
                    }
                    match rx.recv_timeout(due.saturating_duration_since(Instant::now())) {
                        Ok(line) => line,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            if !crate::desktop::system_ending() {
                                summary.flush(&platform);
                            }
                            break;
                        }
                    }
                } else {
                    let Ok(line) = rx.recv() else { break };
                    line
                };

                if line.starts_with("import ") {
                    if append(
                        &platform,
                        "import-timing.log",
                        "import-timing.log.1",
                        b"LesPortal import timing v1\n",
                        &line,
                    )
                    .is_err()
                    {
                        UNAVAILABLE.store(true, Ordering::Release);
                    }
                    continue;
                }
                if let Err(e) = append(
                    &platform,
                    "host-diagnostics.log",
                    "host-diagnostics.log.1",
                    b"LesPortal host diagnostics v1\n",
                    &line,
                ) {
                    UNAVAILABLE.store(true, Ordering::Release);
                    crate::plugin_process::host_log(format_args!(
                        "event=host_log_failed system_code={:?} {}",
                        e.raw_os_error(),
                        line.trim_end()
                    ));
                }
            }
        })
        .inspect_err(|_| UNAVAILABLE.store(true, Ordering::Release))
        .ok()?;
    *WRITER.lock().unwrap() = Some(tx);
    lesportal_ui::design::install_ui_diagnostics(|step| record(step, None, None));
    Some(Writer(Some(worker)))
}

impl Drop for Writer {
    fn drop(&mut self) {
        WRITER.lock().unwrap().take();
        if !crate::desktop::system_ending()
            && let Some(worker) = self.0.take()
        {
            let _ = worker.join();
        }
    }
}

pub(crate) fn record(step: &'static str, execution: Option<&str>, system_code: Option<i32>) {
    submit(record_line(step, execution, system_code.map(i64::from)));
}

// Never serialize the driver error: it may contain SQL, input or paths.
pub(crate) fn catalog_failure(step: &'static str, error: &(dyn std::error::Error + 'static)) {
    use std::fmt::Write as _;
    let os_code = error
        .downcast_ref::<io::Error>()
        .and_then(io::Error::raw_os_error);
    let mut line = record_line(step, None, os_code.map(i64::from));
    if let Some(sqlite) = error
        .downcast_ref::<rusqlite::Error>()
        .and_then(|e| e.sqlite_error())
    {
        let _ = write!(line, " sqlite_code={}", sqlite.extended_code);
    }
    submit(line);
}

fn record_line(step: &'static str, execution: Option<&str>, system_code: Option<i64>) -> String {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let mut line = format!(
        "time_unix_ms={stamp} host_pid={} step={step}",
        std::process::id()
    );
    if let Some(id) = execution.and_then(|id| uuid::Uuid::parse_str(id).ok()) {
        line.push_str(&format!(" execution_id={id}"));
    }
    if let Some(code) = system_code {
        line.push_str(&format!(" system_code={code}"));
    }
    line
}

fn submit(mut line: String) {
    line.push('\n');
    let failed = match WRITER.lock().unwrap().as_ref() {
        Some(tx) => match tx.try_send(line) {
            Ok(()) => return,
            Err(mpsc::TrySendError::Full(line) | mpsc::TrySendError::Disconnected(line)) => line,
        },
        None => line,
    };
    UNAVAILABLE.store(true, Ordering::Release);
    crate::plugin_process::host_log(format_args!(
        "event=host_log_unavailable {}",
        failed.trim_end()
    ));
}

/// Compare the foreground queue's keyboard focus with this root window.
/// During activation the two reads can disagree. Never use this as a grant.
pub(crate) fn keyboard_focus(hwnd: usize) -> &'static str {
    use windows_sys::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{GUITHREADINFO, GetForegroundWindow, GetGUIThreadInfo, IsChild},
    };
    let target = hwnd as HWND;
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    let before = unsafe { GetForegroundWindow() };
    if target.is_null() || unsafe { GetGUIThreadInfo(0, &mut info) } == 0 {
        return "unavailable";
    }
    let after = unsafe { GetForegroundWindow() };
    if before != after || info.hwndActive != after {
        "transition"
    } else if after.is_null() {
        "no_foreground"
    } else if after != target {
        "other_foreground"
    } else if info.hwndFocus.is_null() {
        "no_focus"
    } else if info.hwndFocus == target {
        "target"
    } else if unsafe { IsChild(target, info.hwndFocus) } != 0 {
        "target_child"
    } else {
        "other_focus"
    }
}

#[derive(Default)]
pub(crate) struct FocusEvidence {
    pub event: bool,
    pub sampled: bool,
}

impl FocusEvidence {
    fn label(&self) -> &'static str {
        match (self.event, self.sampled) {
            (true, true) => "both",
            (true, false) => "event_only",
            (false, true) => "sample_only",
            (false, false) => "neither",
        }
    }
}

/// The OS flag does not identify a device or a remote-control application.
#[derive(Clone, Copy)]
pub(crate) struct WheelInput {
    pub down_injected: bool,
    pub up_injected: Option<bool>,
    pub fallback: &'static str,
}

/// One bounded snapshot per handoff. All labels originate in Host branches,
/// never in a manifest, plugin response, error string or window property.
#[derive(Default)]
pub(crate) struct ForegroundTrace {
    pub phase: &'static str,
    pub reason: &'static str,
    pub focus: &'static str,
    pub route: &'static str,
    pub sample: &'static str,
    pub history: &'static str,
    pub source_identity: &'static str,
    pub divergence: &'static str,
    pub event_race: &'static str,
    pub wheel_focus: FocusEvidence,
    pub target_focus: FocusEvidence,
    pub wheel: &'static str,
    pub wheel_input: Option<WheelInput>,
    pub native_release: &'static str,
    pub release_to_claim_us: Option<u64>,
    pub wheel_no_activate: &'static str,
    pub wheel_input_tick: &'static str,
    pub wheel_input_link: &'static str,
    pub wheel_keyboard: &'static str,
    pub claim: &'static str,
    pub claim_code: Option<u32>,
    pub verify: &'static str,
    pub retired: &'static str,
    pub pregrant: &'static str,
    pub pregrant_code: Option<u32>,
    pub grant: &'static str,
    pub grant_code: Option<u32>,
    pub attempt: &'static str,
    pub attempt_code: Option<u32>,
    pub at_receipt: &'static str,
    pub receipt_sample: &'static str,
    pub receipt_keyboard: &'static str,
    pub final_keyboard: &'static str,
    pub recheck: &'static str,
    pub wait: &'static str,
}

impl ForegroundTrace {
    pub(crate) fn record(
        self,
        entry: &'static str,
        stage: &'static str,
        status: &'static str,
        execution: Option<&str>,
        code: Option<u32>,
        elapsed: Duration,
    ) {
        use std::fmt::Write as _;
        let step = match status {
            // Drop has no protocol result. Preserve the observed cancellation
            // in this log without changing IPC replies or performance counters.
            "unavailable"
                if stage == "execution_closed"
                    && matches!(
                        self.reason,
                        "queue_cancelled" | "cancel_requested" | "peer_cancelled"
                    ) =>
            {
                "foreground_cancelled"
            }
            "cancelled" => "foreground_cancelled",
            "denied" => "foreground_denied",
            "timeout" => "foreground_timeout",
            "unavailable" => "foreground_unavailable",
            _ => return,
        };
        let reason = match (stage, status) {
            _ if !self.reason.is_empty() => self.reason,
            (_, "cancelled") if !self.retired.is_empty() => self.retired,
            (_, "cancelled") if !self.route.is_empty() => self.route,
            ("source_focus" | "queue" | "activate" | "direct_activate", "cancelled") => self.focus,
            (_, "unavailable") if self.focus == "observer_unavailable" => self.focus,
            ("window_identity", _) if self.phase == "accepted" => "window_not_pinned",
            ("window_identity", _) => "window_no_longer_live",
            ("window_ready", "timeout") => "ready_timeout",
            ("source_focus", "timeout") => "prepare_timeout",
            (_, "timeout") if self.attempt == "pending" => "receipt_timeout",
            (_, "timeout") => "verification_timeout",
            ("activate" | "direct_activate", "denied") => self.attempt,
            ("grant" | "pregrant", "denied") => "delegation_denied",
            _ => stage,
        };
        let mut line = record_line(step, execution, code.map(i64::from));
        let _ = write!(line, " elapsed_ms={}", elapsed.as_millis());
        if let Some(us) = self.release_to_claim_us {
            let _ = write!(line, " release_to_claim_us={us}");
        }
        let flag = |injected| if injected { "injected" } else { "unmarked" };
        let (down, up, fallback) = self.wheel_input.map_or(("", "", ""), |input| {
            (
                flag(input.down_injected),
                input.up_injected.map_or("unknown", flag),
                input.fallback,
            )
        });
        for (name, value) in [
            ("entry", entry),
            ("stage", stage),
            ("phase", self.phase),
            ("reason", reason),
            ("focus", self.focus),
            ("route", self.route),
            ("sample", self.sample),
            ("history", self.history),
            ("source_identity", self.source_identity),
            ("divergence", self.divergence),
            ("event_race", self.event_race),
            ("wheel_focus", self.wheel_focus.label()),
            ("target_focus", self.target_focus.label()),
            ("wheel", self.wheel),
            ("wheel_down", down),
            ("wheel_up", up),
            ("native_release", self.native_release),
            ("native_fallback", fallback),
            ("wheel_no_activate", self.wheel_no_activate),
            ("wheel_input_tick", self.wheel_input_tick),
            ("wheel_input_link", self.wheel_input_link),
            ("wheel_keyboard", self.wheel_keyboard),
            ("wheel_claim", self.claim),
            ("wheel_verify", self.verify),
            ("wheel_retire", self.retired),
            ("pregrant", self.pregrant),
            ("grant", self.grant),
            ("attempt", self.attempt),
            ("at_receipt", self.at_receipt),
            ("receipt_sample", self.receipt_sample),
            ("receipt_keyboard", self.receipt_keyboard),
            ("final_keyboard", self.final_keyboard),
            ("recheck", self.recheck),
            ("wait", self.wait),
        ] {
            if (1..=32).contains(&value.len())
                && value.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
            {
                let _ = write!(line, " {name}={value}");
            }
        }
        for (name, value) in [
            ("wheel_code", self.claim_code),
            ("pregrant_code", self.pregrant_code),
            ("grant_code", self.grant_code),
            ("attempt_code", self.attempt_code),
        ] {
            if let Some(value) = value {
                let _ = write!(line, " {name}={value}");
            }
        }
        submit(line);
    }
}

/// Older library commands already return localized strings. Keep only the
/// numeric Windows error while those commands are converted to typed errors.
pub(crate) fn record_failure(step: &'static str, reason: &str) {
    let code = reason
        .rsplit_once("(os error ")
        .and_then(|(_, rest)| rest.split_once(')'))
        .and_then(|(digits, _)| digits.parse().ok());
    record(step, None, code);
}

pub(crate) struct PanelFailure {
    pub request_id: u64,
    pub entry: &'static str,
    pub stage: &'static str,
    pub status: &'static str,
    pub reused: bool,
    pub elapsed: Duration,
    pub system_code: Option<u32>,
}

impl PanelFailure {
    pub(crate) fn write(&self, platform: &Path) -> io::Result<()> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let mut line = format!(
            "time_unix_ms={stamp} host_pid={} request_id={} entry={} reused={} stage={} status={} elapsed_ms={}",
            std::process::id(),
            self.request_id,
            self.entry,
            self.reused,
            self.stage,
            self.status,
            self.elapsed.as_millis()
        );
        if let Some(code) = self.system_code {
            line.push_str(&format!(" system_code={code}"));
        }
        line.push('\n');
        append(
            platform,
            "panel-activation.log",
            "panel-activation.log.1",
            b"LesPortal panel activation diagnostics v1\n",
            &line,
        )
    }
}

// Keep both managed directories and their root from being replaced during the write.
// Catalog creates them. A read-only or uninitialized installation cannot create them here.
fn pin_directory(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other(zh!("wheel.runtime.replayLogUnsafe")));
    }
    Ok(file)
}

fn open_log(path: &Path, header: &[u8]) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    let (mut file, created) = match options.open(path) {
        Ok(existing) => (existing, false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            (options.create_new(true).open(path)?, true)
        }
        Err(e) => return Err(e),
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if !file.metadata()?.is_file()
        || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || info.nNumberOfLinks != 1
        || u64::from(info.nFileSizeLow) > LIMIT
        || info.nFileSizeHigh != 0
    {
        return Err(io::Error::other(zh!("wheel.runtime.replayLogUnsafe")));
    }
    if created {
        file.write_all(header)?;
    } else {
        let mut signature = vec![0; header.len()];
        file.read_exact(&mut signature)?;
        if signature != header {
            return Err(io::Error::other(zh!("wheel.runtime.replayLogUnsafe")));
        }
    }
    Ok(file)
}

pub(crate) fn append(
    platform: &Path,
    name: &str,
    backup_name: &str,
    header: &[u8],
    line: &str,
) -> io::Result<()> {
    let platform = crate::installation::log_directory(platform);
    let data = platform
        .parent()
        .ok_or_else(|| io::Error::other(zh!("wheel.runtime.replayLogUnsafe")))?;
    let root = data
        .parent()
        .ok_or_else(|| io::Error::other(zh!("wheel.runtime.replayLogUnsafe")))?;
    let _guards = [
        pin_directory(root)?,
        pin_directory(data)?,
        pin_directory(platform)?,
    ];
    let path = platform.join(name);
    let mut file = open_log(&path, header)?;
    if file.seek(SeekFrom::End(0))? + line.len() as u64 > LIMIT {
        // Hold both verified files against writers and replacement throughout rotation.
        // Flush the backup before retiring the same bytes from the active log.
        let mut backup = open_log(&platform.join(backup_name), header)?;
        file.rewind()?;
        backup.rewind()?;
        let copied = io::copy(&mut file, &mut backup)?;
        backup.set_len(copied)?;
        backup.sync_data()?;
        file.set_len(header.len() as u64)?;
        file.seek(SeekFrom::End(0))?;
    }
    file.write_all(line.as_bytes())
}
