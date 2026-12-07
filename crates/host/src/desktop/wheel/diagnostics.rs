use super::{Notices, WheelNotice, replay::ReplayFailure};
use lesportal_ui::zh;
use std::{
    cell::RefCell,
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    sync::mpsc::{self, SyncSender, TrySendError},
    thread::{self, JoinHandle},
    time::{SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle,
};

const HEADER: &[u8] = b"LesPortal wheel replay diagnostics v1\n";
const LIMIT: u64 = 1024 * 1024;
const NAME: &str = "wheel-errors.log";
const BACKUP: &str = "wheel-errors.log.1";

struct Record {
    at: SystemTime,
    failure: ReplayFailure,
}

#[derive(Clone)]
pub(super) struct Reporter {
    send: SyncSender<Record>,
    notices: Notices,
}

thread_local! {
    // Reentrant replay callbacks can arrive while DRIVER is borrowed.
    pub(super) static HOOK_REPORTER: RefCell<Option<Reporter>> = const { RefCell::new(None) };
}

pub(super) fn report_from_hook(issue: &ReplayFailure) {
    HOOK_REPORTER.with_borrow(|reporter| {
        if let Some(reporter) = reporter {
            reporter.report(issue);
        }
    });
}

impl Reporter {
    pub(super) fn start(
        platform_dir: PathBuf,
        notices: Notices,
    ) -> io::Result<(Self, JoinHandle<()>)> {
        let (send, records) = mpsc::sync_channel::<Record>(256);
        let output = notices.clone();
        let worker = thread::Builder::new()
            .name("lesportal-wheel-diagnostics".into())
            .spawn(move || {
                for record in records {
                    let result = write_record(&platform_dir, &record);
                    notify(
                        &output,
                        record.failure.stale,
                        result.err().map(|e| e.to_string()),
                    );
                }
            })?;
        Ok((Self { send, notices }, worker))
    }

    pub(super) fn report(&self, issue: &ReplayFailure) {
        let record = Record {
            at: SystemTime::now(),
            failure: *issue,
        };
        let reason = match self.send.try_send(record) {
            Ok(()) => return,
            Err(TrySendError::Full(_)) => zh!("wheel.runtime.replayLogBusy"),
            Err(TrySendError::Disconnected(_)) => zh!("wheel.runtime.replayLogStopped"),
        };
        notify(&self.notices, issue.stale, Some(reason.to_owned()));
    }
}

fn notify(notices: &Notices, stale: bool, error: Option<String>) {
    let mut message = if stale {
        String::new()
    } else {
        zh!("wheel.runtime.replay").to_owned()
    };
    if let Some(error) = error {
        message.push_str(&format!(zh!("wheel.runtime.replayLogFailed"), error));
    }
    if !message.is_empty() {
        let _ = notices.try_send(WheelNotice::platform(message));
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

fn open_log(path: &Path) -> io::Result<File> {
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
        file.write_all(HEADER)?;
    } else {
        let mut header = [0; HEADER.len()];
        file.read_exact(&mut header)?;
        if header.as_slice() != HEADER {
            return Err(io::Error::other(zh!("wheel.runtime.replayLogUnsafe")));
        }
    }
    Ok(file)
}

fn write_record(platform: &Path, record: &Record) -> io::Result<()> {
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
    let path = platform.join(NAME);
    let mut file = open_log(&path)?;
    let stamp = record
        .at
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let ReplayFailure {
        id,
        stage,
        inserted,
        win32,
        stale,
    } = record.failure;
    let outcome = if stale { "stale" } else { "failed" };
    let mut line = format!(
        "time_unix_ms={stamp} host_pid={} gesture_id={id} outcome={outcome} stage={stage}",
        std::process::id()
    );
    if let Some(inserted) = inserted {
        line.push_str(&format!(" inserted={inserted}"));
    }
    if let Some(win32) = win32 {
        line.push_str(&format!(" win32={win32}"));
    }
    line.push('\n');
    if file.seek(SeekFrom::End(0))? + line.len() as u64 > LIMIT {
        // Hold both verified files against writers and replacement throughout rotation.
        // Flush the backup before retiring the same bytes from the active log.
        let mut backup = open_log(&platform.join(BACKUP))?;
        file.rewind()?;
        backup.rewind()?;
        let copied = io::copy(&mut file, &mut backup)?;
        backup.set_len(copied)?;
        backup.sync_data()?;
        file.set_len(HEADER.len() as u64)?;
        file.seek(SeekFrom::End(0))?;
    }
    file.write_all(line.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn issue(stale: bool) -> ReplayFailure {
        ReplayFailure {
            id: 17,
            stage: if stale { "new_input" } else { "send_input" },
            inserted: Some(0),
            win32: Some(5),
            stale,
        }
    }

    fn platform(root: &tempfile::TempDir) -> PathBuf {
        let dir = root.path().join("data/platform");
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn replay_diagnostics_are_lazy_and_drain_before_exit() {
        let root = tempfile::tempdir().unwrap();
        let dir = platform(&root);
        let (tx, rx) = async_channel::unbounded();
        let (reporter, worker) = Reporter::start(dir.clone(), tx).unwrap();
        assert!(!dir.join(NAME).exists());
        reporter.report(&issue(true));
        reporter.report(&issue(false));
        drop(reporter);
        worker.join().unwrap();
        let notice = rx.try_recv().unwrap();
        assert_eq!(notice.plugin, None);
        assert_eq!(notice.reason, zh!("wheel.runtime.replay"));
        assert!(rx.try_recv().is_err());
        let log = fs::read_to_string(dir.join(NAME)).unwrap();
        assert!(log.contains("gesture_id=17 outcome=stale stage=new_input"));
        assert!(log.contains("gesture_id=17 outcome=failed stage=send_input inserted=0 win32=5"));
    }

    #[test]
    fn rotation_replaces_only_the_previous_backup() {
        let root = tempfile::tempdir().unwrap();
        let dir = platform(&root);
        let record = Record {
            at: SystemTime::now(),
            failure: issue(false),
        };
        for marker in [b'x', b'y'] {
            let mut full = HEADER.to_vec();
            full.resize(LIMIT as usize, marker);
            fs::write(dir.join(NAME), &full).unwrap();
            write_record(&dir, &record).unwrap();
            assert_eq!(fs::read(dir.join(BACKUP)).unwrap(), full);
            assert!(fs::metadata(dir.join(NAME)).unwrap().len() < LIMIT);
        }
    }

    #[test]
    fn unsafe_file_is_preserved_and_write_failure_is_reported() {
        let root = tempfile::tempdir().unwrap();
        let dir = platform(&root);
        let other = root.path().join("unrelated.txt");
        fs::write(&other, HEADER).unwrap();
        // Even a file with the expected signature cannot be appended via a second hard link.
        fs::hard_link(&other, dir.join(NAME)).unwrap();
        let (tx, rx) = async_channel::unbounded();
        let (reporter, worker) = Reporter::start(dir.clone(), tx).unwrap();
        reporter.report(&issue(false));
        drop(reporter);
        worker.join().unwrap();
        let notice = rx.try_recv().unwrap();
        assert_eq!(notice.plugin, None);
        assert!(notice.reason.contains(zh!("wheel.runtime.replay")));
        assert!(notice.reason.contains(zh!("wheel.runtime.replayLogUnsafe")));
        assert_eq!(fs::read(&other).unwrap(), HEADER);
        fs::remove_file(dir.join(NAME)).unwrap();
        fs::write(dir.join(NAME), b"unrelated file").unwrap();
        assert!(
            write_record(
                &dir,
                &Record {
                    at: SystemTime::now(),
                    failure: issue(false)
                }
            )
            .is_err()
        );
        assert_eq!(fs::read(dir.join(NAME)).unwrap(), b"unrelated file");
    }
}
