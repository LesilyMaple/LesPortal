//! Artwork is profile data. It never changes the input contract or script revision.
use super::{Catalog, CatalogResult, InstalledPackage, TargetId, upgrade};
use lesportal_protocol::{SCRIPT_PLUGIN, SCRIPT_RUN};
use lesportal_ui::{IconChoice, IconHistory, IconStyle, ScriptIcon, ScriptIconChange};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};
use std::collections::BTreeMap;

pub(super) fn initialize(tx: &Transaction<'_>) -> CatalogResult<()> {
    // wheel_slot_appearance requires a title or an explicit image. Keep styles
    // on the binding itself so both can be inherited and old rows remain valid.
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS action_icons_v1(
            plugin_id TEXT NOT NULL REFERENCES installations(plugin_id) ON DELETE CASCADE,
            action_id TEXT NOT NULL, config_id TEXT NOT NULL,
            builtin TEXT, png BLOB, automatic BLOB, fallback BLOB,
            CHECK (builtin IS NULL OR png IS NULL),
            CHECK (fallback IS NULL OR builtin IS NOT NULL),
            PRIMARY KEY(plugin_id,action_id,config_id)
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS icon_history_v1(
            singleton INTEGER PRIMARY KEY CHECK(singleton=1), history TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS wheel_slot_style_v1(
            source TEXT NOT NULL, slot INTEGER NOT NULL, style TEXT NOT NULL,
            PRIMARY KEY(source,slot),
            FOREIGN KEY(source,slot) REFERENCES wheel_slots(source,slot) ON DELETE CASCADE
         ) WITHOUT ROWID;",
    )?;
    // Keep existing icons and add nullable defaults in the same transaction.
    if !tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('action_icons_v1') WHERE name='style')",
        [],
        |row| row.get::<_, bool>(0),
    )? {
        tx.execute_batch(
            "ALTER TABLE action_icons_v1 ADD COLUMN style TEXT;
             ALTER TABLE action_icons_v1 ADD COLUMN source_icon TEXT;",
        )?;
    }
    Ok(())
}

pub(super) fn read_style(json: Option<String>) -> IconStyle {
    json.and_then(|s| serde_json::from_str::<IconStyle>(&s).ok())
        .filter(|style| style.validate().is_ok())
        .unwrap_or_default()
}

fn read_icon(row: &Row<'_>) -> rusqlite::Result<ScriptIcon> {
    let choice = if let Some(id) = row.get::<_, Option<String>>("builtin")? {
        IconChoice::Builtin(id)
    } else if let Some(bytes) = row.get::<_, Option<Vec<u8>>>("png")? {
        IconChoice::Png(bytes.into())
    } else {
        IconChoice::Default
    };
    Ok(ScriptIcon {
        choice,
        style: read_style(row.get("style")?),
        source_icon: row
            .get::<_, Option<String>>("source_icon")?
            .filter(|id| lesportal_protocol::is_script_source_icon(id)),
        automatic: row.get::<_, Option<Vec<u8>>>("automatic")?.map(Into::into),
        fallback: row.get::<_, Option<Vec<u8>>>("fallback")?.map(Into::into),
    })
}

fn current(tx: &Transaction<'_>, target: &TargetId) -> CatalogResult<ScriptIcon> {
    Ok(tx
        .query_row(
            "SELECT builtin,png,automatic,fallback,style,source_icon FROM action_icons_v1
         WHERE plugin_id=?1 AND action_id=?2 AND config_id=?3",
            params![
                target.plugin,
                target.action,
                target.config.as_deref().unwrap_or("")
            ],
            read_icon,
        )
        .optional()?
        .unwrap_or_default())
}

fn write(tx: &Transaction<'_>, target: &TargetId, icon: &ScriptIcon) -> CatalogResult<()> {
    let config = target.config.as_deref().unwrap_or("");
    if icon == &ScriptIcon::default() {
        tx.execute(
            "DELETE FROM action_icons_v1 WHERE plugin_id=?1 AND action_id=?2 AND config_id=?3",
            params![target.plugin, target.action, config],
        )?;
    } else {
        let (builtin, png) = match &icon.choice {
            IconChoice::Builtin(name) => (Some(name.as_str()), None),
            IconChoice::Png(bytes) => (None, Some(bytes.as_ref())),
            IconChoice::Default => (None, None),
        };
        let style = (!icon.style.is_default())
            .then(|| serde_json::to_string(&icon.style))
            .transpose()?;
        tx.execute(
            "INSERT INTO action_icons_v1(plugin_id,action_id,config_id,builtin,png,automatic,fallback,style,source_icon)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)
             ON CONFLICT(plugin_id,action_id,config_id) DO UPDATE SET
                builtin=excluded.builtin,png=excluded.png,automatic=excluded.automatic,fallback=excluded.fallback,
                style=excluded.style,source_icon=excluded.source_icon",
            params![target.plugin, target.action, config, builtin, png, icon.automatic.as_deref(), icon.fallback.as_deref(), style, icon.source_icon],
        )?;
    }
    Ok(())
}

fn stored_history(db: &Connection) -> rusqlite::Result<Option<String>> {
    db.query_row(
        "SELECT history FROM icon_history_v1 WHERE singleton=1",
        [],
        |row| row.get(0),
    )
    .optional()
}

pub(super) fn save_history(db: &Connection, history: &IconHistory) -> CatalogResult<()> {
    db.execute(
        "INSERT INTO icon_history_v1(singleton,history) VALUES(1,?1)
         ON CONFLICT(singleton) DO UPDATE SET history=excluded.history",
        [serde_json::to_string(history)?],
    )?;
    Ok(())
}

/// Run inside the named-configuration transaction. A retry of the same batch
/// is idempotent; a stale import may never overwrite a newer manual selection.
pub(crate) fn sync_scripts(
    tx: &Transaction<'_>,
    sources: &BTreeMap<&str, Option<&str>>,
    styled: bool,
    changes: &BTreeMap<String, ScriptIconChange>,
    history: Option<lesportal_script_editor::IconHistoryDraft>,
) -> CatalogResult<Option<IconHistory>> {
    let mut target = TargetId::action(SCRIPT_PLUGIN, SCRIPT_RUN);
    for (id, change) in changes {
        if !sources.contains_key(id.as_str()) {
            if change.after == ScriptIcon::default() {
                continue;
            }
            return Err("SCRIPT_ICON_CONFLICT".into());
        }
        target.config = Some(id.clone());
        let stored = current(tx, &target)?;
        // Source is catalog metadata. An older plugin only knows about the
        // artwork and must not conflict with or overwrite a newer Host style.
        let normalize = |value: &ScriptIcon| ScriptIcon {
            source_icon: stored.source_icon.clone(),
            style: if styled { value.style } else { stored.style },
            ..value.clone()
        };
        let after = normalize(&change.after);
        if stored == after {
            continue;
        }
        if stored != normalize(&change.before) {
            return Err("SCRIPT_ICON_CONFLICT".into());
        }
        write(tx, &target, &after)?;
    }
    {
        let mut set_source = tx.prepare(
            "INSERT INTO action_icons_v1(plugin_id,action_id,config_id,source_icon)
             VALUES(?1,?2,?3,?4)
             ON CONFLICT(plugin_id,action_id,config_id) DO UPDATE SET source_icon=excluded.source_icon
             WHERE source_icon IS NOT excluded.source_icon",
        )?;
        let mut clear_source = tx.prepare(
            "UPDATE action_icons_v1 SET source_icon=NULL
             WHERE plugin_id=?1 AND action_id=?2 AND config_id=?3 AND source_icon IS NOT NULL",
        )?;
        for (id, source) in sources {
            if let Some(source) = source {
                set_source.execute(params![SCRIPT_PLUGIN, SCRIPT_RUN, id, source])?;
            } else {
                // A catalog without type information must not retain a stale
                // glyph after a program is replaced by an inline script.
                clear_source.execute(params![SCRIPT_PLUGIN, SCRIPT_RUN, id])?;
            }
        }
    }
    // Script IDs absent from this complete list are gone. Slot artwork is
    // intentionally independent and survives a broken wheel binding.
    tx.execute(
        "DELETE FROM action_icons_v1 WHERE plugin_id=?1 AND action_id=?2 AND config_id<>''
         AND (config_id NOT IN (SELECT id FROM named_configs WHERE plugin_id=?1 AND action_id=?2)
              OR (builtin IS NULL AND png IS NULL AND automatic IS NULL
                  AND style IS NULL AND source_icon IS NULL))",
        params![SCRIPT_PLUGIN, SCRIPT_RUN],
    )?;
    let Some(draft) = history else {
        return Ok(None);
    };
    // Other commands may have committed while this request was in transit.
    // A missing row is an empty history. A malformed row must abort the
    // whole transaction, never turn a read failure into a replacement.
    let mut latest = stored_history(tx)?
        .as_deref()
        .map(serde_json::from_str::<IconHistory>)
        .transpose()?
        .unwrap_or_default();
    latest.normalize();
    let merged = draft.into_history(&latest);
    if merged != latest {
        save_history(tx, &merged)?;
    }
    Ok(Some(merged))
}

// Source metadata can change without a manual icon update. Read the whole
// named-script layer, leaving the parent, other plugins and slots untouched.
pub(super) fn named_script_icons(
    tx: &Transaction<'_>,
) -> CatalogResult<BTreeMap<TargetId, ScriptIcon>> {
    let mut q = tx.prepare(
        "SELECT config_id,builtin,png,automatic,fallback,style,source_icon FROM action_icons_v1
         WHERE plugin_id=?1 AND action_id=?2 AND config_id<>''",
    )?;
    let rows = q.query_map(params![SCRIPT_PLUGIN, SCRIPT_RUN], |row| {
        let mut target = TargetId::action(SCRIPT_PLUGIN, SCRIPT_RUN);
        target.config = Some(row.get(0)?);
        Ok((target, read_icon(row)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

impl Catalog {
    pub(crate) fn icon_preferences(
        &self,
    ) -> CatalogResult<(BTreeMap<TargetId, ScriptIcon>, IconHistory)> {
        let db = self.connection()?;
        let mut q = db.prepare(
            "SELECT plugin_id,action_id,NULLIF(config_id,''),builtin,png,automatic,fallback,style,source_icon FROM action_icons_v1",
        )?;
        let icons = q
            .query_map([], |row| {
                let target = TargetId {
                    plugin: row.get(0)?,
                    action: row.get(1)?,
                    config: row.get(2)?,
                };
                Ok((target, read_icon(row)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut history = stored_history(&db)?
            .and_then(|s| serde_json::from_str::<IconHistory>(&s).ok())
            .unwrap_or_default();
        history.normalize();
        Ok((icons, history))
    }

    pub(crate) fn save_icon_history(&self, history: &IconHistory) -> CatalogResult<()> {
        save_history(&self.connection()?, history)
    }

    pub(crate) fn save_action_icon(
        &self,
        package: &InstalledPackage,
        target: &TargetId,
        before: &ScriptIcon,
        after: &ScriptIcon,
        history: Option<&IconHistory>,
    ) -> CatalogResult<()> {
        after.validate()?;
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        upgrade::require_idle(&tx, &target.plugin)?;
        let installed: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM installations
             WHERE plugin_id=?1 AND content_hash=?2 AND source=?3 AND state='installed')",
            params![target.plugin, package.content_hash, package.source],
            |r| r.get(0),
        )?;
        if !installed {
            return Err(lesportal_ui::zh!("invoke.replaced").into());
        }
        if after != &ScriptIcon::default() {
            super::script_catalog::require_script_target(
                &tx,
                &target.plugin,
                &target.action,
                target.config.as_deref(),
            )?;
        }
        if current(&tx, target)? != *before {
            return Err(lesportal_ui::zh!("host.icons.changed").into());
        }
        write(&tx, target, after)?;
        if let Some(history) = history {
            save_history(&tx, history)?;
        }
        tx.commit()?;
        Ok(())
    }
}
