use super::{Catalog, CatalogResult};
use rusqlite::{Connection, params};

pub(crate) fn migrate(db: &Connection) -> CatalogResult<()> {
    db.execute_batch(
        "ALTER TABLE activity_preferences ADD COLUMN feedback TEXT NOT NULL DEFAULT 'auto';
        ALTER TABLE activity_preferences ADD COLUMN notify INTEGER NOT NULL DEFAULT 1;
        ALTER TABLE activity_preferences ADD COLUMN feedback_hash TEXT;
        ALTER TABLE activity_preferences ADD COLUMN feedback_source TEXT;",
    )?;
    Ok(())
}

pub(super) fn migrate_notification_default(db: &Connection) -> CatalogResult<()> {
    // A legacy 1 was also written when users edited an unrelated preference.
    // Start with notifications off until the user explicitly enables the channel.
    db.execute_batch(
        "ALTER TABLE activity_preferences DROP COLUMN notify;
         ALTER TABLE activity_preferences ADD COLUMN notify INTEGER NOT NULL DEFAULT 0;
         PRAGMA user_version=13;",
    )?;
    Ok(())
}

impl Catalog {
    pub(crate) fn set_feedback_mode(
        &self,
        plugin: &str,
        hash: &str,
        source: &str,
        mode: &str,
    ) -> CatalogResult<()> {
        if !matches!(mode, "auto" | "task" | "window" | "copy") {
            return Err(lesportal_ui::zh!("feedback.unknownMode").into());
        }
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        let changed = tx.execute(
            "INSERT INTO activity_preferences(plugin_id,feedback,feedback_hash,feedback_source)
             SELECT plugin_id,?4,content_hash,source FROM installations WHERE plugin_id=?1 AND content_hash=?2 AND source=?3 AND state='installed'
             ON CONFLICT(plugin_id) DO UPDATE SET feedback=excluded.feedback,
             feedback_hash=excluded.feedback_hash,feedback_source=excluded.feedback_source",
            params![plugin, hash, source, mode],
        )?;
        if changed == 0 {
            return Err(lesportal_ui::zh!("feedback.staleSetting").into());
        }
        self.commit_feedback_update(plugin, tx, |versions| versions.change_mode(mode))?;
        Ok(())
    }

    pub(crate) fn set_feedback_notify(&self, plugin: &str, notify: bool) -> CatalogResult<()> {
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        let changed = tx.execute(
            "INSERT INTO activity_preferences(plugin_id,notify)
             SELECT plugin_id,?2 FROM installations WHERE plugin_id=?1 AND state='installed'
             ON CONFLICT(plugin_id) DO UPDATE SET notify=excluded.notify",
            params![plugin, notify],
        )?;
        if changed == 0 {
            return Err(lesportal_ui::zh!("feedback.removed").into());
        }
        self.commit_feedback_update(plugin, tx, |versions| versions.change_notification(notify))?;
        Ok(())
    }
}
