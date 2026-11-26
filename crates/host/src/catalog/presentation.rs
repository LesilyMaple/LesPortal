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

impl Catalog {
    pub(crate) fn set_feedback(&self, plugin: &str, mode: &str, notify: bool) -> CatalogResult<()> {
        if !matches!(mode, "auto" | "task" | "window" | "copy") {
            return Err(lesportal_ui::zh!("feedback.unknownMode").into());
        }
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        let changed = tx.execute(
            "INSERT INTO activity_preferences(plugin_id,feedback,notify,feedback_hash,feedback_source)
             SELECT plugin_id,?2,?3,content_hash,source FROM installations WHERE plugin_id=?1
             ON CONFLICT(plugin_id) DO UPDATE SET feedback=excluded.feedback,notify=excluded.notify,
             feedback_hash=excluded.feedback_hash,feedback_source=excluded.feedback_source",
            params![plugin, mode, notify],
        )?;
        if changed == 0 {
            return Err(lesportal_ui::zh!("feedback.removed").into());
        }
        self.commit_feedback_change(plugin, tx)?;
        Ok(())
    }
}
