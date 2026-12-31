use super::Library;
use crate::catalog::{
    Catalog, CatalogResult,
    debug_updates::{Candidate, Scanner, diagnostic},
};
use std::{
    path::PathBuf,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const INTERVAL: Duration = Duration::from_secs(2);

pub(super) struct Inbox {
    directory: PathBuf,
    next: Instant,
    scanner: Scanner,
    job: Option<JoinHandle<(Scanner, CatalogResult<Option<Candidate>>)>>,
    last_error: Option<String>,
}

impl Inbox {
    pub(super) fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            next: Instant::now(),
            scanner: Scanner::default(),
            job: None,
            last_error: None,
        }
    }

    pub(super) fn wakeup_in(&self) -> Duration {
        if self.job.is_some() {
            Duration::from_millis(120)
        } else {
            self.next.saturating_duration_since(Instant::now())
        }
    }

    fn poll(&mut self, library: &mut Library, catalog: &Catalog) -> Result<bool, String> {
        if self.job.as_ref().is_some_and(|job| job.is_finished()) {
            let (scanner, result) = self
                .job
                .take()
                .unwrap()
                .join()
                .map_err(|_| "插件更新扫描线程意外结束")?;
            self.scanner = scanner;
            self.next = Instant::now() + INTERVAL;
            let result = result.map_err(|e| e.to_string())?;
            self.last_error = None;
            if let Some(candidate) = result {
                return library.receive_debug_update(catalog, candidate);
            }
        }
        if self.job.is_some() || self.next > Instant::now() {
            return Ok(false);
        }
        self.next = Instant::now() + INTERVAL;
        if !catalog.debug_profile && !self.directory.try_exists().map_err(|e| e.to_string())? {
            // A stock release only checks for an inbox. The publisher can create it
            // later while this Host is running.
            self.next = Instant::now() + Duration::from_secs(15);
            self.last_error = None;
            return Ok(false);
        }
        // Wait for global upgrade serialization, retaining unprocessed files in the inbox.
        if library.state.upgrade_slot_taken() {
            return Ok(false);
        }
        let mut blocked: std::collections::BTreeSet<_> =
            library.state.pending_disables.ids().cloned().collect();
        blocked.extend(library.state.pending_uninstalls.keys().cloned());
        blocked.extend(
            library
                .state
                .upgrades
                .iter()
                .filter(|(_, v)| v.phase.pending())
                .map(|(id, _)| id.clone()),
        );
        let mut scanner = std::mem::take(&mut self.scanner);
        let store = catalog.clone();
        let directory = self.directory.clone();
        self.job = Some(
            thread::Builder::new()
                .name("plugin-updates".into())
                .spawn(move || {
                    let result = scanner.scan(&store, &directory, &blocked);
                    (scanner, result)
                })
                .map_err(|e| e.to_string())?,
        );
        Ok(false)
    }
}

impl Library {
    pub(super) fn poll_debug_updates(&mut self, catalog: &Catalog) -> bool {
        let Some(mut inbox) = self.debug_updates.take() else {
            return false;
        };
        let changed = match inbox.poll(self, catalog) {
            Ok(changed) => changed,
            Err(error) if inbox.last_error.as_ref() == Some(&error) => false,
            Err(error) => {
                let detail = diagnostic(&error);
                let logged = catalog.log_debug_update("-", None, "scan_failed", &detail);
                let extra = logged
                    .err()
                    .map_or_else(String::new, |e| format!("；诊断写入失败：{e}"));
                self.state.notice = Some(Err(format!("扫描插件更新失败：{error}{extra}")));
                inbox.last_error = Some(error);
                true
            }
        };
        self.debug_updates = Some(inbox);
        changed
    }

    fn receive_debug_update(
        &mut self,
        catalog: &Catalog,
        candidate: Candidate,
    ) -> Result<bool, String> {
        let id = candidate.preview.plugin_id.as_str();
        // The scan ran off-thread. Recheck the installation and pending operations
        // before queuing the update, preserving the original enabled state.
        if self.state.activity.closing
            || self.state.upgrade_slot_taken()
            || self.state.upgrade_pending(id)
            || self.state.pending_disables.contains(id)
            || self.state.pending_uninstalls.contains_key(id)
            || !self.state.packages.iter().any(|p| {
                p.manifest.plugin_id == id
                    && p.content_hash == candidate.preview.old_hash
                    && p.enabled == candidate.preview.was_enabled
            })
        {
            return Ok(false);
        }
        let token = uuid::Uuid::new_v4().to_string();
        catalog
            .log_debug_update(&candidate.digest, Some(id), "verified", &token)
            .map_err(|e| e.to_string())?;
        self.queue_verified_upgrade(
            candidate.preview,
            super::upgrade::VerifiedSource::Inbox(candidate.digest),
            token,
        );
        Ok(true)
    }
}
