use super::{Catalog, CatalogResult, RuntimePackage, package_files, upgrade};
use lesportal_protocol::{Manifest, PluginSetting};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::Value;
use std::{collections::BTreeMap, path::Path};

pub(super) fn migrate(db: &Connection) -> CatalogResult<()> {
    db.execute_batch("CREATE TABLE plugin_settings(
        plugin_id TEXT NOT NULL REFERENCES installations(plugin_id) ON DELETE CASCADE,
        setting_key TEXT NOT NULL, plain_json TEXT, sealed BLOB, trusted_hash TEXT, trusted_source TEXT,
        PRIMARY KEY(plugin_id,setting_key), CHECK((plain_json IS NULL) != (sealed IS NULL)));
        CREATE TABLE upgrade_settings(operation TEXT NOT NULL REFERENCES upgrade_operations(operation) ON DELETE CASCADE,
        setting_key TEXT NOT NULL,plain_json TEXT,sealed BLOB,trusted_hash TEXT,trusted_source TEXT,
        PRIMARY KEY(operation,setting_key));
        CREATE TABLE protected_action_inputs(plugin_id TEXT NOT NULL REFERENCES installations(plugin_id) ON DELETE CASCADE,
        operation TEXT NOT NULL,action_id TEXT NOT NULL,sealed BLOB NOT NULL,PRIMARY KEY(plugin_id,operation,action_id));
        CREATE TABLE runtime_choices(plugin_id TEXT NOT NULL REFERENCES installations(plugin_id) ON DELETE CASCADE,
        choice_key TEXT NOT NULL, choice_value TEXT NOT NULL, trusted_hash TEXT NOT NULL, PRIMARY KEY(plugin_id,choice_key));")?;
    let mut records = db.prepare(
        "SELECT manifest FROM installations UNION SELECT old_manifest FROM upgrade_operations",
    )?;
    let versions = records
        .query_map([], |r| r.get::<_, Vec<u8>>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for bytes in versions {
        if let Ok(m) = Manifest::parse(&bytes) {
            protect_history(db, &m)?;
        }
    }
    Ok(())
}

pub(super) fn protect_history(db: &Connection, m: &Manifest) -> CatalogResult<()> {
    if !m.settings.iter().any(|s| s.schema.has_sensitive_fields())
        && !m.actions.iter().any(|a| a.input.has_sensitive_fields())
    {
        return Ok(());
    }
    protect_action_inputs(db, m, "")?;
    let mut q = db.prepare("SELECT operation FROM upgrade_operations WHERE plugin_id=?1")?;
    let operations = q
        .query_map([&m.plugin_id], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for op in operations {
        protect_action_inputs(db, m, &op)?;
    }
    Ok(())
}

/// Previous catalog formats allowed saving complete JSON inputs. Retain any such affected
/// record encrypted for its owner, and leave only non-sensitive fields in ordinary snapshots.
fn protect_action_inputs(db: &Connection, m: &Manifest, operation: &str) -> CatalogResult<()> {
    let (select_settings, update_settings, setting_owner) = if operation.is_empty() {
        (
            "SELECT plain_json FROM plugin_settings WHERE plugin_id=?1 AND setting_key=?2 AND plain_json IS NOT NULL",
            "UPDATE plugin_settings SET plain_json=NULL,sealed=?3,trusted_source=NULL,trusted_hash=NULL WHERE plugin_id=?1 AND setting_key=?2",
            m.plugin_id.as_str(),
        )
    } else {
        (
            "SELECT plain_json FROM upgrade_settings WHERE operation=?1 AND setting_key=?2 AND plain_json IS NOT NULL",
            "UPDATE upgrade_settings SET plain_json=NULL,sealed=?3,trusted_source=NULL,trusted_hash=NULL WHERE operation=?1 AND setting_key=?2",
            operation,
        )
    };
    for f in m
        .settings
        .iter()
        .filter(|f| f.schema.has_sensitive_fields())
    {
        use rusqlite::OptionalExtension;
        let old: Option<String> = db
            .query_row(select_settings, params![setting_owner, f.key], |r| r.get(0))
            .optional()?;
        if let Some(plain) = old {
            db.execute(
                update_settings,
                params![
                    setting_owner,
                    f.key,
                    crate::private_data::seal(plain.as_bytes())?
                ],
            )?;
        }
    }
    if !m.actions.iter().any(|a| a.input.has_sensitive_fields()) {
        return Ok(());
    }
    let (select, update, owner) = if operation.is_empty() {
        (
            "SELECT action_id,parameters FROM action_configs WHERE plugin_id=?1",
            "UPDATE action_configs SET parameters=?3 WHERE plugin_id=?1 AND action_id=?2",
            m.plugin_id.as_str(),
        )
    } else {
        (
            "SELECT action_id,parameters FROM upgrade_configs WHERE operation=?1",
            "UPDATE upgrade_configs SET parameters=?3 WHERE operation=?1 AND action_id=?2",
            operation,
        )
    };
    let mut q = db.prepare(select)?;
    let rows = q
        .query_map([owner], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (action_id, plain) in rows {
        let Some(action) = m
            .actions
            .iter()
            .find(|a| a.action_id == action_id && a.input.has_sensitive_fields())
        else {
            continue;
        };
        let public = match serde_json::from_str::<Value>(&plain) {
            Ok(v) if !action.input.contains_sensitive_value(&v) => continue,
            Ok(v) => action
                .input
                .public_value(&v)
                .unwrap_or_else(|| serde_json::json!({})),
            Err(_) => serde_json::json!({}),
        };
        let public = serde_json::to_string(&public)?;
        if plain != public {
            db.execute(
                "INSERT OR REPLACE INTO protected_action_inputs VALUES(?1,?2,?3,?4)",
                params![
                    m.plugin_id,
                    operation,
                    action_id,
                    crate::private_data::seal(plain.as_bytes())?
                ],
            )?;
            db.execute(update, params![owner, action_id, public])?;
        }
    }
    Ok(())
}

// Only the public projection may reach LibraryState. Sealed values contribute
// their field names and availability, never the submitted plaintext.
type Settings = (BTreeMap<String, Value>, Vec<String>, Vec<String>);

pub(super) fn settings(db: &Connection, m: &Manifest) -> CatalogResult<Settings> {
    let mut values: BTreeMap<_, _> = m
        .settings
        .iter()
        .filter_map(|s| s.default.clone().map(|v| (s.key.clone(), v)))
        .collect();
    let mut unavailable = Vec::new();
    let mut saved_secrets = Vec::new();
    let mut query=db.prepare("SELECT setting_key,plain_json,sealed,(trusted_hash=i.content_hash AND trusted_source=i.source)
        FROM plugin_settings s JOIN installations i ON i.plugin_id=s.plugin_id WHERE s.plugin_id=?1 ORDER BY setting_key")?;
    let mut rows = query.query([&m.plugin_id])?;
    while let Some(row) = rows.next()? {
        let key: String = row.get(0)?;
        let Some(field) = m.settings.iter().find(|s| s.key == key) else {
            unavailable.push(format!("{key} · 当前版本未声明"));
            continue;
        };
        let sealed = row.get_ref(2)?;
        if !matches!(sealed, rusqlite::types::ValueRef::Null) {
            if field.schema.has_sensitive_fields()
                && row.get::<_, Option<bool>>(3)?.unwrap_or(false)
                && super::portable_account::readable(sealed)
            {
                saved_secrets.push(key);
            } else {
                unavailable.push(format!("{key} · 原加密值已保留，请在当前账户下重新填写"));
            }
        } else if !field.schema.has_sensitive_fields() {
            let raw: String = row.get(1)?;
            match serde_json::from_str::<Value>(&raw) {
                Ok(v) if field.schema.validate(&v).is_ok() => {
                    values.insert(key, v);
                }
                _ => unavailable.push(format!("{key} · 旧值与新类型不兼容")),
            }
        } else {
            unavailable.push(format!("{key} · 当前版本要求重新安全输入"));
        }
    }
    Ok((values, unavailable, saved_secrets))
}

impl Catalog {
    pub(crate) fn stage_install(&self, path: &Path) -> Result<package_files::StagedPackage, String> {
        package_files::stage(
            path,
            &self.packages,
            self.plugin_data.parent().ok_or("缺少数据根")?,
        )
        .map_err(|e| format!("检查插件包失败：{e}"))
    }

    pub(crate) fn save_setting(
        &self,
        id: &str,
        hash: &str,
        source: &str,
        key: &str,
        value: &Value,
    ) -> Result<Settings, String> {
        let run = || -> CatalogResult<Settings> {
            let mut db = self.connection()?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            upgrade::require_idle(&tx, id)?;
            let bytes:Vec<u8>=tx.query_row("SELECT manifest FROM installations WHERE plugin_id=?1 AND content_hash=?2 AND source=?3 AND state='installed'",params![id,hash,source],|r|r.get(0))?;
            let m = Manifest::parse(&bytes)?;
            if m.plugin_id != id {
                return Err("插件登记身份与 Manifest 不一致".into());
            }
            let field = m
                .settings
                .iter()
                .find(|f| f.key == key)
                .ok_or("当前版本未声明此设置")?;
            let (raw, cipher) = encode_setting(field, value)?;
            tx.execute("INSERT INTO plugin_settings(plugin_id,setting_key,plain_json,sealed,trusted_hash,trusted_source) VALUES (?1,?2,?3,?4,?5,?6)
                ON CONFLICT(plugin_id,setting_key) DO UPDATE SET plain_json=excluded.plain_json,sealed=excluded.sealed,trusted_hash=excluded.trusted_hash,trusted_source=excluded.trusted_source",
                params![id,key,raw,cipher,hash,source])?;
            let current = settings(&tx, &m)?;
            tx.commit()?;
            Ok(current)
        };
        run().map_err(|e| format!("保存插件设置失败：{e}"))
    }
    pub(crate) fn runtime_choices(&self) -> Result<Vec<(String, String, String)>, String> {
        let run = || -> CatalogResult<_> {
            let db = self.connection()?;
            // 后台开关和用户指定的更新仓库跨版本保留，卸载时随运行偏好清除。
            let mut q = db.prepare(
                "SELECT r.plugin_id,choice_key,choice_value FROM runtime_choices r
                 JOIN installations i USING(plugin_id) WHERE i.state='installed'
                 AND (r.choice_key IN ('background','updateSource') OR r.trusted_hash=i.content_hash)",
            )?;
            Ok(q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<Result<Vec<_>, _>>()?)
        };
        run().map_err(|e| e.to_string())
    }

    pub(crate) fn set_update_override(
        &self,
        id: &str,
        hash: &str,
        source: &str,
        url: &str,
    ) -> CatalogResult<()> {
        if !url.is_empty() && lesportal_protocol::github_repository(url).is_none() {
            return Err("请填写有效的 GitHub 仓库地址。".into());
        }
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        upgrade::require_idle(&tx, id)?;
        if !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM installations
              WHERE plugin_id=?1 AND content_hash=?2 AND source=?3 AND state='installed')",
            params![id, hash, source],
            |row| row.get::<_, bool>(0),
        )? {
            return Err("插件已变更，请重新打开更新源设置。".into());
        }
        if url.is_empty() {
            tx.execute(
                "DELETE FROM runtime_choices WHERE plugin_id=?1 AND choice_key='updateSource'",
                [id],
            )?;
        } else {
            tx.execute(
                "INSERT INTO runtime_choices(plugin_id,choice_key,choice_value,trusted_hash)
                 VALUES(?1,'updateSource',?2,?3) ON CONFLICT(plugin_id,choice_key) DO UPDATE SET
                 choice_value=excluded.choice_value,trusted_hash=excluded.trusted_hash",
                params![id, url, hash],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn set_runtime_choice(
        &self,
        id: &str,
        key: &str,
        value: &str,
    ) -> Result<(), String> {
        self.set_runtime_choice_with_timeout(id, key, value, std::time::Duration::from_secs(3))
            .map_err(|e| e.to_string())
    }

    pub(crate) fn set_runtime_choice_with_timeout(
        &self,
        id: &str,
        key: &str,
        value: &str,
        timeout: std::time::Duration,
    ) -> CatalogResult<()> {
        let mut db = self.connection_with_timeout(timeout)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        upgrade::require_idle(&tx, id)?;
        if !(key == "background" || key == "recoveryPaused" || key.starts_with("concurrency/"))
            || key.len() > 180
            || value.len() > 64
        {
            return Err("未知运行设置".into());
        }
        if tx.execute("INSERT INTO runtime_choices SELECT plugin_id,?2,?3,content_hash FROM installations WHERE plugin_id=?1 AND state='installed'
                ON CONFLICT(plugin_id,choice_key) DO UPDATE SET choice_value=excluded.choice_value,trusted_hash=excluded.trusted_hash",params![id,key,value])?!=1{return Err("插件未安装或正在卸载".into());}
        tx.commit()?;
        Ok(())
    }
}

fn encode_setting(
    f: &PluginSetting,
    v: &Value,
) -> CatalogResult<(Option<String>, Option<Vec<u8>>)> {
    f.schema.validate(v)?;
    let json = serde_json::to_string(v)?;
    if json.len() > 8192 {
        return Err("设置值超过 8 KiB".into());
    }
    if f.schema.has_sensitive_fields() {
        Ok((None, Some(crate::private_data::seal(json.as_bytes())?)))
    } else {
        Ok((Some(json), None))
    }
}

pub(super) fn attach_settings(
    db: &Connection,
    runtime: &mut RuntimePackage,
    hash: &str,
    source: &str,
    secrets: bool,
) -> CatalogResult<()> {
    let m = &runtime.manifest;
    runtime.settings_json = serde_json::to_string(&settings(db, m)?.0)?;
    if secrets
        && m.requested_permissions
            .iter()
            .any(|p| p == "settings.secret.read")
    {
        let mut q=db.prepare("SELECT setting_key,sealed FROM plugin_settings WHERE plugin_id=?1 AND sealed IS NOT NULL AND trusted_hash=?2 AND trusted_source=?3")?;
        let mut rows = q.query(params![m.plugin_id, hash, source])?;
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            if m.settings
                .iter()
                .any(|f| f.key == key && f.schema.has_sensitive_fields())
                && let Ok(blob) = row.get_ref(1)?.as_blob()
            {
                runtime.sealed_settings.insert(key, blob.to_vec());
            }
        }
    }
    Ok(())
}

impl RuntimePackage {
    /// Called after the session has checked the authenticated caller, negotiated permission,
    /// and publication state. A portable copy on another account can continue without this key.
    pub(crate) fn read_secret(&self, key: &str) -> Option<Value> {
        let field = self
            .manifest
            .settings
            .iter()
            .find(|f| f.key == key && f.schema.has_sensitive_fields())?;
        let clear = crate::private_data::open(self.sealed_settings.get(key)?).ok()?;
        let value: Value = serde_json::from_slice(&clear).ok()?;
        field.schema.validate(&value).ok()?;
        Some(value)
    }
}
