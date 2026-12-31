use super::{Catalog, CatalogResult, InstalledPackage, TargetId, upgrade};
use lesportal_protocol::ActionEntrypoint;
use rusqlite::{Connection, TransactionBehavior, params};
use std::collections::{BTreeMap, BTreeSet};

/// Only user-disabled entries are stored. A missing preference follows the manifest.
pub(crate) type EntrypointPreferences = BTreeMap<TargetId, BTreeSet<String>>;

pub(super) fn migrate(db: &Connection) -> CatalogResult<()> {
    db.execute_batch(
        "CREATE TABLE disabled_action_entrypoints (
            plugin_id TEXT NOT NULL REFERENCES installations(plugin_id) ON DELETE CASCADE,
            action_id TEXT NOT NULL,
            config_id TEXT NOT NULL,
            entrypoint TEXT NOT NULL CHECK(entrypoint IN ('palette','wheel','shortcut')),
            PRIMARY KEY(plugin_id,action_id,config_id,entrypoint)
         ) WITHOUT ROWID;
         PRAGMA user_version=14;",
    )?;
    Ok(())
}

impl Catalog {
    pub(crate) fn entrypoint_preferences(&self) -> CatalogResult<EntrypointPreferences> {
        let db = self.connection()?;
        let mut q = db.prepare(
            "SELECT plugin_id,action_id,NULLIF(config_id,''),entrypoint FROM disabled_action_entrypoints",
        )?;
        let mut rows = q.query([])?;
        let mut preferences = EntrypointPreferences::new();
        while let Some(row) = rows.next()? {
            let target = TargetId {
                plugin: row.get(0)?,
                action: row.get(1)?,
                config: row.get(2)?,
            };
            preferences.entry(target).or_default().insert(row.get(3)?);
        }
        Ok(preferences)
    }

    pub(crate) fn save_entrypoint(
        &self,
        package: &InstalledPackage,
        target: &TargetId,
        entry: ActionEntrypoint,
        enabled: bool,
    ) -> CatalogResult<()> {
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        upgrade::require_idle(&tx, &target.plugin)?;
        let current: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM installations
             WHERE plugin_id=?1 AND content_hash=?2 AND source=?3 AND state='installed')",
            params![target.plugin, package.content_hash, package.source],
            |r| r.get(0),
        )?;
        if !current {
            return Err(lesportal_ui::zh!("invoke.replaced").into());
        }
        let sql = if enabled {
            "DELETE FROM disabled_action_entrypoints
             WHERE plugin_id=?1 AND action_id=?2 AND config_id=?3 AND entrypoint=?4"
        } else {
            super::script_catalog::require_script_target(
                &tx,
                &target.plugin,
                &target.action,
                target.config.as_deref(),
            )?;
            "INSERT INTO disabled_action_entrypoints(plugin_id,action_id,config_id,entrypoint)
             VALUES(?1,?2,?3,?4) ON CONFLICT DO NOTHING"
        };
        tx.execute(
            sql,
            params![
                target.plugin,
                target.action,
                target.config.as_deref().unwrap_or(""),
                entry.as_str()
            ],
        )?;
        tx.commit()?;
        Ok(())
    }
}
