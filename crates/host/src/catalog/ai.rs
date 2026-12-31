use super::{Catalog, CatalogResult, InstalledPackage};
use lesportal_protocol::AI_CAPABILITY;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::collections::BTreeMap;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct AiPluginIdentity {
    pub hash: String,
    pub source: String,
}

impl From<&InstalledPackage> for AiPluginIdentity {
    fn from(package: &InstalledPackage) -> Self {
        Self {
            hash: package.content_hash.clone(),
            source: package.source.clone(),
        }
    }
}

#[derive(Clone)]
pub(crate) struct AiConnection {
    pub id: String,
    pub revision: i64,
    pub name: String,
    pub endpoint: String,
    pub model: String,
    pub is_default: bool,
    pub has_key: bool,
    pub key_ready: bool,
}

#[derive(Clone, Default)]
pub(crate) struct AiSettings {
    pub enabled: bool,
    pub confirm: bool,
    pub connections: Vec<AiConnection>,
    pub background: BTreeMap<String, (String, String)>,
    pub recent_failure: Option<String>,
}

impl AiSettings {
    pub fn default_connection(&self) -> Option<&AiConnection> {
        self.connections.iter().find(|c| c.is_default)
    }

    pub fn background_allowed(&self, plugin: &InstalledPackage) -> bool {
        self.background
            .get(&plugin.manifest.plugin_id)
            .is_some_and(|(hash, source)| hash == &plugin.content_hash && source == &plugin.source)
    }
}

pub(crate) struct AiEdit {
    pub existing: Option<(String, i64)>,
    pub name: String,
    pub endpoint: String,
    pub model: String,
    pub key: String,
    pub clear_key: bool,
}

impl AiEdit {
    pub(crate) fn valid_name(&self) -> bool {
        text_field(self.name.trim(), 256)
    }

    pub(crate) fn valid_model(&self) -> bool {
        let model = self.model.trim();
        model.len() <= 512 && !model.chars().any(char::is_control)
    }

    pub(crate) fn valid_endpoint(&self) -> bool {
        endpoint(&self.endpoint).is_ok()
    }

    pub(crate) fn valid_key(&self) -> bool {
        self.clear_key || (self.key.len() <= 8192 && self.key.bytes().all(|c| c.is_ascii_graphic()))
    }
}

pub(super) fn migrate(db: &Connection) -> CatalogResult<()> {
    db.execute_batch("CREATE TABLE ai_connections(
        id TEXT PRIMARY KEY NOT NULL, revision INTEGER NOT NULL DEFAULT 1,
        name TEXT NOT NULL,endpoint TEXT NOT NULL,model TEXT NOT NULL,
        is_default INTEGER NOT NULL DEFAULT 0 CHECK(is_default IN (0,1)),
        credential BLOB, credential_endpoint TEXT, provider_hash TEXT, provider_source TEXT);
        CREATE UNIQUE INDEX ai_default ON ai_connections(is_default) WHERE is_default=1;
        CREATE TABLE ai_setup_failures(
            request_id TEXT NOT NULL, step TEXT NOT NULL, code TEXT NOT NULL, system_code INTEGER,
            stamp INTEGER NOT NULL DEFAULT (unixepoch()));
        CREATE TABLE ai_background(plugin_id TEXT PRIMARY KEY NOT NULL
            REFERENCES installations(plugin_id) ON DELETE CASCADE,hash TEXT NOT NULL,source TEXT NOT NULL);
        CREATE TRIGGER ai_revoke_after_replace AFTER UPDATE OF content_hash,source,state ON installations
        WHEN OLD.content_hash!=NEW.content_hash OR OLD.source!=NEW.source OR NEW.state!='installed'
        BEGIN
            DELETE FROM ai_background WHERE plugin_id=OLD.plugin_id;
            UPDATE ai_connections SET provider_hash=NULL,provider_source=NULL,revision=revision+1
                WHERE OLD.plugin_id='lesportal.ai.provider' AND provider_hash IS NOT NULL;
        END;
        CREATE TRIGGER ai_forget_provider BEFORE DELETE ON installations WHEN OLD.plugin_id='lesportal.ai.provider'
        BEGIN
            UPDATE ai_connections SET provider_hash=NULL,provider_source=NULL,revision=revision+1
                WHERE provider_hash IS NOT NULL;
        END;
        PRAGMA user_version=12;")?;
    Ok(())
}

pub(crate) const AI_SERVICE: &str = "host.ai";

// Detach AI receipts before removing the old installation. A NULL owner marks
// a Host task. Tasks with plugin owners still cascade on plugin uninstall.
pub(super) fn migrate_service(db: &Connection) -> CatalogResult<()> {
    db.execute_batch(
        "CREATE TABLE ai_service(
            singleton INTEGER PRIMARY KEY CHECK(singleton=1),
            enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
            confirm INTEGER NOT NULL CHECK(confirm IN (0,1)));
         INSERT INTO ai_service
            SELECT 1, EXISTS(SELECT 1 FROM installations i LEFT JOIN activity_preferences p USING(plugin_id)
                WHERE i.plugin_id='lesportal.ai.provider' AND i.enabled AND i.state='installed'
                AND p.risk_override IS NOT 'deny'),
                EXISTS(SELECT 1 FROM activity_preferences
                    WHERE plugin_id='lesportal.ai.provider' AND risk_override='confirm');
         DROP TRIGGER ai_forget_provider;
         DROP TRIGGER ai_revoke_after_replace;
         CREATE TRIGGER ai_revoke_after_replace AFTER UPDATE OF content_hash,source,state ON installations
            WHEN OLD.content_hash!=NEW.content_hash OR OLD.source!=NEW.source OR NEW.state!='installed'
            BEGIN DELETE FROM ai_background WHERE plugin_id=OLD.plugin_id; END;
         ALTER TABLE ai_connections DROP COLUMN provider_hash;
         ALTER TABLE ai_connections DROP COLUMN provider_source;
         ALTER TABLE task_history ALTER COLUMN plugin_id DROP NOT NULL;
         ALTER TABLE diagnostic_events ALTER COLUMN plugin_id DROP NOT NULL;
         UPDATE task_history SET plugin_id=NULL,action_id=replace(action_id,'ai.provider.','ai.')
            WHERE plugin_id='lesportal.ai.provider';
         UPDATE diagnostic_events SET plugin_id=NULL WHERE plugin_id='lesportal.ai.provider';
         DELETE FROM action_configs WHERE plugin_id='lesportal.ai.provider';
         DELETE FROM uninstall_processes WHERE plugin_id='lesportal.ai.provider';
         DELETE FROM installations WHERE plugin_id='lesportal.ai.provider';
         PRAGMA user_version=17;",
    )?;
    Ok(())
}

pub(crate) fn endpoint(value: &str) -> CatalogResult<String> {
    let value = value.trim();
    let error = lesportal_ui::zh!("host.ai.endpointInvalid");
    if value.len() > 2048
        || value.contains(['\\', '?', '#'])
        || value.chars().any(char::is_control)
        || !value
            .get(..8)
            .is_some_and(|v| v.eq_ignore_ascii_case("https://"))
        || value[8..]
            .split('/')
            .next()
            .is_none_or(|v| v.is_empty() || v.contains('@'))
    {
        return Err(error.into());
    }
    let url = url::Url::parse(value).map_err(|_| error)?;
    if url.scheme() != "https"
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(error.into());
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

fn text_field(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

impl Catalog {
    pub fn ai_settings(&self) -> CatalogResult<AiSettings> {
        let db = self.connection()?;
        let (enabled, confirm) = db.query_row(
            "SELECT enabled,confirm FROM ai_service WHERE singleton=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let mut query = db.prepare(
            "SELECT id,revision,name,endpoint,model,is_default,credential,
               credential_endpoint FROM ai_connections ORDER BY name COLLATE NOCASE,id",
        )?;
        let connections = query
            .query_map([], |r| {
                let endpoint: String = r.get(3)?;
                let credential = r.get_ref(6)?;
                let has_key = !matches!(credential, rusqlite::types::ValueRef::Null);
                let bound: Option<String> = r.get(7)?;
                let key_ready = bound.as_deref() == Some(&endpoint)
                    && super::portable_account::readable(credential);
                Ok(AiConnection {
                    id: r.get(0)?,
                    revision: r.get(1)?,
                    name: r.get(2)?,
                    endpoint,
                    model: r.get(4)?,
                    is_default: r.get(5)?,
                    has_key,
                    key_ready,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut query = db.prepare("SELECT plugin_id,hash,source FROM ai_background")?;
        let background = query
            .query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(AiSettings {
            enabled,
            confirm,
            connections,
            background,
            recent_failure: db.query_row("SELECT strftime('%Y-%m-%d %H:%M', stamp,'unixepoch','localtime'),
                request_id,step,code,system_code FROM ai_setup_failures ORDER BY rowid DESC LIMIT 1",[],|r| {
                    let system=r.get::<_,Option<i32>>(4)?.map(|c|format!(lesportal_ui::zh!("host.ai.systemCode"),c=c)).unwrap_or_default();
                    Ok(format!("{} · {} · {}{} · {}",r.get::<_,String>(0)?,r.get::<_,String>(2)?,
                        r.get::<_,String>(3)?,system,r.get::<_,String>(1)?))
                }).optional()?,
        })
    }

    pub fn ai_setup_failure(
        &self,
        request: &str,
        step: &str,
        code: &str,
        system: Option<i32>,
    ) -> CatalogResult<()> {
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO ai_setup_failures(request_id,step,code,system_code) VALUES(?1,?2,?3,?4)",
            params![request, step, code, system],
        )?;
        tx.execute(
            "DELETE FROM ai_setup_failures WHERE rowid NOT IN
            (SELECT rowid FROM ai_setup_failures ORDER BY rowid DESC LIMIT 50)",
            [],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn save_ai_connection(&self, edit: AiEdit) -> CatalogResult<()> {
        let name = edit.name.trim();
        let model = edit.model.trim();
        if !edit.valid_name() || !edit.valid_model() {
            return Err(lesportal_ui::zh!("host.ai.invalidDraft").into());
        }
        let endpoint = endpoint(&edit.endpoint)?;
        let key_valid = edit.valid_key();
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (id, old_endpoint) = if let Some((id, revision)) = edit.existing {
            let old: String = tx
                .query_row(
                    "SELECT endpoint FROM ai_connections WHERE id=?1 AND revision=?2",
                    params![id, revision],
                    |r| r.get(0),
                )
                .optional()?
                .ok_or(lesportal_ui::zh!("host.ai.staleEdit"))?;
            tx.execute("UPDATE ai_connections SET name=?2,endpoint=?3,model=?4,revision=revision+1 WHERE id=?1",
                params![id,name,endpoint,model])?;
            (id, Some(old))
        } else {
            let id = uuid::Uuid::new_v4().to_string();
            tx.execute(
                "INSERT INTO ai_connections(id,name,endpoint,model) VALUES(?1,?2,?3,?4)",
                params![id, name, endpoint, model],
            )?;
            (id, None)
        };
        if !edit.clear_key && !edit.key.is_empty() {
            if !key_valid {
                return Err(lesportal_ui::zh!("host.ai.invalidKey").into());
            }
            let bytes = crate::private_data::seal(edit.key.as_bytes())?;
            tx.execute(
                "UPDATE ai_connections SET credential=?2,credential_endpoint=?3
                WHERE id=?1",
                params![id, bytes, endpoint],
            )?;
        } else if edit.clear_key
            || (old_endpoint.as_ref().is_some_and(|old| old != &endpoint)
                && tx.query_row(
                    "SELECT credential FROM ai_connections WHERE id=?1",
                    [&id],
                    |row| Ok(super::portable_account::readable(row.get_ref(0)?)),
                )?)
        {
            // Preserve a foreign user's ciphertext on unrelated edits. It
            // stays bound to its original endpoint and cannot be forwarded.
            tx.execute(
                "UPDATE ai_connections SET credential=NULL,credential_endpoint=NULL WHERE id=?1",
                [&id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn select_ai_default(&self, id: &str, rev: i64) -> CatalogResult<()> {
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE ai_connections SET is_default=0 WHERE is_default=1",
            [],
        )?;
        if tx.execute(
            "UPDATE ai_connections SET is_default=1 WHERE id=?1 AND revision=?2",
            params![id, rev],
        )? != 1
        {
            return Err(lesportal_ui::zh!("host.ai.staleSelection").into());
        }
        tx.commit()?;
        Ok(())
    }

    pub fn set_ai_service(
        &self,
        enabled: Option<bool>,
        confirm: Option<bool>,
    ) -> CatalogResult<()> {
        self.connection()?.execute(
            "UPDATE ai_service SET enabled=coalesce(?1,enabled),confirm=coalesce(?2,confirm) WHERE singleton=1",
            params![enabled,confirm],
        )?;
        Ok(())
    }

    pub fn delete_ai_connection(&self, id: &str, rev: i64) -> CatalogResult<()> {
        if self.connection()?.execute(
            "DELETE FROM ai_connections WHERE id=?1 AND revision=?2",
            params![id, rev],
        )? != 1
        {
            return Err(lesportal_ui::zh!("host.ai.staleDelete").into());
        }
        Ok(())
    }

    pub fn ai_sealed_key(&self, id: &str, revision: i64, endpoint: &str) -> CatalogResult<Vec<u8>> {
        self.connection()?
            .query_row(
                "SELECT credential FROM ai_connections
            WHERE id=?1 AND revision=?2 AND credential IS NOT NULL AND endpoint=?3
            AND credential_endpoint=?3 AND (SELECT enabled FROM ai_service WHERE singleton=1)",
                params![id, revision, endpoint],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| lesportal_ui::zh!("host.ai.reenterKey").into())
    }

    pub fn set_ai_background(
        &self,
        plugin: &str,
        identity: &AiPluginIdentity,
        allow: bool,
    ) -> CatalogResult<()> {
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let record = super::installed(&tx, plugin)?;
        if identity != &AiPluginIdentity::from(&record) {
            return Err(lesportal_ui::zh!("host.ai.pluginChanged").into());
        }
        if allow {
            if !record.enabled
                || record.pending_uninstall.is_some()
                || !record
                    .manifest
                    .requested_permissions
                    .iter()
                    .any(|p| p == AI_CAPABILITY)
                || !record
                    .manifest
                    .roles
                    .iter()
                    .any(|r| r == "backgroundServices")
            {
                return Err(lesportal_ui::zh!("host.ai.noBackgroundCapability").into());
            }
            tx.execute(
                "INSERT OR REPLACE INTO ai_background(plugin_id,hash,source) VALUES(?1,?2,?3)",
                params![plugin, identity.hash, identity.source],
            )?;
        } else {
            tx.execute("DELETE FROM ai_background WHERE plugin_id=?1", [plugin])?;
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switch_and_delete_default_without_forwarding_old_key() -> CatalogResult<()> {
        let root = tempfile::tempdir()?;
        let catalog = Catalog::open(root.path())?;
        let connection = |name: &str, endpoint: &str, key: &str| AiEdit {
            existing: None,
            name: name.into(),
            endpoint: endpoint.into(),
            model: "fixture".into(),
            key: key.into(),
            clear_key: false,
        };
        catalog.save_ai_connection(connection("A", "https://first.example/v1", "synthetic"))?;
        catalog.save_ai_connection(connection("B", "https://second.example", ""))?;
        let profiles = catalog.ai_settings()?.connections;
        let a = &profiles[0];
        let b = &profiles[1];
        assert!(a.has_key);
        catalog.select_ai_default(&a.id, a.revision)?;
        catalog.select_ai_default(&b.id, b.revision)?;
        assert_eq!(
            catalog.ai_settings()?.default_connection().unwrap().id,
            b.id
        );
        let mut edit = connection("A", "https://other.example/v1", "");
        edit.existing = Some((a.id.clone(), a.revision));
        catalog.save_ai_connection(edit)?;
        assert!(!catalog.ai_settings()?.connections[0].has_key);
        catalog.delete_ai_connection(&b.id, b.revision)?;
        assert!(catalog.ai_settings()?.default_connection().is_none());
        Ok(())
    }
}
