use super::{Catalog, CatalogResult, upgrade};
use lesportal_protocol::{ActionDefinition, Manifest};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// 旧版每个动作唯一的保存槽。此 ID 由插件和动作限定，与新建的 UUID 不重合。
pub(crate) const LEGACY_CONFIG: &str = "saved";

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct TargetId {
    pub plugin: String,
    pub action: String,
    pub config: Option<String>,
}

impl TargetId {
    pub(crate) fn action(plugin: &str, action: &str) -> Self {
        Self {
            plugin: plugin.into(),
            action: action.into(),
            config: None,
        }
    }
}

#[derive(Clone)]
pub(crate) struct NamedConfig {
    pub id: String,
    pub action: String,
    pub name: String,
    pub parameters: Result<Value, String>,
}

pub(super) fn migrate(db: &Connection) -> CatalogResult<()> {
    // 保持 v2 原契约及 v4 升级快照的字段语义。原绑定统一以空配置 ID 指向原动作。
    db.execute_batch(
        "ALTER TABLE action_configs ADD COLUMN display_name TEXT;
         CREATE TABLE named_configs(
           id TEXT PRIMARY KEY NOT NULL, plugin_id TEXT NOT NULL REFERENCES installations(plugin_id) ON DELETE CASCADE,
           action_id TEXT NOT NULL, name TEXT NOT NULL, contract_version TEXT NOT NULL,
           parameters TEXT, sealed BLOB, CHECK((parameters IS NULL) != (sealed IS NULL)));
         CREATE INDEX named_config_owner ON named_configs(plugin_id,action_id);
         CREATE TABLE favorites(plugin_id TEXT NOT NULL REFERENCES installations(plugin_id) ON DELETE CASCADE,
           action_id TEXT NOT NULL, config_id TEXT NOT NULL, PRIMARY KEY(plugin_id,action_id,config_id));
         ALTER TABLE task_history ADD COLUMN config_id TEXT;
         CREATE INDEX target_usage ON task_history(plugin_id,action_id,config_id);
         ALTER TABLE action_bindings RENAME TO action_bindings_v5;
         CREATE TABLE action_bindings(plugin_id TEXT NOT NULL REFERENCES installations(plugin_id) ON DELETE CASCADE,
           action_id TEXT NOT NULL, contract TEXT NOT NULL, chord TEXT NOT NULL UNIQUE,
           config_id TEXT NOT NULL DEFAULT '', use_saved INTEGER NOT NULL DEFAULT 0 CHECK(use_saved IN (0,1)), PRIMARY KEY(plugin_id,action_id,config_id));
         INSERT INTO action_bindings(plugin_id,action_id,contract,chord,use_saved)
           SELECT plugin_id,action_id,contract,chord,1 FROM action_bindings_v5;
         DROP TABLE action_bindings_v5;"
    )?;
    Ok(())
}

pub(super) fn compatible_input(
    action: Option<&ActionDefinition>,
    version: Option<&str>,
    raw: &str,
) -> Result<Value, String> {
    let action = action.ok_or(lesportal_ui::zh!("config.missingAction"))?;
    let old = version.ok_or(lesportal_ui::zh!("config.unknownVersion"))?;
    if old.split('.').next() != action.contract_version.split('.').next() {
        return Err(format!(
            lesportal_ui::zh!("config.majorMismatch"),
            action.contract_version,
            old = old
        ));
    }
    let value = serde_json::from_str(raw).map_err(|_| lesportal_ui::zh!("config.malformed"))?;
    action
        .input
        .validate(&value)
        .map_err(|e| format!(lesportal_ui::zh!("config.invalidValue"), e = e))?;
    if action.input.contains_sensitive_value(&value) {
        return Err(lesportal_ui::zh!("config.sensitive").into());
    }
    Ok(value)
}

pub(super) fn config_name(name: &str) -> CatalogResult<&str> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 128 || name.chars().any(char::is_control) {
        return Err(lesportal_ui::zh!("config.invalidName").into());
    }
    Ok(name)
}

pub(super) fn named_configs(db: &Connection, m: &Manifest) -> CatalogResult<Vec<NamedConfig>> {
    let actions = m
        .actions
        .iter()
        .map(|a| (a.action_id.as_str(), a))
        .collect::<BTreeMap<_, _>>();
    let mut q = db.prepare("SELECT id,action_id,name,parameters,contract_version FROM named_configs WHERE plugin_id=?1 ORDER BY rowid")?;
    let out = q
        .query_map([&m.plugin_id], |r| {
            let action: String = r.get(1)?;
            let parameters = match r.get::<_, Option<String>>(3)? {
                Some(raw) => compatible_input(
                    actions.get(action.as_str()).copied(),
                    Some(&r.get::<_, String>(4)?),
                    &raw,
                ),
                None => Err(lesportal_ui::zh!("config.sealed").into()),
            };
            Ok(NamedConfig {
                id: r.get(0)?,
                action,
                name: r.get(2)?,
                parameters,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(out)
}

pub(super) fn protect_named_inputs(db: &Connection, m: &Manifest) -> CatalogResult<()> {
    for a in m.actions.iter().filter(|a| a.input.has_sensitive_fields()) {
        let mut q = db.prepare("SELECT id,parameters FROM named_configs WHERE plugin_id=?1 AND action_id=?2 AND parameters IS NOT NULL")?;
        let rows = q
            .query_map(params![m.plugin_id, a.action_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, raw) in rows {
            let sensitive =
                serde_json::from_str(&raw).map_or(true, |v| a.input.contains_sensitive_value(&v));
            if sensitive {
                db.execute(
                    "UPDATE named_configs SET parameters=NULL,sealed=?2 WHERE id=?1",
                    params![id, crate::private_data::seal(raw.as_bytes())?],
                )?;
            }
        }
    }
    Ok(())
}

impl Catalog {
    pub(crate) fn rename_config(&self, target: &TargetId, name: &str) -> CatalogResult<()> {
        let name = config_name(name)?;
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        upgrade::require_idle(&tx, &target.plugin)?;
        let config = target
            .config
            .as_deref()
            .ok_or(lesportal_ui::zh!("config.selectConfig"))?;
        let count = if config == LEGACY_CONFIG {
            tx.execute(
                "UPDATE action_configs SET display_name=?3 WHERE plugin_id=?1 AND action_id=?2",
                params![target.plugin, target.action, name],
            )?
        } else {
            tx.execute(
                "UPDATE named_configs SET name=?4 WHERE plugin_id=?1 AND action_id=?2 AND id=?3",
                params![target.plugin, target.action, config, name],
            )?
        };
        if count != 1 {
            return Err(lesportal_ui::zh!("config.unavailable").into());
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn favorites(&self) -> CatalogResult<BTreeSet<TargetId>> {
        let db = self.connection()?;
        let mut q = db.prepare("SELECT plugin_id,action_id,NULLIF(config_id,'') FROM favorites")?;
        Ok(q.query_map([], |r| {
            Ok(TargetId {
                plugin: r.get(0)?,
                action: r.get(1)?,
                config: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn favorite(&self, target: &TargetId, enabled: bool) -> CatalogResult<()> {
        let db = self.connection()?;
        let sql = if enabled {
            "INSERT OR IGNORE INTO favorites(plugin_id,action_id,config_id) VALUES(?1,?2,?3)"
        } else {
            "DELETE FROM favorites WHERE plugin_id=?1 AND action_id=?2 AND config_id=?3"
        };
        db.execute(
            sql,
            params![
                target.plugin,
                target.action,
                target.config.as_deref().unwrap_or("")
            ],
        )?;
        Ok(())
    }

    /// 最近顺序来自已登记调用的单调 rowid。清除历史或永久删除插件同时撤下其首页统计。
    pub(crate) fn usage(&self) -> CatalogResult<sum_tree::TreeMap<TargetId, (u64, i64)>> {
        let db = self.connection()?;
        let mut q = db.prepare(
            "SELECT plugin_id,action_id,config_id,count(*),max(rowid) FROM task_history
          WHERE status <> '调度失败' GROUP BY plugin_id,action_id,config_id
          ORDER BY plugin_id,action_id,config_id",
        )?;
        let entries = q
            .query_map([], |r| {
                Ok((
                    TargetId {
                        plugin: r.get(0)?,
                        action: r.get(1)?,
                        config: r.get(2)?,
                    },
                    (r.get::<_, i64>(3)? as u64, r.get(4)?),
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(sum_tree::TreeMap::from_ordered_entries(entries))
    }
}
