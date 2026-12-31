use super::{Session, Store, diagnostics};
use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const RETRY: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(super) struct Cleanup {
    due: Option<Instant>,
    owner: Option<String>,
    worker: Option<mpsc::Receiver<io::Result<(Store, bool)>>>,
    yield_to_edit: Arc<AtomicBool>,
}

impl Cleanup {
    pub(super) fn running(&self) -> bool {
        self.worker.is_some()
    }

    pub(super) fn pending(&self) -> bool {
        self.running() || self.due.is_some()
    }

    pub(super) fn prioritize_edit(&self) {
        self.yield_to_edit.store(true, Ordering::Relaxed);
    }
}

impl Cleanup {
    pub(super) fn finish_current(&mut self) -> Option<Store> {
        let worker = self.worker.take()?;
        self.prioritize_edit();
        match worker.recv() {
            Ok(Ok((store, _))) => Some(store),
            result => {
                let code = result
                    .ok()
                    .and_then(Result::err)
                    .and_then(|e| e.raw_os_error());
                diagnostics::record(
                    self.owner.as_deref(),
                    "CLEAN_RETIRED_SCRIPTS",
                    code,
                    None,
                    None,
                );
                None
            }
        }
    }
}
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = self.finish_current();
    }
}

impl Session<'_> {
    pub(super) fn schedule_cleanup(&mut self, owner: Option<&str>) {
        if self.store.as_ref().is_ok_and(Store::has_retired) {
            self.cleanup.owner = owner.map(str::to_owned);
            self.cleanup.due = Some(Instant::now());
        }
    }

    fn cleanup_failed(&mut self, error: io::Error) {
        diagnostics::record(
            self.cleanup.owner.as_deref(),
            "CLEAN_RETIRED_SCRIPTS",
            error.raw_os_error(),
            None,
            None,
        );
        self.cleanup.due = Some(Instant::now() + RETRY);
    }

    pub(super) fn poll_cleanup(&mut self) -> io::Result<()> {
        if let Some(worker) = &self.cleanup.worker {
            let outcome = match worker.try_recv() {
                Ok(outcome) => outcome,
                Err(mpsc::TryRecvError::Empty) => return Ok(()),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Err(io::Error::other("脚本副本清理线程已中断。"))
                }
            };
            self.cleanup.worker = None;
            match outcome {
                Ok((store, retry)) => {
                    self.replace_store(store);
                    self.cleanup.due = retry.then(|| Instant::now() + RETRY);
                    if !retry {
                        self.cleanup.owner = None;
                    }
                }
                Err(error) => self.cleanup_failed(error),
            }
            // Edits queued during cleanup must start with the newly committed index.
            self.resume_library_work()?;
        }
        if self.transfer.busy()
            || self.icon_sync.publishing()
            || !self.cleanup.due.is_some_and(|due| due <= Instant::now())
        {
            return Ok(());
        }
        self.cleanup.due = None;
        let Ok(mut store) = self.store.as_ref().cloned() else {
            return Ok(());
        };
        let owner = self.cleanup.owner.clone();
        self.cleanup.yield_to_edit.store(false, Ordering::Relaxed);
        let yield_to_edit = Arc::clone(&self.cleanup.yield_to_edit);
        let (send, receive) = mpsc::sync_channel(1);
        match thread::Builder::new()
            .name("script-file-cleanup".into())
            .spawn(move || {
                let result = store
                    .collect_retired(owner.as_deref(), &yield_to_edit)
                    .map(|retry| (store, retry));
                let _ = send.send(result);
            }) {
            Ok(_) => self.cleanup.worker = Some(receive),
            Err(error) => self.cleanup_failed(error),
        }
        Ok(())
    }
}
