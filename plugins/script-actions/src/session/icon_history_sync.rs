//! A scripts-v1.json history has no base or durable operation identity.
//! Only edits accepted during this session may be projected onto the Host.
use super::{Store, diagnostics};
use lesportal_script_editor::IconHistoryDraft;
use lesportal_ui::{IconHistory, ScriptIconUpdate};

#[derive(Default)]
pub(super) struct IconHistorySync {
    // No draft + a value on disk means recovery or an ambiguous delivery.
    // That value is neither a display overlay nor permission to write.
    draft: Option<IconHistoryDraft>,
    flight: Option<Batch>,
    recovery: Recovery,
}

#[derive(Default, PartialEq)]
enum Recovery {
    #[default]
    Unchecked,
    Blocked,
    Notified,
}

pub(super) enum Receipt {
    Unrelated,
    Stale,
    Processed,
    CleanupFailed,
}

struct Batch {
    request: String,
    generation: u64,
    artwork: bool,
    history: History,
}

#[derive(PartialEq)]
enum History {
    Absent,
    Sent,
    Satisfied,
    Uncertain,
}

impl IconHistorySync {
    pub(super) fn publishing(&self) -> bool {
        self.flight.is_some()
    }

    pub(super) fn sending_changes(&self) -> bool {
        self.flight
            .as_ref()
            .is_some_and(|b| b.artwork || b.history == History::Sent)
    }

    // Preserve earlier unacknowledged edits as well as the new click. The
    // combined draft must be relative to the raw platform snapshot, not
    // the editor's view (which already includes the earlier edits).
    pub(super) fn capture(
        &self,
        base: &IconHistory,
        edit: IconHistoryDraft,
    ) -> Option<(IconHistory, IconHistoryDraft)> {
        let target = edit.into_history(&self.displayed(base));
        let draft = IconHistoryDraft::from_save(base, &target)?;
        Some((target, draft))
    }

    // Install only after the worker has committed the new file. A snapshot
    // may have arrived while the edit was waiting for collection or disk.
    pub(super) fn saved(&mut self, draft: IconHistoryDraft, base: &IconHistory) {
        self.draft = Some(draft);
        self.recovery = Recovery::Unchecked;
        self.observe(base);
    }

    pub(super) fn observe(&mut self, base: &IconHistory) {
        if let Some(draft) = &mut self.draft {
            draft.rebase(base);
        }
    }

    pub(super) fn displayed(&self, base: &IconHistory) -> IconHistory {
        self.draft
            .as_ref()
            .map_or_else(|| base.clone(), |draft| draft.effective(base))
    }

    // Keep the normal initial catalog exchange even when the only item in
    // the file is untrusted history. It supplies the first real snapshot.
    pub(super) fn prepare(&mut self, store: &Store, id: &str) -> Option<ScriptIconUpdate> {
        let base = &store.icons.history;
        let (history, target) = match &self.draft {
            Some(draft) => {
                let target = draft.effective(base);
                if target == *base {
                    (History::Satisfied, None)
                } else {
                    (History::Sent, Some(target))
                }
            }
            None if store.saved_history().is_some() => (History::Uncertain, None),
            None => (History::Absent, None),
        };
        let artwork = store.has_icon_changes();
        if artwork || history != History::Absent {
            self.flight = Some(Batch {
                request: id.to_owned(),
                generation: store.generation(),
                artwork,
                history,
            });
        }
        store.icon_update(id, target)
    }

    // Only the matching reply can retire a batch. A catalog-only refresh or
    // an older reply must not clear a later edit, even if its value matches.
    pub(super) fn finish(
        &mut self,
        store: &mut Store,
        id: &str,
        status: &str,
        error: Option<&str>,
        ready: bool,
    ) -> Receipt {
        let Some(batch) = self.flight.take_if(|b| b.request == id) else {
            return Receipt::Unrelated;
        };
        if batch.generation != store.generation() {
            diagnostics::record(None, "SCRIPT_ICON_STALE_ACK", None, None, None);
            return Receipt::Stale;
        }
        if status != "synced" {
            // Host returns the same transfer error after both a rollback
            // and a commit. Other explicit catalog failures precede commit.
            if batch.history == History::Sent
                && (status != "failed"
                    || matches!(error, None | Some("SCRIPT_ICON_TRANSFER_FAILED")))
            {
                self.draft = None;
                diagnostics::record(None, "SCRIPT_HISTORY_RESULT_UNKNOWN", None, None, None);
            } else if batch.history == History::Sent {
                diagnostics::record(None, "SCRIPT_HISTORY_REJECTED", None, None, None);
            }
            return Receipt::Processed;
        }
        let retire_history = match batch.history {
            History::Absent => false,
            History::Sent | History::Satisfied => true,
            History::Uncertain => ready && store.saved_history() == Some(&store.icons.history),
        };
        if batch.history == History::Uncertain
            && ready
            && !retire_history
            && self.recovery == Recovery::Unchecked
        {
            diagnostics::record(None, "SCRIPT_HISTORY_REPLAY_BLOCKED", None, None, None);
            self.recovery = Recovery::Blocked;
        }
        if retire_history {
            self.draft = None;
            self.recovery = Recovery::Unchecked;
        }
        if (batch.artwork || retire_history)
            && let Err(e) = store.acknowledge_icons(batch.artwork, retire_history)
        {
            diagnostics::record(None, "ACK_SCRIPT_ICONS", e.raw_os_error(), None, None);
            return Receipt::CleanupFailed;
        }
        Receipt::Processed
    }

    pub(super) fn take_warning(&mut self) -> bool {
        if self.recovery != Recovery::Blocked {
            return false;
        }
        self.recovery = Recovery::Notified;
        true
    }
}
