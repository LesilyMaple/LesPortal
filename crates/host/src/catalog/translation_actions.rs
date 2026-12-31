use super::CatalogResult;
use lesportal_protocol::{Manifest, TRANSLATION_PLUGIN};
use rusqlite::{OptionalExtension, Transaction, params};

const UNIFIED: &str = "translation.open";
const YOUDAO: &str = "translation.youdao";

#[cfg(test)]
mod tests;

/// The plugin and Host can be updated separately. Reconcile an already installed
/// manifest only while there are references to the retired action.
pub(super) fn reconcile_installed(tx: &Transaction<'_>) -> CatalogResult<()> {
    let bytes: Option<Vec<u8>> = tx
        .query_row(
            "SELECT manifest FROM installations WHERE plugin_id=?1 AND state='installed'
             AND EXISTS (
               SELECT 1 FROM action_bindings WHERE plugin_id=?1 AND action_id=?2 AND config_id=''
               UNION ALL SELECT 1 FROM favorites WHERE plugin_id=?1 AND action_id=?2 AND config_id=''
               UNION ALL SELECT 1 FROM wheel_slots WHERE plugin_id=?1 AND action_id=?2 AND config_id IS NULL
               UNION ALL SELECT 1 FROM disabled_action_entrypoints WHERE plugin_id=?1 AND action_id=?2 AND config_id=''
             )",
            params![TRANSLATION_PLUGIN, YOUDAO],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(bytes) = bytes {
        merge_bindings(tx, &Manifest::parse(&bytes)?)?;
    }
    Ok(())
}

pub(super) fn on_upgrade(
    tx: &Transaction<'_>,
    previous: &Manifest,
    accepted: &Manifest,
) -> CatalogResult<()> {
    if previous.plugin_id == TRANSLATION_PLUGIN
        && previous.actions.iter().any(|a| a.action_id == YOUDAO)
    {
        merge_bindings(tx, accepted)?;
    }
    Ok(())
}

fn merge_bindings(tx: &Transaction<'_>, manifest: &Manifest) -> CatalogResult<()> {
    if !manifest.supports_translation_sources()
        || !manifest.actions.iter().any(|a| a.action_id == UNIFIED)
        || manifest.actions.iter().any(|a| a.action_id == YOUDAO)
    {
        return Ok(());
    }

    // The old Youdao action declared its whole input sensitive, so it could only
    // have bindings to the action itself. Keep the chosen Youdao chord on conflict.
    let owner = params![TRANSLATION_PLUGIN, YOUDAO, UNIFIED];
    tx.execute(
        "UPDATE OR REPLACE action_bindings SET action_id=?3,use_saved=0
         WHERE plugin_id=?1 AND action_id=?2 AND config_id=''",
        owner,
    )?;
    tx.execute(
        "UPDATE OR REPLACE favorites SET action_id=?3
         WHERE plugin_id=?1 AND action_id=?2 AND config_id=''",
        owner,
    )?;
    // An entry remains disabled only if it was disabled for both old actions.
    tx.execute(
        "DELETE FROM disabled_action_entrypoints
         WHERE plugin_id=?1 AND action_id=?3 AND config_id='' AND entrypoint NOT IN
           (SELECT entrypoint FROM disabled_action_entrypoints
            WHERE plugin_id=?1 AND action_id=?2 AND config_id='')",
        owner,
    )?;
    tx.execute(
        "DELETE FROM disabled_action_entrypoints WHERE plugin_id=?1 AND action_id=?2 AND config_id=''",
        params![TRANSLATION_PLUGIN, YOUDAO],
    )?;
    if tx.execute(
        "UPDATE wheel_slots SET action_id=?3
         WHERE plugin_id=?1 AND action_id=?2 AND config_id IS NULL",
        owner,
    )? > 0
    {
        tx.execute(
            "UPDATE wheel_revision SET revision=revision+1 WHERE singleton=1",
            [],
        )?;
    }
    Ok(())
}
