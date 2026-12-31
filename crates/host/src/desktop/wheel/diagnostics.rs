use super::{Notices, WheelNotice, replay::ReplayFailure, target::TargetError};
use lesportal_ui::zh;
use std::{
    cell::RefCell,
    io,
    path::{Path, PathBuf},
    sync::mpsc::{self, SyncSender, TrySendError},
    thread::{self, JoinHandle},
    time::{SystemTime, UNIX_EPOCH},
};
const HEADER: &[u8] = b"LesPortal wheel replay diagnostics v1\n";
const NAME: &str = "wheel-errors.log";
const BACKUP: &str = "wheel-errors.log.1";

struct Record {
    at: SystemTime,
    failure: ReplayFailure,
}

enum Event {
    Performance(super::performance::Record),
    Replay(Record),
    Skipped(TargetError),
}

#[derive(Clone)]
pub(super) struct Reporter {
    send: SyncSender<Event>,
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

// An ineligible gesture did not submit an action. Keep the hook free of
// logging locks and file I/O, even if the diagnostic queue is saturated.
pub(super) fn skipped(reason: TargetError) {
    HOOK_REPORTER.with_borrow(|reporter| {
        if let Some(reporter) = reporter {
            let _ = reporter.send.try_send(Event::Skipped(reason));
        }
    });
}

pub(super) fn performance(record: super::performance::Record) {
    HOOK_REPORTER.with_borrow(|reporter| {
        if let Some(reporter) = reporter {
            let _ = reporter.send.try_send(Event::Performance(record));
        }
    });
}

impl Reporter {
    pub(super) fn start(
        platform_dir: PathBuf,
        notices: Notices,
    ) -> io::Result<(Self, JoinHandle<()>)> {
        let (send, records) = mpsc::sync_channel::<Event>(256);
        let output = notices.clone();
        let worker = thread::Builder::new()
            .name("lesportal-wheel-diagnostics".into())
            .spawn(move || {
                for event in records {
                    match event {
                        Event::Performance(sample) => {
                            if let Err(e) = sample.write(&platform_dir) {
                                crate::platform_log::record(
                                    "wheel_performance_write",
                                    None,
                                    e.raw_os_error(),
                                );
                            }
                        }
                        Event::Skipped(reason) => crate::platform_log::record(
                            reason.stage,
                            None,
                            reason.win32.map(|code| code as i32),
                        ),
                        Event::Replay(record) => {
                            let result = write_record(&platform_dir, &record);
                            notify(
                                &output,
                                record.failure.stale,
                                result.err().map(|e| e.to_string()),
                            );
                        }
                    }
                }
            })?;
        Ok((Self { send, notices }, worker))
    }

    pub(super) fn report(&self, issue: &ReplayFailure) {
        let record = Record {
            at: SystemTime::now(),
            failure: *issue,
        };
        let reason = match self.send.try_send(Event::Replay(record)) {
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
        if stale {
            crate::platform_log::record_failure("wheel_replay_log", &message);
        } else {
            let _ = notices.try_send(WheelNotice::system(super::WheelFailure::Replay, message));
        }
    }
}

fn write_record(platform: &Path, record: &Record) -> io::Result<()> {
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
    crate::platform_log::append(platform, NAME, BACKUP, HEADER, &line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform_log::LIMIT;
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
