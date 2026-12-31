use super::{Library, Store};
use lesportal_ui::{
    IconChoice, IconHistory, ScriptIcon, ScriptIconChange, ScriptIconSnapshot, ScriptIconUpdate,
};
use std::io;

/// The ZIP limit only covers incoming files. A compare-and-swap also carries
/// the old artwork and sometimes the local EXE thumbnail behind a manual choice.
pub(super) fn check_transfer_size(library: &Library) -> io::Result<()> {
    fn encoded(icon: &ScriptIcon) -> usize {
        let manual = match &icon.choice {
            IconChoice::Png(bytes) => Some(bytes),
            _ => None,
        };
        [manual, icon.automatic.as_ref(), icon.fallback.as_ref()]
            .into_iter()
            .flatten()
            .map(|bytes| bytes.len().div_ceil(3) * 4)
            .sum()
    }
    let images: usize = library
        .icon_changes
        .values()
        .map(|change| encoded(&change.before) + encoded(&change.after))
        .sum();
    // The directory is capped at 1024 IDs. Only count the exact JSON overhead
    // near the limit so routine edits never need a second image serialization.
    let max = lesportal_protocol::script_editor::MAX_DOCUMENT;
    if images > max.saturating_sub(2 * 1024 * 1024) {
        let message = ScriptIconUpdate {
            request_id: uuid::Uuid::nil().to_string(),
            changes: library.icon_changes.clone(),
            history: library.icon_history.clone(),
        };
        struct Limit(usize);
        impl io::Write for Limit {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.0 = self
                    .0
                    .checked_sub(buf.len())
                    .ok_or_else(|| io::Error::other("图标同步数据超过容量，请分批导入。"))?;
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        serde_json::to_writer(Limit(max), &message)?;
    }
    Ok(())
}

impl Store {
    pub(super) fn icon(&self, id: &str) -> ScriptIcon {
        self.library
            .icon_changes
            .get(id)
            .map(|c| &c.after)
            .or_else(|| self.icons.icons.get(id))
            .cloned()
            .unwrap_or_default()
    }

    pub fn displayed_icons(&self, history: IconHistory) -> ScriptIconSnapshot {
        ScriptIconSnapshot {
            parent: self.icons.parent.clone(),
            icons: self
                .library
                .scripts
                .iter()
                .filter_map(|entry| {
                    let icon = self.icon(&entry.id);
                    (icon != ScriptIcon::default()).then(|| (entry.id.clone(), icon))
                })
                .collect(),
            history,
        }
    }

    pub(super) fn stage_icon(
        &self,
        library: &mut Library,
        id: &str,
        change: Option<ScriptIconChange>,
    ) -> io::Result<()> {
        let Some(mut change) = change else {
            return Ok(());
        };
        if change.before != self.icon(id) && change.after != self.icon(id) {
            return Err(io::Error::other("动作图标已修改，请重新选择。"));
        }
        if let Some(previous) = library.icon_changes.get(id) {
            change.before = previous.before.clone();
        }
        if change.before == change.after {
            library.icon_changes.remove(id);
        } else {
            change.after.validate().map_err(io::Error::other)?;
            library.icon_changes.insert(id.to_owned(), change);
        }
        Ok(())
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn saved_history(&self) -> Option<&IconHistory> {
        self.library.icon_history.as_ref()
    }

    pub fn has_icon_changes(&self) -> bool {
        !self.library.icon_changes.is_empty()
    }

    pub fn icon_update(
        &self,
        request_id: &str,
        history: Option<IconHistory>,
    ) -> Option<ScriptIconUpdate> {
        (self.has_icon_changes() || history.is_some()).then(|| ScriptIconUpdate {
            request_id: request_id.into(),
            changes: self.library.icon_changes.clone(),
            history,
        })
    }

    // Only called for the same generation, with no file worker active.
    // Do not let an I/O failure put acknowledged changes back into the
    // display overlay or a later catalog request.
    pub fn acknowledge_icons(&mut self, artwork: bool, history: bool) -> io::Result<()> {
        let active = std::sync::Arc::make_mut(&mut self.library);
        if artwork {
            active.icon_changes.clear();
        }
        if history {
            active.icon_history = None;
        }
        self.needs_icon_cleanup = true;
        self.flush_icon_cleanup()
    }

    pub fn flush_icon_cleanup(&mut self) -> io::Result<()> {
        if self.needs_icon_cleanup {
            self.commit((*self.library).clone())?;
        }
        Ok(())
    }

    pub fn resolve_icons(&mut self, use_local: bool) -> io::Result<()> {
        let mut next = (*self.library).clone();
        next.icon_changes.retain(|id, change| {
            let base = self.icons.icons.get(id).cloned().unwrap_or_default();
            if base == change.after {
                return false;
            }
            if base != change.before {
                if !use_local {
                    return false;
                }
                change.before = base;
            }
            true
        });
        self.commit(next)
    }
}
