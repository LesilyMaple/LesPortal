//! The floating panel and plugin usage hints share an index, not an input or focus.
use super::palette::{Candidate, build_index};
use super::*;

#[derive(Default)]
pub(super) struct PanelHome {
    snapshot: Option<Arc<LibraryState>>,
    candidates: Arc<Vec<Candidate>>,
}

impl PanelHome {
    pub(super) fn index(
        &mut self,
        state: &Arc<LibraryState>,
        _cx: &Context<LibraryWindow>,
    ) -> Arc<Vec<Candidate>> {
        if self
            .snapshot
            .as_ref()
            .is_none_or(|old| state.panel_index_changed(old))
        {
            self.candidates = Arc::new(build_index(state));
        }
        self.snapshot = Some(state.clone());
        self.candidates.clone()
    }
}
