//! Persistence for the script plugin's published catalog. The plugin owns
//! script bodies. The Host indexes only stable references and presentation.
use super::panel::{LEGACY_CONFIG, config_name};
use super::{Catalog, CatalogResult, TargetId, upgrade};
use lesportal_protocol::{AppChord, Manifest, SCRIPT_PLUGIN, SCRIPT_RUN, ScriptCatalogItem};
use rusqlite::{TransactionBehavior, params};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

// A stale UI target cannot recreate a reference after the script was
// removed. The parent action and the legacy saved slot are not script IDs.
pub(super) fn require_script_target(
    tx: &rusqlite::Transaction<'_>,
    plugin: &str,
    action: &str,
    config: Option<&str>,
) -> CatalogResult<()> {
    if plugin != SCRIPT_PLUGIN || action != SCRIPT_RUN {
        return Ok(());
    }
    let Some(id) = config.filter(|id| *id != LEGACY_CONFIG) else {
        return Ok(());
    };
    let exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM named_configs n JOIN installations i USING(plugin_id)
         WHERE n.plugin_id=?1 AND n.action_id=?2 AND n.id=?3 AND i.state='installed')",
        params![plugin, action, id],
        |row| row.get(0),
    )?;
    if !exists {
        return Err(lesportal_ui::zh!("invoke.configRemoved").into());
    }
    Ok(())
}

// Only the installed official package can publish a chord for a named script.
// Input without this field is also the on-disk representation from earlier versions.
pub(crate) fn script_chord(
    manifest: &Manifest,
    action: &str,
    input: &Value,
) -> Result<Option<AppChord>, String> {
    if manifest.plugin_id != SCRIPT_PLUGIN || action != SCRIPT_RUN {
        return Ok(None);
    }
    let Some(raw) = input.get("chord") else {
        return Ok(None);
    };
    let chord: AppChord = raw
        .as_str()
        .ok_or_else(|| "SCRIPT_CHORD_INVALID · 快捷键格式无效。".to_owned())?
        .parse()?;
    if !supports_chord(manifest, chord) {
        return Err("SCRIPT_CHORD_UNSUPPORTED · 当前插件版本不支持发送此快捷键。".into());
    }
    Ok(Some(chord))
}

fn supports_chord(manifest: &Manifest, chord: AppChord) -> bool {
    if chord.is_system_key() {
        manifest.supports_script_system_keys()
    } else {
        manifest.supports_script_chords()
    }
}

// A full history from the wire must be decoded against its own stream's
// acknowledged snapshot before it is allowed into the write transaction.
#[derive(Default)]
pub(crate) struct ScriptIconEdits {
    pub changes: BTreeMap<String, lesportal_ui::ScriptIconChange>,
    pub history: Option<lesportal_script_editor::IconHistoryDraft>,
}

// All fallible reads are done inside the write transaction. Only removed
// script IDs can change favorites, disabled entrypoints or key bindings.
pub(crate) struct ScriptCatalogCommit {
    pub configs: super::ActionConfigs,
    pub removed: BTreeSet<String>,
    pub icons: BTreeMap<TargetId, lesportal_ui::ScriptIcon>,
    pub history: Option<lesportal_ui::IconHistory>,
}

impl Catalog {
    #[cfg(test)]
    pub(crate) fn sync_script_configs(
        &self,
        package: &super::InstalledPackage,
        items: &[ScriptCatalogItem],
    ) -> CatalogResult<()> {
        self.sync_script_catalog(package, items, None).map(|_| ())
    }

    pub(crate) fn sync_script_catalog(
        &self,
        package: &super::InstalledPackage,
        items: &[ScriptCatalogItem],
        update: Option<ScriptIconEdits>,
    ) -> CatalogResult<ScriptCatalogCommit> {
        use crate::platform_log::catalog_failure;
        let manifest = &package.manifest;
        let batch = ScriptBatch::validate(manifest, items)
            .inspect_err(|e| catalog_failure("script_catalog_validate", e.as_ref()))?;
        let mut db = self
            .connection()
            .inspect_err(|e| catalog_failure("script_catalog_open", e.as_ref()))?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .inspect_err(|e| catalog_failure("script_catalog_begin", e))?;
        let removed = batch
            .replace_configs(&tx, package)
            .inspect_err(|e| catalog_failure("script_catalog_write", e.as_ref()))?;
        let update = update.unwrap_or_default();
        let history = super::icons::sync_scripts(
            &tx,
            &batch.sources,
            manifest.supports_script_icon_style(),
            &update.changes,
            update.history,
        )
        .inspect_err(|e| catalog_failure("script_catalog_icons", e.as_ref()))?;
        let commit = ScriptCatalogCommit {
            configs: super::action_configs(&tx, manifest)
                .inspect_err(|e| catalog_failure("script_catalog_read_configs", e.as_ref()))?,
            removed,
            icons: super::icons::named_script_icons(&tx)
                .inspect_err(|e| catalog_failure("script_catalog_read_icons", e.as_ref()))?,
            history,
        };
        tx.commit()
            .inspect_err(|e| catalog_failure("script_catalog_commit", e))?;
        Ok(commit)
    }
}

struct ScriptBatch<'a> {
    sources: BTreeMap<&'a str, Option<&'a str>>,
    entries: Vec<(&'a ScriptCatalogItem, &'a str, Value)>,
    contract: &'a str,
}

impl<'a> ScriptBatch<'a> {
    fn validate(manifest: &'a Manifest, items: &'a [ScriptCatalogItem]) -> CatalogResult<Self> {
        if manifest.plugin_id != SCRIPT_PLUGIN {
            return Err("SCRIPT_CATALOG_UNAVAILABLE".into());
        }
        let action = manifest
            .actions
            .iter()
            .find(|action| action.action_id == SCRIPT_RUN)
            .ok_or("SCRIPT_ACTION_MISSING")?;
        let styled = manifest.supports_script_icon_style();
        let mut sources = BTreeMap::new();
        let mut entries = Vec::with_capacity(items.len());
        for item in items {
            let valid_id = uuid::Uuid::parse_str(&item.script_id)
                .is_ok_and(|id| id.to_string() == item.script_id);
            let source = item.source_icon.as_deref();
            if !valid_id
                || item.revision == 0
                || source
                    .is_some_and(|id| !styled || !lesportal_protocol::is_script_source_icon(id))
                || sources.insert(item.script_id.as_str(), source).is_some()
            {
                return Err("SCRIPT_CATALOG_INVALID".into());
            }
            let name = config_name(&item.name)?;
            let mut input =
                serde_json::json!({"scriptId":item.script_id, "revision":item.revision});
            if let Some(chord) = item.chord {
                if !supports_chord(manifest, chord) {
                    return Err("SCRIPT_CHORD_UNSUPPORTED".into());
                }
                input["chord"] = Value::String(chord.to_string());
            }
            action.input.validate(&input)?;
            entries.push((item, name, input));
        }
        Ok(Self {
            sources,
            entries,
            contract: &action.contract_version,
        })
    }

    fn replace_configs(
        &self,
        tx: &rusqlite::Transaction<'_>,
        package: &super::InstalledPackage,
    ) -> CatalogResult<BTreeSet<String>> {
        upgrade::require_idle(tx, SCRIPT_PLUGIN)?;
        let installed: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM installations WHERE plugin_id=?1 AND content_hash=?2
             AND source=?3 AND state='installed' AND enabled=1)",
            params![SCRIPT_PLUGIN, package.content_hash, package.source],
            |row| row.get(0),
        )?;
        if !installed {
            return Err("SCRIPT_CATALOG_UNAVAILABLE".into());
        }
        let mut existing = tx.prepare(
            "SELECT id,name,parameters,contract_version FROM named_configs WHERE plugin_id=?1 AND action_id=?2",
        )?;
        let old = existing
            .query_map(params![SCRIPT_PLUGIN, SCRIPT_RUN], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    (
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, String>(3)?,
                    ),
                ))
            })?
            .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
        drop(existing);
        for (item, name, input) in &self.entries {
            let id = &item.script_id;
            if let Some((prior_name, Some(prior), contract)) = old.get(id) {
                let prior: Value = serde_json::from_str(prior)?;
                let revision = prior["revision"].as_u64().ok_or("SCRIPT_CATALOG_INVALID")?;
                if revision > item.revision
                    || (revision == item.revision
                        && (&prior != input || prior_name.as_str() != *name))
                {
                    return Err("SCRIPT_VERSION_CHANGED".into());
                }
                // A remount republishes the whole index. A changed action
                // contract still needs writing even for the same revision.
                if revision == item.revision && contract == self.contract {
                    continue;
                }
            }
            let changed = tx.execute(
                "INSERT INTO named_configs(id,plugin_id,action_id,name,parameters,contract_version)
                 VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(id) DO UPDATE SET
                 name=excluded.name, parameters=excluded.parameters, sealed=NULL, contract_version=excluded.contract_version
                 WHERE named_configs.plugin_id=excluded.plugin_id AND named_configs.action_id=excluded.action_id",
                params![id, SCRIPT_PLUGIN, SCRIPT_RUN, name, input.to_string(), self.contract],
            )?;
            if changed != 1 {
                return Err("SCRIPT_ID_CONFLICT".into());
            }
        }
        let removed: BTreeSet<_> = old
            .into_keys()
            .filter(|id| !self.sources.contains_key(id.as_str()))
            .collect();
        for id in &removed {
            let owner = params![SCRIPT_PLUGIN, SCRIPT_RUN, id];
            tx.execute(
                "DELETE FROM named_configs WHERE plugin_id=?1 AND action_id=?2 AND id=?3",
                owner,
            )?;
            tx.execute(
                "DELETE FROM action_bindings WHERE plugin_id=?1 AND action_id=?2 AND config_id=?3",
                owner,
            )?;
            tx.execute(
                "DELETE FROM favorites WHERE plugin_id=?1 AND action_id=?2 AND config_id=?3",
                owner,
            )?;
            tx.execute(
                "DELETE FROM disabled_action_entrypoints WHERE plugin_id=?1 AND action_id=?2 AND config_id=?3",
                owner,
            )?;
            // Wheel slots retain the unavailable identity, as for uninstalled actions.
        }
        Ok(removed)
    }
}
