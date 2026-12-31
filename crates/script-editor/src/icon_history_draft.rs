use lesportal_ui::{IconChoice, IconHistory};
use std::collections::BTreeSet;

/// Only local edits. The latest snapshot remains the sole base.
/// A removed then re-starred favorite moves to the end, just as in IconPicker.
#[derive(Clone, Default)]
pub struct IconHistoryDraft {
    omit: BTreeSet<String>,
    // Favorites to append in click order, and applied builtins in MRU order.
    local: IconHistory,
}

impl IconHistoryDraft {
    /// Decode a live save relative to the snapshot acknowledged on this
    /// stream. A recovered file or a newer snapshot is not a valid base.
    pub fn from_save(base: &IconHistory, target: &IconHistory) -> Option<Self> {
        let mut draft = Self::default();
        draft.compact_favorites(base, &target.favorites);
        draft.local.recent.clone_from(&target.recent);
        draft.compact_recent(base);
        (draft.effective(base) == *target).then_some(draft)
    }

    /// Apply only the captured edits, dropping moves removed elsewhere and
    /// promotions already satisfied by the newer history.
    pub fn into_history(mut self, latest: &IconHistory) -> IconHistory {
        self.rebase(latest);
        self.effective(latest)
    }

    pub(crate) fn changed(&self) -> bool {
        !self.omit.is_empty() || !self.local.favorites.is_empty() || !self.local.recent.is_empty()
    }

    fn favorites(&self, base: &IconHistory) -> Vec<String> {
        base.favorites
            .iter()
            .filter(|id| !self.omit.contains(*id))
            .chain(&self.local.favorites)
            .cloned()
            .collect()
    }

    fn recent(&self, base: &IconHistory) -> Vec<String> {
        let mut history = IconHistory {
            recent: base.recent.clone(),
            ..Default::default()
        };
        for id in self.local.recent.iter().rev() {
            history.remember(&IconChoice::Builtin(id.clone()));
        }
        history.recent
    }

    pub fn effective(&self, base: &IconHistory) -> IconHistory {
        IconHistory {
            favorites: self.favorites(base),
            recent: self.recent(base),
        }
    }

    // Keep the longest prefix obtainable by removals alone. The remaining
    // suffix is exactly the set of additions/moves that still affect order.
    fn compact_favorites(&mut self, base: &IconHistory, displayed: &[String]) {
        self.omit.clear();
        let mut tail = displayed.iter().peekable();
        for id in &base.favorites {
            if tail.next_if_eq(&id).is_none() {
                self.omit.insert(id.clone());
            }
        }
        self.local.favorites = tail.cloned().collect();
    }

    /// History events only toggle one star. Reject a stale full list instead
    /// of interpreting missing platform additions as intentional removals.
    pub(crate) fn toggle(&mut self, base: &IconHistory, after: &[String]) -> bool {
        let before = self.favorites(base);
        let appended = matches!(after.strip_prefix(&before[..]), Some([_]));
        let removed = before.len() == after.len() + 1 && {
            let i = before.iter().zip(after).take_while(|(a, b)| a == b).count();
            before[i + 1..] == after[i..]
        };
        if appended || removed {
            self.compact_favorites(base, after);
            return true;
        }
        false
    }

    pub(crate) fn remember(&mut self, base: &IconHistory, choice: &IconChoice) {
        self.local.remember(choice);
        self.compact_recent(base);
    }

    // The oldest promotion is redundant if its ID already heads the
    // platform list after excluding the newer promotions. Drop it now so
    // it cannot jump back ahead of a subsequent platform selection.
    fn compact_recent(&mut self, base: &IconHistory) {
        while let Some((oldest, newer)) = self.local.recent.split_last() {
            if base.recent.iter().find(|id| !newer.contains(id)) != Some(oldest) {
                break;
            }
            self.local.recent.pop();
        }
    }

    pub(crate) fn undo_recent(&mut self) {
        self.local.recent.clear();
    }

    pub fn rebase(&mut self, base: &IconHistory) {
        if !self.omit.is_empty() || !self.local.favorites.is_empty() {
            self.local.favorites.retain(|id| {
                if self.omit.contains(id) {
                    // A move must not resurrect an item removed elsewhere.
                    base.favorites.contains(id)
                } else {
                    // An addition already present now follows platform order.
                    !base.favorites.contains(id)
                }
            });
            self.compact_favorites(base, &self.favorites(base));
        }
        self.compact_recent(base);
    }
}
