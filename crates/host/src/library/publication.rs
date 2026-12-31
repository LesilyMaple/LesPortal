//! State publication stays on the management thread. The latest snapshot can
//! replace a pending one; command-specific replies keep their own ordering.
use super::{Catalog, Library, LibraryState, Stage};
use std::sync::Arc;

pub(super) type Updates = async_channel::Sender<Arc<LibraryState>>;

impl Library {
    pub(super) fn publish_if_changed(
        &mut self,
        catalog: &Catalog,
        updates: &Updates,
        changed: bool,
        publishing_import: &mut Option<u64>,
    ) {
        // Losing the UI receiver does not end the service or discard queued receipts.
        if !changed || updates.is_closed() {
            return;
        }
        if let Some(id) = *publishing_import {
            crate::platform_log::import_event(id, "poll_finished");
        }
        let snapshot = self.prepare_snapshot(catalog);
        if let Some(id) = publishing_import.take() {
            crate::platform_log::import_event(id, "publishing");
        }
        let _ = updates.force_send(snapshot);
    }

    fn prepare_snapshot(&mut self, catalog: &Catalog) -> Arc<LibraryState> {
        // Include history maintenance, indexing and projection, but not delivery.
        let _build = Stage::SnapshotBuild.timer();
        self.state.activity.history_read_error = self.history.read_tasks(catalog, &mut self.state);
        self.state.revision += 1;
        let _ = self.state.published_actions();
        self.view_snapshot()
    }

    // The final Windows session frame must not wait on a fresh database read.
    pub(super) fn publish_system_exit(&mut self, updates: &Updates) {
        self.state.revision += 1;
        let _ = updates.force_send(self.view_snapshot());
    }

    pub(super) fn publish_open_failure(mut self, updates: &Updates, reason: String) {
        self.state.revision = 1;
        self.state.notice = Some(Err(reason));
        let _ = updates.force_send(Arc::new(self.state));
    }

    fn view_snapshot(&mut self) -> Arc<LibraryState> {
        self.state.reconcile_imports(None);
        let mut view = self.project_snapshot();
        self.history.filter_cleared(&mut view);
        Arc::new(view)
    }

    pub(super) fn report_records_pending(&self) -> bool {
        self.history.has_retries() || self.diagnostics.retry_at.is_some()
    }

    fn project_snapshot(&self) -> LibraryState {
        let mut view = self.state.clone();
        view.official
            .updates
            .retain(|id, _| !self.state.official_pending(id));
        // Retried writes stop needing attention as soon as the queue drains.
        view.storage_warning.records_pending = self.report_records_pending();
        view.storage_warning.receipts_pending =
            view.activity.exit_history_errors.receipts.is_some();
        view
    }
}
