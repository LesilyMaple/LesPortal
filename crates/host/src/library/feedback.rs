//! Delivery receipts stay on the library thread. Presentation order and the
//! exit barrier use a separate sequence from the revision of this write batch.
use super::{Catalog, exit::ExitFeedbackError};
use crate::catalog::activity::{FeedbackChannel, FeedbackStatus};
use std::collections::BTreeMap;
use std::io;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct FeedbackReceipts {
    pending: BTreeMap<(String, FeedbackChannel), FeedbackStatus>,
    revision: u64,
    retry_at: Option<Instant>,
}

impl FeedbackReceipts {
    pub(super) fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    pub(super) fn status(
        &self,
        execution: &str,
        channel: FeedbackChannel,
    ) -> Option<FeedbackStatus> {
        self.pending.get(&(execution.to_owned(), channel)).copied()
    }

    pub(super) fn retry_at(&self) -> Option<Instant> {
        self.retry_at
    }

    /// Returns whether the error shown for an uncommitted batch changed.
    pub(super) fn record(
        &mut self,
        execution: String,
        channel: FeedbackChannel,
        status: FeedbackStatus,
        failure: &mut Option<ExitFeedbackError>,
    ) -> bool {
        if self.pending.insert((execution, channel), status) == Some(status) {
            return false;
        }
        // Replacing a status can invalidate a confirmation without changing the count.
        self.revision += 1;
        let Some(error) = failure else {
            return false;
        };
        error.revision = self.revision;
        error.count = self.pending.len();
        true
    }

    pub(super) fn retry_if_due(
        &mut self,
        catalog: &Catalog,
        failure: &mut Option<ExitFeedbackError>,
    ) -> bool {
        if self.pending.is_empty() || self.retry_at.is_some_and(|at| at > Instant::now()) {
            return false;
        }
        // For a nonempty batch flush replaces the error or clears it on success.
        let previous = failure.take();
        match self.flush(catalog, failure, false) {
            Ok(()) => true,
            Err(error) => {
                let first_failure = self.retry_at.is_none();
                if first_failure {
                    crate::platform_log::record("save_feedback", None, error.raw_os_error());
                }
                self.retry_at = Some(Instant::now() + Duration::from_secs(1));
                first_failure || previous != *failure
            }
        }
    }

    // A manual retry bypasses backoff but must not move the automatic retry
    // deadline on failure. Only the final shutdown attempt can wait for storage.
    pub(super) fn flush(
        &mut self,
        catalog: &Catalog,
        failure: &mut Option<ExitFeedbackError>,
        final_attempt: bool,
    ) -> io::Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        if let Err(error) = catalog.write_feedback_outcomes(&self.pending, final_attempt) {
            *failure = Some(ExitFeedbackError {
                revision: self.revision,
                count: self.pending.len(),
                message: error.to_string(),
            });
            return Err(io::Error::other(error));
        }
        self.pending.clear();
        self.retry_at = None;
        *failure = None;
        Ok(())
    }

    // Called only after the final barrier accepts the complete confirmed batch.
    pub(super) fn discard_confirmed(&mut self) {
        self.pending.clear();
        self.retry_at = None;
    }
}
