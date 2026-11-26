//! Per-runtime duplicate detection. The IPC loop owns the recent IDs and the
//! worker owns its private temporary SQLite connection until the runtime ends.
use super::*;
use std::collections::BTreeSet;

type Ids = BTreeSet<String>;
type Diagnostic = (String, String, Option<String>);

enum Request {
    Save(Arc<Ids>),
    Check(String),
}

enum Reply {
    Saved(rusqlite::Result<()>),
    Checked(rusqlite::Result<bool>),
}

struct Archive {
    requests: mpsc::Sender<Request>,
    replies: Receiver<Reply>,
}

impl Archive {
    fn start() -> io::Result<Self> {
        let (requests, jobs) = mpsc::channel();
        let (results, replies) = mpsc::channel();
        thread::Builder::new()
            .name("receipt-history".into())
            .spawn(move || {
                let mut db = None;
                for job in jobs {
                    let reply = match job {
                        Request::Save(ids) => Reply::Saved(save_batch(&mut db, &ids)),
                        Request::Check(id) => Reply::Checked(db.as_ref().map_or(Ok(false), |db| {
                            db.query_row(
                                "SELECT EXISTS(SELECT 1 FROM completed WHERE id=?1)",
                                [id],
                                |r| r.get(0),
                            )
                        })),
                    };
                    if results.send(reply).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self { requests, replies })
    }
}

fn save_batch(db: &mut Option<rusqlite::Connection>, ids: &Ids) -> rusqlite::Result<()> {
    if db.is_none() {
        let connection = rusqlite::Connection::open("")?;
        connection.execute_batch("CREATE TABLE completed(id TEXT PRIMARY KEY) WITHOUT ROWID")?;
        *db = Some(connection);
    }
    let tx = db.as_mut().expect("initialized above").transaction()?;
    {
        let mut insert = tx.prepare("INSERT OR IGNORE INTO completed VALUES (?1)")?;
        for id in ids {
            insert.execute([id])?;
        }
    }
    tx.commit()
}

pub(super) enum Check {
    Reply,
    Diagnostic(String, String),
}

#[derive(Default)]
pub(super) struct CompletedCalls {
    recent: Ids,
    writing: Option<Arc<Ids>>,
    failed_batch: Option<Arc<Ids>>,
    archive: Option<Archive>,
    // The worker answers these control-plane lookups in FIFO order.
    checking: VecDeque<(Check, String)>,
    lookup_overflow: bool,
    retry_after: Option<Instant>,
    incomplete: bool,
}

impl CompletedCalls {
    const BATCH: usize = 1024;

    pub(super) fn has_checks(&self) -> bool {
        !self.checking.is_empty()
    }

    pub(super) fn saturated(&self) -> bool {
        self.writing.is_some() && self.recent.len() >= Self::BATCH
    }

    fn backing_off(&self) -> bool {
        self.retry_after.is_some_and(|at| Instant::now() < at)
    }

    pub(super) fn degraded(&self) -> bool {
        self.incomplete || self.backing_off()
    }

    fn unavailable(&mut self, runtime: &str, error: impl std::fmt::Display) {
        if !self.backing_off() {
            host_log(format_args!(
                "event=receipt_history_unavailable runtime_id={runtime} error={error}"
            ));
        }
        self.retry_after = Some(Instant::now() + Duration::from_secs(30));
    }

    pub(super) fn insert(&mut self, id: String, runtime: &str) {
        if self.backing_off() && self.recent.len() >= Self::BATCH {
            self.recent.clear();
            self.incomplete = true;
        }
        self.recent.insert(id);
        self.start_batch(runtime);
    }

    fn start_batch(&mut self, runtime: &str) {
        if (self.recent.len() < Self::BATCH && self.failed_batch.is_none())
            || self.writing.is_some()
            || self.backing_off()
        {
            return;
        }
        if self.archive.is_none() {
            match Archive::start() {
                Ok(archive) => self.archive = Some(archive),
                Err(error) => {
                    self.unavailable(runtime, error);
                    return;
                }
            }
        }
        let batch = self
            .failed_batch
            .take()
            .unwrap_or_else(|| Arc::new(std::mem::take(&mut self.recent)));
        let archive = self.archive.as_ref().expect("initialized above");
        if archive.requests.send(Request::Save(batch.clone())).is_ok() {
            self.writing = Some(batch);
        } else {
            self.failed_batch = Some(batch);
            self.incomplete = true;
            self.archive = None;
            self.unavailable(runtime, "worker stopped");
        }
    }

    /// None means the frame has no authority to update the session. A queued
    /// diagnostic is published separately only if its execution is verified.
    pub(super) fn check(&mut self, id: &str, check: Check, runtime: &str) -> Option<bool> {
        if id.is_empty() || id.len() > 128 {
            return Some(false);
        }
        if self.recent.contains(id)
            || self
                .writing
                .as_ref()
                .or(self.failed_batch.as_ref())
                .is_some_and(|ids| ids.contains(id))
        {
            return Some(true);
        }
        if self.backing_off() {
            return None;
        }
        let Some(archive) = self.archive.as_ref() else {
            return (!self.incomplete).then_some(false);
        };
        // A reply for a non-pending ID can never complete an action. Identical
        // replies can share an existing lookup; diagnostics retain their order.
        if matches!(check, Check::Reply) && self.checking.iter().any(|(_, queued)| queued == id) {
            return None;
        }
        if self.checking.len() >= 32 {
            if !self.lookup_overflow {
                host_log(format_args!(
                    "event=receipt_lookup_full runtime_id={runtime}"
                ));
                self.lookup_overflow = true;
            }
            return None;
        }
        if archive.requests.send(Request::Check(id.into())).is_ok() {
            self.checking.push_back((check, id.into()));
        } else {
            self.incomplete = true;
            self.unavailable(runtime, "worker stopped");
        }
        None
    }

    pub(super) fn advance(
        &mut self,
        runtime: &str,
        mut diagnostic: impl FnMut(Diagnostic),
    ) -> io::Result<()> {
        while let Some(archive) = &self.archive {
            match archive.replies.try_recv() {
                Ok(Reply::Saved(result)) => {
                    let batch = self.writing.take();
                    if let Err(error) = result {
                        self.failed_batch = batch;
                        self.unavailable(runtime, error);
                    }
                }
                Ok(Reply::Checked(result)) => {
                    let Some((check, id)) = self.checking.pop_front() else {
                        continue;
                    };
                    match result {
                        Ok(true) => {
                            if let Check::Diagnostic(level, code) = check {
                                diagnostic((level, code, Some(id)));
                            }
                        }
                        Ok(false) if !self.incomplete => {
                            return Err(invalid(match check {
                                Check::Reply => "响应未绑定到本运行代的执行",
                                Check::Diagnostic(_, _) => "诊断未绑定到本运行代的执行",
                            }));
                        }
                        Ok(false) => {}
                        Err(error) => self.unavailable(runtime, error),
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.archive = None;
                    self.checking.clear();
                    if self.writing.is_some() {
                        self.failed_batch = self.writing.take();
                    }
                    self.incomplete = true;
                    self.unavailable(runtime, "worker stopped");
                }
            }
        }
        if self.checking.is_empty() {
            self.lookup_overflow = false;
        }
        self.start_batch(runtime);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settle(calls: &mut CompletedCalls, runtime: &str) -> io::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(10);
        while calls.writing.is_some() || !calls.checking.is_empty() {
            calls.advance(runtime, |_| {})?;
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        Ok(())
    }

    #[test]
    fn recognizes_completed_calls_beyond_the_display_and_memory_windows() {
        let mut calls = CompletedCalls::default();
        for n in 0..=CompletedCalls::BATCH {
            calls.insert(n.to_string(), "first");
        }
        assert_eq!(calls.check("0", Check::Reply, "first"), Some(true));
        settle(&mut calls, "first").unwrap();
        assert_eq!(calls.check("0", Check::Reply, "first"), None);
        settle(&mut calls, "first").unwrap();
        assert_eq!(
            calls.check(&CompletedCalls::BATCH.to_string(), Check::Reply, "first"),
            Some(true)
        );
        assert_eq!(calls.check("unissued", Check::Reply, "first"), None);
        assert!(settle(&mut calls, "first").is_err());
        assert_eq!(
            CompletedCalls::default().check("0", Check::Reply, "second"),
            Some(false)
        );
    }

    #[test]
    fn slow_history_limits_old_lookups_without_blocking_recent_receipts() {
        let (requests, jobs) = mpsc::channel();
        let (_worker, replies) = mpsc::channel();
        let mut calls = CompletedCalls {
            archive: Some(Archive { requests, replies }),
            ..Default::default()
        };
        for n in 0..32 {
            assert_eq!(calls.check(&n.to_string(), Check::Reply, "one"), None);
        }
        assert_eq!(calls.check("0", Check::Reply, "one"), None);
        assert_eq!(
            calls.check(
                "overflow",
                Check::Diagnostic("info".into(), "OLD".into()),
                "one"
            ),
            None
        );
        calls.insert("latest".into(), "one");
        assert_eq!(calls.check("latest", Check::Reply, "one"), Some(true));
        assert_eq!(calls.checking.len(), 32);
        assert_eq!(jobs.try_iter().count(), 32);
    }
}
