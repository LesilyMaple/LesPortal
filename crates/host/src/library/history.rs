//! Manager-owned history caches and write deadlines. Live and archived results
//! stay in LibraryState for cross-plugin replies, even when hidden from the UI.
use super::{
    Catalog, LibraryState, SessionSnapshot, activity::ActivityState, exit::ExitHistoryError,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::{io, thread};

#[derive(Default)]
pub(super) struct HistoryState {
    retries: BTreeMap<String, Instant>,
    cleared: BTreeSet<String>,
    next_detail_expiry: Option<SystemTime>,
    loaded_tasks: HistoryRead<(Option<String>, Option<u32>)>,
    loaded_events: HistoryRead<Option<String>>,
}

// A failed write can change the warning without releasing feedback, or
// release final feedback while exit waits for a decision on unsaved history.
#[derive(Default)]
pub(super) struct HistoryWrite {
    pub(super) changed: bool,
    pub(super) publish_feedback: bool,
}

impl HistoryState {
    pub(super) fn has_retries(&self) -> bool {
        !self.retries.is_empty()
    }

    pub(super) fn retry_pending(&self, id: &str) -> bool {
        self.retries.contains_key(id)
    }

    pub(super) fn retry_deadlines(&self) -> impl Iterator<Item = &Instant> {
        self.retries.values()
    }

    pub(super) fn forget_session(
        &mut self,
        id: &str,
        errors: &mut BTreeMap<String, ExitHistoryError>,
    ) -> bool {
        let retried = self.retries.remove(id).is_some();
        errors.remove(id);
        retried
    }

    pub(super) fn write_session(
        &mut self,
        catalog: &Catalog,
        id: &str,
        snapshot: &SessionSnapshot,
        final_snapshot: bool,
        errors: &mut BTreeMap<String, ExitHistoryError>,
    ) -> HistoryWrite {
        let mut write = HistoryWrite::default();
        // A new final snapshot gets one immediate attempt, even during backoff.
        let final_attempt_due =
            final_snapshot && !errors.get(id).is_some_and(|e| e.matches(snapshot));
        if !final_attempt_due && self.retries.get(id).is_some_and(|at| *at > Instant::now()) {
            return write;
        }
        if let Err(error) = catalog.observe_executions(id, snapshot) {
            let retry_at = Instant::now() + Duration::from_secs(1);
            if self.retries.insert(id.to_owned(), retry_at).is_none() {
                crate::platform_log::record_failure("save_task", &error.to_string());
                write.changed = true;
            }
            if !final_snapshot {
                return write;
            }
            let failure = ExitHistoryError::new(snapshot, error.to_string());
            write.changed |= errors.get(id) != Some(&failure);
            errors.insert(id.to_owned(), failure);
        } else {
            write.changed |= self.forget_session(id, errors);
        }
        write.publish_feedback = true;
        write
    }

    // A manual retry must not reschedule an automatic attempt on failure.
    pub(super) fn retry_exit(
        &mut self,
        catalog: &Catalog,
        sessions: &BTreeMap<String, SessionSnapshot>,
        errors: &mut BTreeMap<String, ExitHistoryError>,
    ) {
        errors.retain(|plugin, failure| {
            let snapshot = &sessions[plugin];
            match catalog.observe_executions(plugin, snapshot) {
                Ok(()) => {
                    self.retries.remove(plugin);
                    false
                }
                Err(error) => {
                    *failure = ExitHistoryError::new(snapshot, error.to_string());
                    true
                }
            }
        });
    }

    pub(super) fn write_on_shutdown(
        &self,
        catalog: &Catalog,
        id: &str,
        snapshot: &SessionSnapshot,
        state: &LibraryState,
        skipped: Option<&ExitHistoryError>,
        system_deadline: Option<Instant>,
    ) -> io::Result<()> {
        let already_saved = !self.retry_pending(id)
            && !state.activity.exit_history_errors.sessions.contains_key(id)
            && state.sessions.get(id).is_some_and(|saved| {
                saved.runtime_id == snapshot.runtime_id && saved.revision == snapshot.revision
            });
        if already_saved || skipped.is_some_and(|error| error.matches(snapshot)) {
            return Ok(());
        }
        loop {
            match catalog.observe_executions(id, snapshot) {
                Ok(()) => return Ok(()),
                Err(error) => {
                    let remaining = system_deadline
                        .map(|deadline| deadline.saturating_duration_since(Instant::now()))
                        .unwrap_or_default();
                    if remaining.is_zero() || !crate::catalog::storage_busy(error.as_ref()) {
                        return Err(io::Error::other(error));
                    }
                    // Release the SQLite transaction between attempts. Every plugin
                    // shares the absolute Windows session-ending deadline.
                    thread::sleep(remaining.min(Duration::from_millis(25)));
                }
            }
        }
    }
}

#[derive(Default)]
enum HistoryRead<K> {
    #[default]
    Empty,
    Loaded {
        filter: K,
        revision: u64,
    },
    Failed {
        filter: K,
        retry_at: Instant,
        error: String,
    },
}

impl<K: PartialEq> HistoryRead<K> {
    fn should_read(&self, filter: &K, revision: u64, expired: bool) -> bool {
        match self {
            Self::Empty => true,
            Self::Loaded {
                filter: old,
                revision: seen,
            } => old != filter || *seen != revision || expired,
            Self::Failed {
                filter: old,
                retry_at,
                ..
            } => old != filter || Instant::now() >= *retry_at,
        }
    }

    fn failed(filter: K, error: String) -> Self {
        Self::Failed {
            filter,
            retry_at: Instant::now() + Duration::from_secs(15),
            error,
        }
    }

    fn error(&self) -> Option<&str> {
        match self {
            Self::Failed { error, .. } => Some(error),
            _ => None,
        }
    }

    fn retry_in(&self) -> Option<Duration> {
        match self {
            Self::Failed { retry_at, .. } => {
                Some(retry_at.saturating_duration_since(Instant::now()))
            }
            _ => None,
        }
    }
}

impl HistoryState {
    pub(super) fn invalidate_tasks(&mut self) {
        self.loaded_tasks = HistoryRead::Empty;
    }

    pub(super) fn invalidate_reads(&mut self) {
        self.invalidate_tasks();
        self.loaded_events = HistoryRead::Empty;
    }

    pub(super) fn read_wakeup_in(&self) -> Option<Duration> {
        [
            self.next_detail_expiry
                .map(|at| at.duration_since(SystemTime::now()).unwrap_or_default()),
            self.loaded_tasks.retry_in(),
            self.loaded_events.retry_in(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    fn next_visible_result_expiry(state: &LibraryState) -> Option<SystemTime> {
        let now = SystemTime::now();
        state
            .sessions
            .values()
            .flat_map(|session| &session.executions)
            .chain(state.previous.values().flatten())
            .filter_map(|record| record.result.as_ref()?.expires_at())
            .filter(|at| *at > now)
            .min()
    }

    pub(super) fn read_tasks(&mut self, c: &Catalog, state: &mut LibraryState) -> Option<String> {
        let (tasks_rev, events_rev) = c.activity_revisions();
        let task_filter = (
            state.activity.filter.clone(),
            state.activity.failed_feedback_page,
        );
        let expired = self
            .next_detail_expiry
            .is_some_and(|at| at <= SystemTime::now());
        if self
            .loaded_tasks
            .should_read(&task_filter, tasks_rev, expired)
        {
            self.loaded_tasks = match self.read_task_rows(c, &mut state.activity) {
                Ok(revision) => HistoryRead::Loaded {
                    filter: task_filter,
                    revision,
                },
                Err(error) => {
                    state.activity.tasks = Arc::default();
                    state.activity.more_failed_feedback = false;
                    state.activity.feedback_report_counts = None;
                    // The manager can still display a session result while history storage is offline.
                    self.next_detail_expiry = Self::next_visible_result_expiry(state);
                    HistoryRead::failed(task_filter, error)
                }
            };
        } else if expired {
            // A session result expired during read backoff. Publish its removal and
            // arm the next visible result without issuing another database query.
            self.next_detail_expiry = Self::next_visible_result_expiry(state);
        }
        let a = &mut state.activity;
        if self.loaded_events.should_read(&a.filter, events_rev, false) {
            let events = c
                .connection_with_timeout(Duration::ZERO)
                .and_then(|db| Catalog::events(&db, a.filter.as_deref()));
            self.loaded_events = match events {
                Ok(rows) => {
                    a.events = Arc::new(rows);
                    HistoryRead::Loaded {
                        filter: a.filter.clone(),
                        revision: events_rev,
                    }
                }
                Err(error) => {
                    a.events = Arc::default();
                    HistoryRead::failed(a.filter.clone(), error.to_string())
                }
            };
        }
        // Each query can fail and back off independently. Empty rows only count
        // as zero once their own read has succeeded.
        a.tasks_loaded = matches!(self.loaded_tasks, HistoryRead::Loaded { .. });
        a.events_loaded = matches!(self.loaded_events, HistoryRead::Loaded { .. });
        self.loaded_tasks
            .error()
            .or_else(|| self.loaded_events.error())
            .map(str::to_owned)
    }

    fn read_task_rows(&mut self, c: &Catalog, a: &mut ActivityState) -> Result<u64, String> {
        // Schedule before reading detail so a deadline crossed during the query wakes the manager.
        let db = c
            .connection_with_timeout(Duration::ZERO)
            .map_err(|e| e.to_string())?;
        let next = c
            .maintain_detail_expiry(&db)
            .map_err(|e| e.to_string())?
            .and_then(|stamp| u64::try_from(stamp).ok())
            .and_then(|stamp| UNIX_EPOCH.checked_add(Duration::from_secs(stamp)));
        let revision = c.activity_revisions().0;
        let (mut tasks, more) = c
            .task_page(&db, a.filter.as_deref(), a.failed_feedback_page)
            .map_err(|e| e.to_string())?;
        let feedback_counts = a
            .failed_feedback_page
            .map(|_| Catalog::feedback_report_counts(&db, a.filter.as_deref()))
            .transpose()
            .map_err(|e| e.to_string())?;
        if let Some(id) = &a.detail_id {
            if let Some(task) = tasks
                .iter_mut()
                .find(|task| task.id == *id && task.detail_current())
            {
                Catalog::load_task_detail(&db, task).map_err(|e| e.to_string())?;
            } else {
                a.detail_id = None;
            }
        }
        self.next_detail_expiry = next;
        a.tasks = Arc::new(tasks);
        a.more_failed_feedback = more;
        a.feedback_report_counts = feedback_counts;
        Ok(revision)
    }

    pub(super) fn mark_cleared(&mut self, deleted: BTreeSet<String>) {
        self.cleared.extend(deleted);
    }

    pub(super) fn is_cleared(&self, id: &str) -> bool {
        self.cleared.contains(id)
    }

    // Filter only the snapshot copy. Drop the mask as soon as a result is
    // absent from both current and archived sessions.
    pub(super) fn filter_cleared(&mut self, view: &mut LibraryState) {
        if self.cleared.is_empty() {
            return;
        }
        let mut still_cached = BTreeSet::new();
        for records in view
            .sessions
            .values_mut()
            .map(|s| &mut s.executions)
            .chain(view.previous.values_mut())
        {
            records.retain(|e| {
                if self.is_cleared(&e.id) {
                    still_cached.insert(e.id.clone());
                    return false;
                }
                true
            });
        }
        self.cleared = still_cached;
    }
}
