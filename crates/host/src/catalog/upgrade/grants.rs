//! Transfer only choices bound to the outgoing installation, inside the upgrade transaction.
use super::{CatalogResult, Manifest, Operation};
use lesportal_protocol::AI_CAPABILITY;
use rusqlite::{Connection, Transaction, params};
use std::collections::BTreeMap;

fn declares(m: &Manifest, feature: &str) -> bool {
    m.requested_permissions.iter().any(|p| p == feature)
        && m.required_features
            .iter()
            .chain(&m.optional_features)
            .any(|f| f == feature)
}

fn background_ai(m: &Manifest) -> bool {
    declares(m, AI_CAPABILITY)
        && m.roles.iter().any(|r| r == "backgroundServices")
        && m.runtime.is_some()
        && m.dependencies
            .iter()
            .any(|d| d.kind == "capability" && d.target_id == AI_CAPABILITY)
}

// The probe never sees these values. Host-side ReadSecret still checks the
// negotiated feature and validates the decrypted value against the new schema.
pub(super) fn sealed_settings(
    db: &Connection,
    op: &Operation,
    previous: &Manifest,
    accepted: &Manifest,
) -> CatalogResult<BTreeMap<String, Vec<u8>>> {
    let mut settings = BTreeMap::new();
    if !declares(previous, "settings.secret.read") || !declares(accepted, "settings.secret.read") {
        return Ok(settings);
    }
    let mut query = db.prepare(
        "SELECT setting_key, sealed FROM upgrade_settings
         WHERE operation=?1 AND sealed IS NOT NULL AND trusted_hash=?2 AND trusted_source=?3",
    )?;
    let mut rows = query.query(params![op.id, op.old.hash, op.old.source])?;
    while let Some(row) = rows.next()? {
        let key: String = row.get(0)?;
        let secret_type = |m: &Manifest| {
            m.settings
                .iter()
                .find(|s| s.key == key && s.schema.has_sensitive_fields())
                .map(|s| s.schema.type_name())
        };
        if let Some(kind) = secret_type(previous)
            && secret_type(accepted) == Some(kind)
        {
            settings.insert(key, row.get(1)?);
        }
    }
    Ok(settings)
}

pub(super) fn replace_installation(
    tx: &Transaction<'_>,
    op: &Operation,
    previous: &Manifest,
    accepted: &Manifest,
) -> CatalogResult<()> {
    let id = &accepted.plugin_id;
    let old = &op.old;
    let new = &op.new;
    // Only transfer the existing background grant across a compatible upgrade.
    let background = background_ai(previous)
        && background_ai(accepted)
        && tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM ai_background WHERE plugin_id=?1 AND hash=?2 AND source=?3)",
            params![id, old.hash, old.source],
            |r| r.get::<_, bool>(0),
        )?;
    tx.execute(
        "UPDATE installations SET manifest=?2,content_hash=?3,source=?4,data_generation=?5,enabled=?6
         WHERE plugin_id=?1",
        params![id, new.manifest, new.hash, new.source, op.id, op.was_enabled],
    )?;
    if background {
        tx.execute(
            "INSERT INTO ai_background(plugin_id,hash,source) VALUES(?1,?2,?3)",
            params![id, new.hash, new.source],
        )?;
    }
    for key in sealed_settings(tx, op, previous, accepted)?.keys() {
        tx.execute(
            "UPDATE plugin_settings SET trusted_hash=?3,trusted_source=?4
             WHERE plugin_id=?1 AND setting_key=?2 AND trusted_hash=?5 AND trusted_source=?6",
            params![id, key, new.hash, new.source, old.hash, old.source],
        )?;
    }
    // Earlier task_history rows retain their original identity, so late results
    // cannot overwrite the clipboard after an upgrade.
    tx.execute(
        "UPDATE activity_preferences SET feedback_hash=?2,feedback_source=?3
         WHERE plugin_id=?1 AND feedback='copy' AND feedback_hash=?4 AND feedback_source=?5",
        params![id, new.hash, new.source, old.hash, old.source],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Catalog;

    fn staged(db: &Connection, bytes: &[u8]) -> CatalogResult<(Operation, Manifest, Manifest)> {
        let previous = Manifest::parse(bytes)?;
        let mut edited: serde_json::Value = serde_json::from_slice(bytes)?;
        edited["version"] = "2.0.0".into();
        edited["publisher"]["name"] = "Updated publisher".into();
        let candidate = serde_json::to_vec(&edited)?;
        let accepted = Manifest::parse(&candidate)?;
        let id = &previous.plugin_id;
        db.execute(
            "INSERT INTO installations(plugin_id,manifest,content_hash,source)
             VALUES(?1,?2,'old','before.zip')",
            params![id, bytes],
        )?;
        db.execute(
            "INSERT INTO upgrade_operations(operation,plugin_id,phase,old_manifest,old_hash,old_source,
             old_generation,was_enabled,new_manifest,new_hash,new_source)
             VALUES('op',?1,'probing',?2,'old','before.zip','',1,?3,'new','after.zip')",
            params![id, bytes, candidate],
        )?;
        Ok((super::super::load(db, id, "op")?, previous, accepted))
    }

    #[test]
    fn background_ai_requires_an_existing_choice_and_both_manifests() -> CatalogResult<()> {
        let root = tempfile::tempdir()?;
        let catalog = Catalog::open(root.path())?;
        let mut db = catalog.connection()?;
        let (op, old, new) = staged(
            &db,
            include_bytes!("../../../../../sdk/examples/ai/package/manifest.json"),
        )?;
        let tx = db.transaction()?;
        replace_installation(&tx, &op, &old, &new)?;
        let count = |db: &Connection| {
            db.query_row("SELECT count(*) FROM ai_background", [], |r| {
                r.get::<_, i64>(0)
            })
        };
        assert_eq!(count(&tx)?, 0);
        tx.rollback()?;
        db.execute(
            "INSERT INTO ai_background VALUES(?1,'old','before.zip')",
            [&old.plugin_id],
        )?;
        let tx = db.transaction()?;
        let mut removed = new.clone();
        removed.roles.retain(|role| role != "backgroundServices");
        replace_installation(&tx, &op, &old, &removed)?;
        assert_eq!(count(&tx)?, 0);
        tx.rollback()?;
        let tx = db.transaction()?;
        replace_installation(&tx, &op, &old, &new)?;
        tx.commit()?;
        assert!(
            catalog
                .ai_settings()?
                .background_allowed(&catalog.list()?[0])
        );
        Ok(())
    }

    #[test]
    fn settings_and_copy_keep_identity_boundaries_across_rollback() -> CatalogResult<()> {
        let root = tempfile::tempdir()?;
        let catalog = Catalog::open(root.path())?;
        let mut db = catalog.connection()?;
        let (op, old, new) = staged(
            &db,
            include_bytes!("../../../../../sdk/examples/action/package/manifest.json"),
        )?;
        db.execute(
            "INSERT INTO plugin_settings(plugin_id,setting_key,sealed,trusted_hash,trusted_source)
             VALUES(?1,'access-token',x'01','old','before.zip')",
            [&old.plugin_id],
        )?;
        db.execute(
            "INSERT INTO upgrade_settings
             SELECT 'op',setting_key,plain_json,sealed,trusted_hash,trusted_source FROM plugin_settings",
            [],
        )?;
        db.execute(
            "INSERT INTO activity_preferences(plugin_id,feedback,feedback_hash,feedback_source)
             VALUES(?1,'copy','old','before.zip')",
            [&old.plugin_id],
        )?;
        assert!(sealed_settings(&db, &op, &old, &new)?.contains_key("access-token"));
        let mut removed = new.clone();
        removed.requested_permissions.clear();
        assert!(sealed_settings(&db, &op, &old, &removed)?.is_empty());
        let bindings = |db: &Connection| {
            db.query_row(
                "SELECT trusted_hash, feedback_hash FROM plugin_settings
                 JOIN activity_preferences USING(plugin_id)",
                [],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
        };
        let tx = db.transaction()?;
        replace_installation(&tx, &op, &old, &new)?;
        assert_eq!(bindings(&tx)?, ("new".into(), "new".into()));
        tx.rollback()?;
        assert_eq!(bindings(&db)?, ("old".into(), "old".into()));
        Ok(())
    }
}
