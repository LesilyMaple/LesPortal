//! SQLite 管理安装、授权和卸载保留的配置，磁盘上的目录不会自动成为插件。
pub(crate) mod activity;
pub(crate) mod ai;
mod archive;
pub(crate) mod cloud;
pub(crate) use archive::extract_host;
pub(crate) mod debug_updates;
mod entrypoints;
pub(crate) mod icons;
pub(crate) use entrypoints::EntrypointPreferences;
mod panel;
#[cfg(test)]
mod panel_tests;
pub(crate) mod presentation;
pub(crate) mod wheel;
#[cfg(test)]
mod wheel_tests;
pub(crate) use panel::{LEGACY_CONFIG, NamedConfig, TargetId};
mod script_catalog;
pub(crate) use script_catalog::{ScriptCatalogCommit, ScriptIconEdits, script_chord};
mod governance;
mod official;
mod package_files;
pub(crate) mod portable;
mod portable_account;
mod portable_clipboard;
pub(crate) use package_files::StagedPackage;
mod process_identity;
mod recording_tool;
mod snapshot;
pub(crate) use snapshot::copy_profile_tree;
mod translation_actions;
mod translation_sources;
mod upgrade;

pub(crate) use process_identity::ProcessIdentity;
pub(crate) use upgrade::UpgradePreview;

use std::collections::BTreeMap;
use std::error::Error;
use std::fs::{self, File};
use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use lesportal_protocol::Manifest;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::Value;

use crate::plugin_process::host_log;

pub(crate) type CatalogResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

pub(crate) fn update_lock(platform: &Path) -> CatalogResult<File> {
    package_files::lock_library(&platform.join("host.lock"))
}

pub(crate) fn update_file(path: &Path) -> CatalogResult<File> {
    package_files::file_handle(path)
}

pub(crate) fn profile_directory(path: &Path) -> CatalogResult<File> {
    package_files::directory_handle(path)
}

// SQLite may reopen a sidecar during a later transaction on a cached connection.
fn validate_database_paths(database: &Path, require_existing: bool) -> CatalogResult<()> {
    for ext in ["", "-journal", "-wal", "-shm"] {
        let mut name = database.as_os_str().to_owned();
        name.push(ext);
        match fs::symlink_metadata(Path::new(&name)) {
            Ok(meta) if !meta.is_file() || meta.file_attributes() & 0x400 != 0 => {
                return Err("平台数据库或日志路径不是普通文件".into());
            }
            Err(e)
                if e.kind() != io::ErrorKind::NotFound || (require_existing && ext.is_empty()) =>
            {
                return Err(e.into());
            }
            _ => {}
        }
    }
    Ok(())
}

// Inspect the selected library without creating tables, changing its schema,
// reconciling upgrades or running plugins in an unconfirmed directory.
pub(crate) fn inspect_profile(root: &Path, check_copy: bool) -> CatalogResult<()> {
    let path = root.join("Data/Platform/platform.sqlite");
    validate_database_paths(&path, true)?;
    let db = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.execute_batch("PRAGMA trusted_schema=OFF")?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if !(1..=17).contains(&version)
        || !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='installations')",
            [],
            |row| row.get::<_, bool>(0),
        )?
    {
        return Err("请选择包含兼容 LesPortal 数据库的目录".into());
    }
    db.prepare("SELECT plugin_id, content_hash, manifest, source, enabled FROM installations")?;
    if check_copy {
        let status: String = db.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
        if status != "ok" {
            return Err("数据库完整性检查未通过，保留原目录".into());
        }
        if version >= 4
            && db.query_row(
                "SELECT EXISTS(SELECT 1 FROM upgrade_operations
                 WHERE phase NOT IN ('committed','rolled_back'))",
                [],
                |row| row.get::<_, bool>(0),
            )?
        {
            return Err("资料库有未完成的插件升级，请先在原目录完成恢复".into());
        }
    }
    // A credential belongs to one field, not the whole library. Keep the
    // encrypted bytes intact and check availability when loading that field.
    Ok(())
}

// Older signed catalogs and local update inboxes can still contain retired ZIPs.
pub(crate) fn retired_plugin(id: &str) -> Option<&'static str> {
    match id {
        "lesportal.ai.provider" => Some("AI 服务已内置，请到「平台设置 → AI 服务」中配置。"),
        "org.lesportal.browser" => Some("浏览器操作已停止提供，请在「脚本动作」中使用「发送快捷键」。"),
        _ => None,
    }
}

pub(crate) fn storage_busy(error: &(dyn Error + 'static)) -> bool {
    error.downcast_ref::<rusqlite::Error>().is_some_and(|e| {
        matches!(
            e.sqlite_error_code(),
            Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
        )
    })
}

#[derive(Clone)]
pub(crate) struct Catalog {
    database: PathBuf,
    connection_timeout: Duration,
    pub(crate) debug_profile: bool,
    pub(crate) portable_notice: Option<String>,
    packages: PathBuf,
    plugin_data: PathBuf,
    activity_revisions: Arc<activity::ActivityRevisions>,
    _guards: Arc<Vec<File>>,
}

#[derive(Clone)]
pub(crate) struct InstalledPackage {
    pub manifest: Manifest,
    pub source: String,
    pub content_hash: String,
    pub enabled: bool,
    pub configs: BTreeMap<String, Value>,
    pub named_configs: Arc<Vec<NamedConfig>>,
    pub unavailable_configs: BTreeMap<String, UnavailableConfig>,
    pub settings: BTreeMap<String, Value>,
    pub unavailable_settings: Vec<String>,
    pub saved_secrets: Vec<String>,
    /// 若上次卸载未收尾，保留用户当时对重要数据的选择，供同范围重试。
    pub pending_uninstall: Option<bool>,
}

pub(crate) fn action_contract(
    action: &lesportal_protocol::ActionDefinition,
    hash: &str,
    source: &str,
) -> String {
    format!("{}@{}@{}", action.contract_version, hash, source)
}

pub(crate) const CLIPBOARD_PLUGIN: &str = "org.lesportal.clipboard";

impl InstalledPackage {
    pub(crate) fn supports_clipboard_settings(&self) -> bool {
        self.manifest.plugin_id == CLIPBOARD_PLUGIN
            && self
                .manifest
                .required_features
                .iter()
                .any(|f| f == lesportal_protocol::clipboard::FEATURE)
            && semver::Version::parse(&self.manifest.version)
                .is_ok_and(|v| v.pre.is_empty() && v >= semver::Version::new(1, 0, 12))
    }

    pub(crate) fn action_contract(&self, id: &str) -> Option<String> {
        self.manifest
            .actions
            .iter()
            .find(|a| a.action_id == id)
            .map(|a| action_contract(a, &self.content_hash, &self.source))
    }
}

#[derive(Clone)]
pub(crate) struct UnavailableConfig {
    pub parameters: String,
    pub reason: String,
}

pub(crate) struct RuntimePackage {
    pub settings_json: String,
    sealed_settings: BTreeMap<String, Vec<u8>>,
    pub executable: PathBuf,
    pub manifest: Manifest,
    pub standard_data: PathBuf,
    pub history: Option<PathBuf>,
    pub cache: PathBuf,
    pub temporary: PathBuf,
    entry_check: Option<package_files::EntryCheck>,
    _guards: Vec<File>,
}

#[cfg(test)]
impl RuntimePackage {
    pub(crate) fn test_package(manifest: Manifest, directory: &Path) -> Self {
        Self {
            manifest,
            settings_json: "{}".into(),
            sealed_settings: BTreeMap::new(),
            executable: directory.join("fixture.exe"),
            standard_data: directory.to_owned(),
            history: None,
            cache: directory.to_owned(),
            temporary: directory.to_owned(),
            entry_check: None,
            _guards: Vec::new(),
        }
    }
}

// Pin the new profile before canonicalization, theme loading or diagnostics.
// The worker separately holds its catalog handles for the lifetime of SQLite.
pub(crate) fn pin_installed_profile(root: &Path) -> io::Result<[File; 3]> {
    let prepare = || -> CatalogResult<[File; 3]> {
        let parent = root.parent().ok_or("缺少本地应用数据目录")?;
        package_files::local_directory(parent)?;
        let data = root.join("Data");
        Ok([
            package_files::ensure_directory(root)?,
            package_files::ensure_directory(&data)?,
            package_files::ensure_directory(&data.join("Platform"))?,
        ])
    };
    prepare().map_err(|e| io::Error::other(format!("无法打开数据目录：{e}")))
}

impl Catalog {
    pub(crate) fn open_debug(root: &Path) -> Result<Self, String> {
        let _directory = package_files::ensure_directory(root)
            .map_err(|e| format!("打开开发便携目录失败：{e}"))?;
        let mut catalog =
            Self::open_inner(root, false).map_err(|e| format!("打开插件数据目录失败：{e}"))?;
        catalog.debug_profile = true;
        Ok(catalog)
    }

    pub(crate) fn open(root: &Path) -> Result<Self, String> {
        let result = Self::open_inner(root, true).and_then(|mut catalog| {
            if crate::installation::switchable()
                && crate::installation::current()?.profile.as_path() == root
            {
                package_files::ensure_directory(&root.join("Updates"))?;
                catalog.prepare_portable()?;
            }
            crate::installation::profile_ready(root)?;
            Ok(catalog)
        });
        result.map_err(|e| format!("打开插件数据目录失败：{e}"))
    }

    fn open_inner(root: &Path, release: bool) -> CatalogResult<Self> {
        let root = package_files::local_directory(root)?;
        let mut guards = vec![package_files::directory_handle(&root)?];
        let data = root.join("Data");
        let platform = data.join("Platform");
        let plugin_data = data.join("Plugins");
        let packages = root.join("Plugins");
        for path in [&data, &platform, &packages, &plugin_data] {
            guards.push(package_files::ensure_directory(path)?);
        }
        guards.push(package_files::lock_library(&platform.join("host.lock"))?);
        let this = Self {
            database: platform.join("platform.sqlite"),
            connection_timeout: Duration::from_secs(3),
            debug_profile: false,
            portable_notice: None,
            packages,
            plugin_data,
            activity_revisions: Arc::default(),
            _guards: Arc::new(guards),
        };
        let mut db = this.connection()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let schema: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        match schema {
            0 => tx.execute_batch(
                "CREATE TABLE installations (
                    plugin_id TEXT PRIMARY KEY NOT NULL,
                    manifest BLOB NOT NULL,
                    content_hash TEXT NOT NULL,
                    source TEXT NOT NULL,
                    enabled INTEGER NOT NULL DEFAULT 0 CHECK(enabled IN (0, 1))
                );
                CREATE TABLE action_configs (
                    plugin_id TEXT NOT NULL REFERENCES installations(plugin_id),
                    action_id TEXT NOT NULL,
                    parameters TEXT NOT NULL,
                    PRIMARY KEY(plugin_id, action_id)
                );
                PRAGMA user_version = 1;",
            )?,
            1..=17 => {}
            other => return Err(format!("不支持的平台数据库版本 {other}").into()),
        }
        if schema < 2 {
            migrate_uninstall_schema(&tx)?;
        }
        if schema < 3 {
            tx.execute_batch(
                "CREATE TABLE uninstall_processes (
                    plugin_id TEXT PRIMARY KEY NOT NULL REFERENCES installations(plugin_id),
                    pid INTEGER NOT NULL CHECK(pid BETWEEN 1 AND 4294967295),
                    creation_time INTEGER NOT NULL CHECK(creation_time > 0)
                 );
                 PRAGMA user_version = 3;",
            )?;
        }
        if schema < 4 {
            upgrade::migrate(&tx)?;
        }
        if schema < 5 {
            activity::migrate(&tx)?;
            governance::migrate(&tx)?;
            tx.execute_batch("PRAGMA user_version=5;")?;
        }
        if schema < 6 {
            panel::migrate(&tx)?;
            presentation::migrate(&tx)?;
            crate::desktop::migrate(&tx)?;
            tx.execute_batch("PRAGMA user_version=6;")?;
        }
        if schema < 7 {
            wheel::migrate(&tx)?;
        }
        if schema < 8 {
            tx.execute_batch(
                "ALTER TABLE task_history ADD COLUMN window_failed INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE task_history ADD COLUMN notification_failed INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE task_history ADD COLUMN force_runtime TEXT;
                 ALTER TABLE task_history ADD COLUMN force_generation INTEGER;
                 ALTER TABLE task_history ADD COLUMN force_pid INTEGER;
                 PRAGMA user_version=8;",
            )?;
        }
        if schema < 9 {
            tx.execute_batch(
                "ALTER TABLE task_history ADD COLUMN copy_failed INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE task_history ADD COLUMN origin_hash TEXT;
                 ALTER TABLE task_history ADD COLUMN origin_source TEXT;
                 ALTER TABLE task_history ADD COLUMN detail_expired INTEGER NOT NULL DEFAULT 0;
                 CREATE INDEX failed_feedback_time ON task_history(submitted)
                    WHERE window_failed OR notification_failed OR copy_failed;
                 CREATE INDEX failed_feedback_plugin_time ON task_history(plugin_id, submitted)
                    WHERE window_failed OR notification_failed OR copy_failed;
                 PRAGMA user_version=9;",
            )?;
        }
        if schema < 11 {
            activity::migrate_risk_defaults(&tx)?;
        }
        if schema < 12 {
            ai::migrate(&tx)?;
        }
        if schema < 13 {
            presentation::migrate_notification_default(&tx)?;
        }
        if schema < 14 {
            entrypoints::migrate(&tx)?;
        }
        if schema < 15 {
            wheel::migrate_scenes(&tx)?;
        }
        if schema < 16 {
            wheel::migrate_appearance(&tx)?;
        }
        if schema < 17 && !tx.table_exists(None, "ai_service")? {
            ai::migrate_service(&tx)?;
        }
        icons::initialize(&tx)?;
        official::initialize(&tx, release && schema == 0)?;
        translation_actions::reconcile_installed(&tx)?;
        tx.execute_batch(
            "CREATE INDEX IF NOT EXISTS task_history_time ON task_history(submitted)",
        )?;
        tx.commit()?;
        Ok(this)
    }

    pub(crate) fn platform_dir(&self) -> &Path {
        self.database
            .parent()
            .expect("catalog database has a platform directory")
    }

    pub(crate) fn without_busy_wait(&self) -> Self {
        Self {
            connection_timeout: Duration::ZERO,
            ..self.clone()
        }
    }

    pub(crate) fn connection(&self) -> CatalogResult<Connection> {
        self.connection_with_timeout(self.connection_timeout)
    }

    pub(crate) fn connection_with_timeout(&self, timeout: Duration) -> CatalogResult<Connection> {
        self.validate_database_paths(false)?;
        self.open_connection(timeout)
    }

    fn submission_connection<'a>(
        &self,
        cached: &'a mut Option<Connection>,
    ) -> CatalogResult<&'a mut Connection> {
        self.validate_database_paths(cached.is_some())?;
        if cached.is_none() {
            *cached = Some(self.open_connection(Duration::ZERO)?);
        }
        Ok(cached.as_mut().expect("submission connection opened"))
    }

    fn validate_database_paths(&self, require_existing: bool) -> CatalogResult<()> {
        validate_database_paths(&self.database, require_existing)
    }

    fn open_connection(&self, busy_timeout: Duration) -> CatalogResult<Connection> {
        let db = Connection::open(&self.database)?;
        db.busy_timeout(busy_timeout)?;
        db.execute_batch(
            "PRAGMA foreign_keys = ON; PRAGMA synchronous = FULL; PRAGMA secure_delete=ON;",
        )?;
        Ok(db)
    }

    pub(crate) fn list(&self) -> Result<Vec<InstalledPackage>, String> {
        self.list_inner(false)
            .map_err(|e| format!("读取已导入插件失败：{e}"))
    }

    pub(crate) fn list_retained(&self) -> Result<Vec<InstalledPackage>, String> {
        self.list_inner(true)
            .map_err(|e| format!("读取已卸载插件档案失败：{e}"))
    }

    fn list_inner(&self, retained: bool) -> CatalogResult<Vec<InstalledPackage>> {
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        let mut query = tx.prepare(
            "SELECT plugin_id FROM installations WHERE (state = 'retained') = ?1 ORDER BY plugin_id",
        )?;
        let mut rows = query.query([retained])?;
        let mut packages = Vec::new();
        while let Some(row) = rows.next()? {
            let plugin_id: String = match row.get(0) {
                Ok(id) => id,
                Err(error) => {
                    host_log(format_args!("event=catalog_record_invalid error={error}"));
                    continue;
                }
            };
            match installed(&tx, &plugin_id) {
                Ok(pkg) => packages.push(pkg),
                Err(e) => host_log(format_args!(
                    "event=catalog_record_invalid plugin_id={plugin_id:?} error={e}"
                )),
            }
        }
        Ok(packages)
    }

    pub(crate) fn install_staged(
        &self,
        staged: package_files::StagedPackage,
    ) -> CatalogResult<InstalledPackage> {
        self.import_staged(staged).map(|(package, _)| package)
    }

    // Only the transaction knows whether this was a new installation or
    // a repeat of an existing version whose enable choice must be preserved.
    pub(crate) fn import_staged(
        &self,
        staged: package_files::StagedPackage,
    ) -> CatalogResult<(InstalledPackage, bool)> {
        use crate::platform_log::import_step;
        let mut db = self.connection()?;
        import_step("install_db_open");
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        import_step("install_writer_ready");
        let (pkg, changed) = self.install_in_transaction(&tx, &staged)?;
        import_step("install_record_ready");
        if changed {
            // Once the user installs something, even a failed first launch must
            // no longer seed this library (including after a later uninstall).
            tx.execute("DELETE FROM official_setup WHERE phase='pending'", [])?;
            self.commit_feedback_change(&pkg.manifest.plugin_id, tx)?;
            import_step("install_committed");
        }
        Ok((pkg, changed))
    }

    fn install_in_transaction(
        &self,
        tx: &rusqlite::Transaction<'_>,
        staged: &StagedPackage,
    ) -> CatalogResult<(InstalledPackage, bool)> {
        let id = &staged.manifest.plugin_id;
        upgrade::require_idle(tx, id)?;
        let generation = data_generation(tx, id)?.unwrap_or_default();
        let existing: Option<(String, String)> = tx
            .query_row(
                "SELECT state, content_hash FROM installations WHERE plugin_id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((state, hash)) = existing {
            if state == "installed" {
                if staged.hash != hash {
                    return Err(format!("插件 {id} 已安装其他内容，请选择更高版本的插件包。").into());
                }
                // A repeated import cannot repair or silently bless a changed managed executable.
                package_files::verified(
                    &self.packages,
                    &self.plugin_data,
                    &staged.bytes,
                    &hash,
                    &generation,
                    generation.is_empty(),
                )?;
                return Ok((installed(tx, id)?, false));
            }
            if state != "retained" {
                return Err("请先完成上次卸载，再重新导入".into());
            }
            let previous = installed(tx, id)?;
            if previous.manifest.data_schema_version() != staged.manifest.data_schema_version() {
                return Err("标准数据版本不同，已保留原数据。请导入数据版本兼容的插件包。".into());
            }
            translation_actions::on_upgrade(tx, &previous.manifest, &staged.manifest)?;
        }
        let destination = self.packages.join(&staged.hash);
        crate::platform_log::import_step("placing_files");
        if !destination.try_exists()? {
            fs::rename(staged.dir.path(), &destination)?;
        }
        crate::platform_log::import_step("files_placed");
        // An orphan left by interruption is reusable only after the same full verification.
        let _snapshot = package_files::verified(
            &self.packages,
            &self.plugin_data,
            &staged.bytes,
            &staged.hash,
            &generation,
            generation.is_empty(),
        )?;
        crate::platform_log::import_step("installed_files_verified");
        tx.execute(
            "INSERT INTO installations(plugin_id, manifest, content_hash, source)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(plugin_id) DO UPDATE SET manifest = excluded.manifest,
                 content_hash = excluded.content_hash, source = excluded.source,
                 state = 'installed', enabled = 0 WHERE state = 'retained'",
            params![id, staged.bytes, staged.hash, staged.source],
        )?;
        governance::protect_history(tx, &staged.manifest)?;
        panel::protect_named_inputs(tx, &staged.manifest)?;
        Ok((installed(tx, id)?, true))
    }

    /// 在等待会话退出前撤销授权并持久记录用户选择。中断后只能按原选择继续。
    pub(crate) fn begin_uninstall(&self, id: &str, delete_data: bool) -> Result<(), String> {
        let prepare = || -> CatalogResult<()> {
            let state = removal_state(delete_data);
            let mut db = self.connection()?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            upgrade::require_idle(&tx, id)?;
            if tx.execute(
                "UPDATE installations SET state = ?2, enabled = 0
                 WHERE plugin_id = ?1 AND state IN ('installed', ?2)",
                params![id, state],
            )? != 1
            {
                return Err("插件未安装或上次确认的清理范围不同".into());
            }
            self.commit_feedback_change(id, tx)?;
            Ok(())
        };
        prepare().map_err(|e| format!("准备卸载失败：{e}"))
    }

    #[cfg(test)]
    pub(crate) fn uninstall(&self, id: &str, delete_data: bool) -> Result<(), String> {
        self.uninstall_with_timeout(id, delete_data, Duration::from_secs(3))
            .map_err(|e| format!("卸载未完成：{e}。排除问题后可按原选择重试。"))
    }

    /// 在发起强停前持久登记退出检查。重复确认同一实例不会改变清理范围或身份。
    pub(crate) fn guard_force_uninstall(
        &self,
        id: &str,
        delete_data: bool,
        identity: &ProcessIdentity,
    ) -> Result<(), String> {
        let record = || -> CatalogResult<()> {
            let db = self.connection()?;
            let changed = db.execute(
                "INSERT INTO uninstall_processes(plugin_id, pid, creation_time)
                 SELECT plugin_id, ?3, ?4 FROM installations
                 WHERE plugin_id = ?1 AND state = ?2 AND enabled = 0
                 ON CONFLICT(plugin_id) DO UPDATE SET pid = excluded.pid
                 WHERE uninstall_processes.pid = excluded.pid
                   AND uninstall_processes.creation_time = excluded.creation_time",
                params![
                    id,
                    removal_state(delete_data),
                    identity.pid,
                    identity.creation_time
                ],
            )?;
            if changed != 1 {
                return Err("卸载范围或待退出进程已改变".into());
            }
            Ok(())
        };
        record().map_err(|e| format!("记录强制停止的插件进程失败：{e}"))
    }

    pub(crate) fn uninstall_with_timeout(
        &self,
        id: &str,
        delete_data: bool,
        timeout: Duration,
    ) -> CatalogResult<()> {
        let mut db = self.connection_with_timeout(timeout)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let active = tx
            .query_row(
                "SELECT content_hash, manifest, source, data_generation FROM installations
             WHERE plugin_id = ?1 AND state = ?2 AND enabled = 0",
                params![id, removal_state(delete_data)],
                |r| upgrade::OwnedVersion::read(r, 0),
            )
            .optional()?
            .ok_or("缺少已确认的卸载记录")?;
        upgrade::require_idle(&tx, id)?;
        let guarded = tx
            .query_row(
                "SELECT pid, creation_time FROM uninstall_processes WHERE plugin_id = ?1",
                [id],
                |row| {
                    Ok(ProcessIdentity {
                        pid: row.get(0)?,
                        creation_time: row.get(1)?,
                    })
                },
            )
            .optional()?;
        if let Some(process) = guarded {
            match process.has_exited() {
                Ok(true) => {}
                Ok(false) => return Err(format!("原插件进程 PID {} 仍在运行", process.pid).into()),
                Err(error) => {
                    return Err(
                        format!("无法确认原插件进程 PID {} 已退出：{error}", process.pid).into(),
                    );
                }
            }
        }
        let versions = upgrade::uninstall_versions(&tx, id, active)?;
        package_files::uninstall(
            &self.packages,
            &self.plugin_data,
            id,
            &versions,
            delete_data,
        )?;
        tx.execute("DELETE FROM uninstall_processes WHERE plugin_id = ?1", [id])?;
        tx.execute("DELETE FROM runtime_choices WHERE plugin_id=?1", [id])?;
        if delete_data {
            tx.execute("DELETE FROM action_configs WHERE plugin_id = ?1", [id])?;
            tx.execute("DELETE FROM installations WHERE plugin_id = ?1", [id])?;
        } else {
            tx.execute(
                "UPDATE installations SET state = 'retained' WHERE plugin_id = ?1",
                [id],
            )?;
        }
        if delete_data {
            self.commit_history_clear(id, tx)?;
        } else {
            self.commit_feedback_change(id, tx)?;
        }
        Ok(())
    }

    pub(crate) fn set_enabled(&self, id: &str, enabled: bool) -> Result<(), String> {
        self.set_enabled_inner(id, enabled)
            .map_err(|e| format!("保存启用选择失败：{e}"))
    }

    fn set_enabled_inner(&self, id: &str, enabled: bool) -> CatalogResult<()> {
        use crate::platform_log::import_step;
        import_step("change_enabled");
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        import_step("enable_writer_ready");
        upgrade::require_idle(&tx, id)?;
        if enabled {
            self.pinned_record(&tx, id, false)?.verify_entrypoint()?;
            import_step("enable_verified");
        }
        if tx.execute(
            "UPDATE installations SET enabled = ?1 WHERE plugin_id = ?2 AND state = 'installed'",
            params![enabled, id],
        )? != 1
        {
            return Err("插件未安装或正在卸载".into());
        }
        tx.commit()?;
        import_step("enabled_state_committed");
        Ok(())
    }

    pub(crate) fn runtime(&self, id: &str) -> Result<RuntimePackage, String> {
        let mut package = self
            .prepare_session(id, Duration::from_secs(3))
            .map_err(|e| e.to_string())?;
        package
            .verify_entrypoint()
            .map_err(|e| format!("准备插件运行环境失败：{e}"))?;
        Ok(package)
    }

    // Keep the installed generation and its standard directory pinned while
    // the Host reads or atomically replaces a plugin-owned preference file.
    fn installed_standard_data(
        &self,
        db: &Connection,
        package: &InstalledPackage,
    ) -> CatalogResult<(PathBuf, Vec<File>)> {
        let id = &package.manifest.plugin_id;
        let generation: String = db
            .query_row(
                "SELECT data_generation FROM installations
                 WHERE plugin_id=?1 AND content_hash=?2 AND source=?3 AND state='installed'",
                params![id, package.content_hash, package.source],
                |r| r.get(0),
            )
            .optional()?
            .ok_or("插件已更换或正在卸载")?;
        let (data, mut guards) =
            package_files::generation_directory(&self.plugin_data, id, &generation, false)?;
        let standard = data.join("standard");
        guards.push(package_files::directory_handle(&standard)?);
        Ok((standard, guards))
    }

    pub(crate) fn prepare_session(
        &self,
        id: &str,
        timeout: Duration,
    ) -> CatalogResult<RuntimePackage> {
        self.pinned_record(&self.connection_with_timeout(timeout)?, id, true)
    }

    fn pinned_record(
        &self,
        db: &Connection,
        id: &str,
        require_enabled: bool,
    ) -> CatalogResult<RuntimePackage> {
        upgrade::require_idle(db, id)?;
        let (bytes, hash, enabled): (Vec<u8>, String, bool) = db
            .query_row(
                "SELECT manifest, content_hash, enabled FROM installations WHERE plugin_id = ?1 AND state = 'installed'",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .ok_or("找不到指定插件")?;
        if require_enabled && !enabled {
            return Err("插件未启用".into());
        }
        let generation = data_generation(db, id)?.ok_or("找不到插件数据代")?;
        let mut package = package_files::prepare(
            &self.packages,
            &self.plugin_data,
            &bytes,
            &hash,
            &generation,
            generation.is_empty(),
        )?;
        if package.manifest.plugin_id != id {
            return Err("插件登记身份与受管包不一致".into());
        }
        if let Some(reason) = package.manifest.platform_issue() {
            return Err(reason.into());
        }
        let source: String = db.query_row(
            "SELECT source FROM installations WHERE plugin_id=?1",
            [id],
            |r| r.get(0),
        )?;
        governance::attach_settings(db, &mut package, &hash, &source, require_enabled)?;
        Ok(package)
    }

    pub(crate) fn save_config(
        &self,
        id: &str,
        action_id: &str,
        contract: &str,
        value: &Value,
    ) -> Result<ActionConfigs, String> {
        self.store_config(id, action_id, contract, value, None)
            .map_err(|e| format!("保存动作配置失败：{e}"))
    }

    pub(crate) fn store_config(
        &self,
        id: &str,
        action_id: &str,
        contract: &str,
        value: &Value,
        name: Option<&str>,
    ) -> CatalogResult<ActionConfigs> {
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        upgrade::require_idle(&tx, id)?;
        let (manifest, hash, source) = config_owner(&tx, id)?;
        if id == lesportal_protocol::SCRIPT_PLUGIN && action_id == lesportal_protocol::SCRIPT_RUN {
            return Err("请在脚本管理窗口中保存脚本。".into());
        }
        let action = manifest
            .actions
            .iter()
            .find(|a| a.action_id == action_id)
            .ok_or("插件未声明指定动作")?;
        if action_contract(action, &hash, &source) != contract {
            return Err(lesportal_ui::zh!("invoke.replaced").into());
        }
        action.input.validate(value)?;
        if action.input.contains_sensitive_value(value) {
            return Err("包含敏感字段的动作参数仅用于本次调用，不能保存到普通配置".into());
        }
        let parameters = serde_json::to_string(value)?;
        if parameters.len() > 256 * 1024 {
            return Err("动作配置超过 256 KiB".into());
        }
        if let Some(name) = name {
            let name = panel::config_name(name)?;
            let id_new = uuid::Uuid::new_v4().to_string();
            tx.execute("INSERT INTO named_configs(id, plugin_id, action_id, name, parameters, contract_version) VALUES (?1,?2,?3,?4,?5,?6)", params![id_new,id,action_id,name,parameters,action.contract_version])?;
        } else {
            tx.execute(
                "INSERT INTO action_configs(plugin_id, action_id, parameters, contract_version)
             VALUES (?1, ?2, ?3, ?4) ON CONFLICT(plugin_id, action_id) DO UPDATE SET
             parameters = excluded.parameters, contract_version = excluded.contract_version",
                params![id, action_id, parameters, action.contract_version],
            )?;
        }
        commit_configs(tx, &manifest)
    }
}

fn data_generation(db: &Connection, id: &str) -> CatalogResult<Option<String>> {
    Ok(db
        .query_row(
            "SELECT data_generation FROM installations WHERE plugin_id=?1",
            [id],
            |row| row.get(0),
        )
        .optional()?)
}

fn removal_state(delete_data: bool) -> &'static str {
    if delete_data {
        "removing_all"
    } else {
        "removing_program"
    }
}

fn migrate_uninstall_schema(db: &Connection) -> CatalogResult<()> {
    db.execute_batch(
        "ALTER TABLE installations ADD COLUMN state TEXT NOT NULL DEFAULT 'installed'
         CHECK(state IN ('installed','removing_program','removing_all','retained'));
         ALTER TABLE action_configs ADD COLUMN contract_version TEXT;",
    )?;
    // 迁移时从 M1 安装清单固定保存参数的原始契约，之后的重装不能重写它。
    let mut query = db.prepare("SELECT plugin_id, manifest FROM installations")?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let bytes: Vec<u8> = row.get(1)?;
        let Ok(manifest) = Manifest::parse(&bytes) else {
            continue;
        };
        if manifest.plugin_id == id {
            for action in manifest.actions {
                db.execute(
                    "UPDATE action_configs SET contract_version = ?3 WHERE plugin_id = ?1 AND action_id = ?2",
                    params![id, action.action_id, action.contract_version],
                )?;
            }
        }
    }
    db.execute_batch("PRAGMA user_version = 2;")?;
    Ok(())
}

// Read just the action data affected by an edit. Reuse the installation
// reader's compatibility rules, without opening settings or other plugins.
pub(crate) struct ActionConfigs {
    configs: BTreeMap<String, Value>,
    unavailable_configs: BTreeMap<String, UnavailableConfig>,
    named_configs: Arc<Vec<NamedConfig>>,
}

impl ActionConfigs {
    pub(crate) fn apply_to(self, package: &mut InstalledPackage) {
        package.configs = self.configs;
        package.unavailable_configs = self.unavailable_configs;
        // Panel and desktop route invalidation use Arc identity.
        if package.named_configs != self.named_configs {
            package.named_configs = self.named_configs;
        }
    }
}

fn config_owner(db: &Connection, id: &str) -> CatalogResult<(Manifest, String, String)> {
    let (bytes, hash, source): (Vec<u8>, String, String) = db
        .query_row(
            "SELECT manifest,content_hash,source FROM installations WHERE plugin_id = ?1 AND state = 'installed'",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .ok_or("插件未安装或正在卸载")?;
    let manifest = Manifest::parse(&bytes)?;
    if manifest.plugin_id != id {
        return Err("插件登记身份与 Manifest 不一致".into());
    }
    Ok((manifest, hash, source))
}

fn commit_configs(
    tx: rusqlite::Transaction<'_>,
    manifest: &Manifest,
) -> CatalogResult<ActionConfigs> {
    let result = action_configs(&tx, manifest)?;
    tx.commit()?;
    Ok(result)
}

fn action_configs(db: &Connection, manifest: &Manifest) -> CatalogResult<ActionConfigs> {
    let id = &manifest.plugin_id;
    let mut named_configs = panel::named_configs(db, manifest)?;
    let mut configs = BTreeMap::new();
    let mut unavailable_configs = BTreeMap::new();
    let mut query = db.prepare(
        "SELECT action_id, parameters, contract_version, display_name FROM action_configs WHERE plugin_id = ?1",
    )?;
    let mut rows = query.query([id])?;
    while let Some(row) = rows.next()? {
        let action_id: String = row.get(0)?;
        let parameters: String = row.get(1)?;
        let version: Option<String> = row.get(2)?;
        let action = manifest.actions.iter().find(|a| a.action_id == action_id);
        let compatible = panel::compatible_input(action, version.as_deref(), &parameters);
        named_configs.push(NamedConfig {
            id: panel::LEGACY_CONFIG.into(),
            action: action_id.clone(),
            name: row.get::<_, Option<String>>(3)?.unwrap_or_else(|| {
                format!(
                    "{} · 已保存参数",
                    action.map_or(action_id.as_str(), |a| manifest.action_title(a))
                )
            }),
            parameters: compatible.clone(),
        });
        match compatible {
            Ok(value) => {
                configs.insert(action_id, value);
            }
            Err(reason) => {
                unavailable_configs.insert(action_id, UnavailableConfig { parameters, reason });
            }
        }
    }
    Ok(ActionConfigs {
        configs,
        unavailable_configs,
        named_configs: Arc::new(named_configs),
    })
}

fn installed(db: &Connection, id: &str) -> CatalogResult<InstalledPackage> {
    let (bytes, content_hash, source, enabled, state): (Vec<u8>, String, String, bool, String) = db.query_row(
        "SELECT manifest, content_hash, source, enabled, state FROM installations WHERE plugin_id = ?1",
        [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    ).optional()?.ok_or("找不到指定插件")?;
    let manifest = Manifest::parse(&bytes)?;
    if manifest.plugin_id != id {
        return Err("插件登记身份与 Manifest 不一致".into());
    }
    let ActionConfigs {
        configs,
        unavailable_configs,
        named_configs,
    } = action_configs(db, &manifest)?;
    let (settings, unavailable_settings, saved_secrets) = governance::settings(db, &manifest)?;
    Ok(InstalledPackage {
        manifest,
        source,
        content_hash,
        enabled,
        configs,
        unavailable_configs,
        named_configs,
        settings,
        unavailable_settings,
        saved_secrets,
        pending_uninstall: match state.as_str() {
            "removing_program" => Some(false),
            "removing_all" => Some(true),
            _ => None,
        },
    })
}
