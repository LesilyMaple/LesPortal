use super::{
    Catalog, CatalogResult, InstalledPackage, ProcessIdentity, RuntimePackage, installed,
    package_files, snapshot,
};
use crate::plugin_process::host_log;
use lesportal_protocol::Manifest;
use rusqlite::{Connection, TransactionBehavior, params};
use std::{collections::BTreeMap, fs, path::Path};
use uuid::Uuid;

pub(super) fn migrate(db: &Connection) -> CatalogResult<()> {
    db.execute_batch(
        "ALTER TABLE installations ADD COLUMN data_generation TEXT NOT NULL DEFAULT '';
         CREATE TABLE upgrade_operations (
             operation TEXT PRIMARY KEY NOT NULL,
             plugin_id TEXT NOT NULL REFERENCES installations(plugin_id) ON DELETE CASCADE,
             phase TEXT NOT NULL CHECK(phase IN ('draining','copying','probing','committed','rolled_back','recovery_failed')),
             old_manifest BLOB NOT NULL, old_hash TEXT NOT NULL, old_source TEXT NOT NULL,
             old_generation TEXT NOT NULL, was_enabled INTEGER NOT NULL CHECK(was_enabled IN (0,1)),
             new_manifest BLOB NOT NULL, new_hash TEXT NOT NULL, new_source TEXT NOT NULL,
             snapshot_hash TEXT, owns_program INTEGER NOT NULL DEFAULT 0, owns_data INTEGER NOT NULL DEFAULT 0,
             old_pid INTEGER, old_created INTEGER,
             new_pid INTEGER, new_created INTEGER, diagnostic TEXT, recovery_error TEXT, cleanup_error TEXT,
             started_at INTEGER NOT NULL DEFAULT(unixepoch())
         );
         CREATE UNIQUE INDEX upgrade_pending ON upgrade_operations(plugin_id)
         WHERE phase NOT IN ('committed','rolled_back');
         CREATE TABLE upgrade_configs (
             operation TEXT NOT NULL REFERENCES upgrade_operations(operation) ON DELETE CASCADE,
             action_id TEXT NOT NULL, parameters TEXT NOT NULL, contract_version TEXT,
             PRIMARY KEY(operation,action_id)
         );
         PRAGMA user_version=4;",
    )?;
    Ok(())
}

pub(super) fn require_idle(db: &Connection, id: &str) -> CatalogResult<()> {
    let blocked: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM upgrade_operations WHERE plugin_id=?1 AND phase NOT IN ('committed','rolled_back'))",
        [id], |r| r.get(0))?;
    if blocked {
        return Err("插件有未完成的升级或回退，请先处理恢复状态".into());
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UpgradePreview {
    pub plugin_id: String,
    pub old_version: String,
    pub new_version: String,
    pub old_hash: String,
    pub new_hash: String,
    pub old_source: String,
    pub new_source: String,
    pub old_publisher: String,
    pub new_publisher: String,
    pub old_permissions: Vec<String>,
    pub new_permissions: Vec<String>,
    pub old_schema: u32,
    pub new_schema: u32,
    pub was_enabled: bool,
}

fn publisher(m: &Manifest) -> String {
    match &m.publisher.url {
        Some(url) => format!("{} ({url})", m.publisher.name),
        None => m.publisher.name.clone(),
    }
}

fn preview(
    installed: &InstalledPackage,
    staged: &package_files::StagedPackage,
) -> CatalogResult<UpgradePreview> {
    let old = &installed.manifest;
    let new = &staged.manifest;
    if new.plugin_id != old.plugin_id {
        return Err("升级包与已选插件的稳定 ID 不同".into());
    }
    if installed.pending_uninstall.is_some() {
        return Err("插件正在卸载".into());
    }
    if !new.version_precedence(old)?.is_gt() {
        return Err(format!("候选版本 {} 须高于当前版本 {}", new.version, old.version).into());
    }
    Ok(UpgradePreview {
        plugin_id: old.plugin_id.clone(),
        old_version: old.version.clone(),
        new_version: new.version.clone(),
        old_hash: installed.content_hash.clone(),
        new_hash: staged.hash.clone(),
        old_source: installed.source.clone(),
        new_source: staged.source.clone(),
        old_publisher: publisher(old),
        new_publisher: publisher(new),
        old_permissions: old.requested_permissions.clone(),
        new_permissions: new.requested_permissions.clone(),
        old_schema: old.data_schema_version(),
        new_schema: new.data_schema_version(),
        was_enabled: installed.enabled,
    })
}

struct Operation {
    id: String,
    phase: String,
    old: OwnedVersion,
    new: OwnedVersion,
    was_enabled: bool,
    digest: Option<String>,
    old_process: Option<ProcessIdentity>,
    new_process: Option<ProcessIdentity>,
}

#[derive(Clone)]
pub(super) struct OwnedVersion {
    pub hash: String,
    pub manifest: Vec<u8>,
    pub source: String,
    pub generation: String,
    pub owns_data: bool,
    pub owns_program: bool,
}

impl OwnedVersion {
    pub(super) fn read(row: &rusqlite::Row<'_>, offset: usize) -> rusqlite::Result<Self> {
        Ok(Self {
            hash: row.get(offset)?,
            manifest: row.get(offset + 1)?,
            source: row.get(offset + 2)?,
            generation: row.get(offset + 3)?,
            owns_data: true,
            owns_program: true,
        })
    }
}

/// A successful generation remains a data recovery point on ordinary uninstall.
/// Private generations that were never published can be discarded with the cache.
pub(super) fn uninstall_versions(
    db: &Connection,
    id: &str,
    active: OwnedVersion,
) -> CatalogResult<Vec<(OwnedVersion, bool)>> {
    let mut result = vec![(active, true)];
    let mut q=db.prepare("SELECT old_hash,old_manifest,old_source,old_generation,new_hash,new_manifest,new_source,operation,phase,owns_data,owns_program
        FROM upgrade_operations WHERE plugin_id=?1")?;
    let mut rows = q.query([id])?;
    while let Some(row) = rows.next()? {
        result.push((OwnedVersion::read(row, 0)?, true));
        let mut candidate = OwnedVersion::read(row, 4)?;
        candidate.owns_data = row.get(9)?;
        candidate.owns_program = row.get(10)?;
        result.push((candidate, row.get::<_, String>(8)? == "committed"));
    }
    for (v, _) in &result {
        if Manifest::parse(&v.manifest)?.plugin_id != id {
            return Err("卸载范围内的程序身份不一致".into());
        }
        let shared:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM installations WHERE plugin_id!=?1 AND state!='retained' AND content_hash=?2 COLLATE NOCASE)
            OR EXISTS(SELECT 1 FROM upgrade_operations WHERE plugin_id!=?1 AND (old_hash=?2 COLLATE NOCASE OR new_hash=?2 COLLATE NOCASE))",params![id,v.hash],|r|r.get(0))?;
        if shared {
            return Err("受管程序仍被其他插件或恢复点引用".into());
        }
    }
    Ok(result)
}

fn process(pid: Option<u32>, created: Option<i64>) -> CatalogResult<Option<ProcessIdentity>> {
    match (pid, created) {
        (None, None) => Ok(None),
        (Some(pid), Some(creation_time)) if pid != 0 && creation_time > 0 => {
            Ok(Some(ProcessIdentity { pid, creation_time }))
        }
        _ => Err("恢复日志的进程身份不完整".into()),
    }
}

fn load(db: &Connection, id: &str, op: &str) -> CatalogResult<Operation> {
    let mut q=db.prepare("SELECT operation,phase,old_hash,old_manifest,old_source,old_generation,
        new_hash,new_manifest,new_source,operation,was_enabled,snapshot_hash,
        old_pid,old_created,new_pid,new_created,owns_program,owns_data FROM upgrade_operations WHERE plugin_id=?1 AND operation=?2")?;
    let mut rows = q.query(params![id, op])?;
    let r = rows.next()?.ok_or("找不到对应的升级登记")?;
    let mut entry = Operation {
        id: r.get(0)?,
        phase: r.get(1)?,
        old: OwnedVersion::read(r, 2)?,
        new: OwnedVersion::read(r, 6)?,
        was_enabled: r.get(10)?,
        digest: r.get(11)?,
        old_process: process(r.get(12)?, r.get(13)?)?,
        new_process: process(r.get(14)?, r.get(15)?)?,
    };
    entry.new.owns_program = r.get(16)?;
    entry.new.owns_data = r.get(17)?;
    if Manifest::parse(&entry.old.manifest)?.plugin_id != id
        || Manifest::parse(&entry.new.manifest)?.plugin_id != id
    {
        return Err("恢复日志与插件身份不一致".into());
    }
    Ok(entry)
}

fn exited(p: Option<ProcessIdentity>, role: &str) -> CatalogResult<()> {
    if let Some(p) = p
        && !p.has_exited()?
    {
        return Err(format!("{role}进程 PID {} 仍在运行", p.pid).into());
    }
    Ok(())
}

fn old_matches(db: &Connection, id: &str, o: &Operation) -> CatalogResult<()> {
    let settings_match:bool=db.query_row("SELECT NOT EXISTS(
        SELECT setting_key,plain_json,sealed,trusted_hash,trusted_source FROM plugin_settings WHERE plugin_id=?1 EXCEPT
        SELECT setting_key,plain_json,sealed,trusted_hash,trusted_source FROM upgrade_settings WHERE operation=?2)
        AND NOT EXISTS(SELECT setting_key,plain_json,sealed,trusted_hash,trusted_source FROM upgrade_settings WHERE operation=?2 EXCEPT
        SELECT setting_key,plain_json,sealed,trusted_hash,trusted_source FROM plugin_settings WHERE plugin_id=?1)",
        params![id,o.id],|r|r.get(0))?;
    if !settings_match {
        return Err("升级开始后的插件设置已更改，请检查恢复点".into());
    }
    let unchanged:bool=db.query_row(
        "SELECT EXISTS(SELECT 1 FROM installations WHERE plugin_id=?1 AND state='installed'
             AND manifest=?2 AND content_hash=?3 AND source=?4 AND data_generation=?5 AND enabled=0)",
        params![id,o.old.manifest,o.old.hash,o.old.source,o.old.generation],|r|r.get(0))?;
    if !unchanged {
        return Err("升级开始后的安装记录已改变，请检查恢复点".into());
    }
    let equal:bool=db.query_row("SELECT NOT EXISTS(SELECT action_id,parameters,contract_version FROM action_configs WHERE plugin_id=?1
        EXCEPT SELECT action_id,parameters,contract_version FROM upgrade_configs WHERE operation=?2) AND
        NOT EXISTS(SELECT action_id,parameters,contract_version FROM upgrade_configs WHERE operation=?2
        EXCEPT SELECT action_id,parameters,contract_version FROM action_configs WHERE plugin_id=?1)",
        params![id,o.id],|r|r.get(0))?;
    if !equal {
        return Err("升级开始后的动作配置已改变，请检查恢复点".into());
    }
    Ok(())
}

impl Catalog {
    pub(crate) fn inspect_plugin(&self, source: &Path) -> Result<(String, String), String> {
        package_files::inspect_plugin(source).map_err(|e| format!("读取插件 ID 与版本失败：{e}"))
    }

    fn staged_upgrade(&self, source: &Path) -> CatalogResult<package_files::StagedPackage> {
        package_files::stage(
            source,
            &self.packages,
            self.plugin_data.parent().ok_or("缺少便携数据根目录")?,
        )
    }

    pub(crate) fn preview_upgrade(
        &self,
        id: Option<&str>,
        source: &Path,
    ) -> Result<UpgradePreview, String> {
        let run = || -> CatalogResult<_> {
            let staged = self.staged_upgrade(source)?;
            let id = id.unwrap_or(&staged.manifest.plugin_id);
            let db = self.connection()?;
            require_idle(&db, id)?;
            let state: String = db.query_row(
                "SELECT state FROM installations WHERE plugin_id=?1",
                [id],
                |r| r.get(0),
            )?;
            if state != "installed" {
                return Err("请选择已经安装且未卸载的插件".into());
            }
            preview(&installed(&db, id)?, &staged)
        };
        run().map_err(|e| format!("无法预览升级：{e}"))
    }

    pub(crate) fn begin_upgrade(
        &self,
        confirm: &UpgradePreview,
        old_process: Option<ProcessIdentity>,
    ) -> Result<String, String> {
        let run = || -> CatalogResult<_> {
            let staged = self.staged_upgrade(Path::new(&confirm.new_source))?;
            let id = &confirm.plugin_id;
            let mut db = self.connection()?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            require_idle(&tx, id)?;
            if preview(&installed(&tx, id)?, &staged)? != *confirm {
                return Err("插件安装、启用选择或候选内容已改变，请重新预览并确认".into());
            }
            let op = Uuid::new_v4().to_string();
            let changed=tx.execute("INSERT INTO upgrade_operations(operation,plugin_id,phase,old_manifest,old_hash,old_source,old_generation,
                was_enabled,new_manifest,new_hash,new_source,old_pid,old_created)
                SELECT ?2,plugin_id,'draining',manifest,content_hash,source,data_generation,enabled,?3,?4,?5,?6,?7
                FROM installations WHERE plugin_id=?1 AND state='installed'",
                params![id,op,staged.bytes,staged.hash,staged.source,old_process.map(|p|p.pid),old_process.map(|p|p.creation_time)])?;
            if changed != 1 {
                return Err("插件当前无法升级".into());
            }
            tx.execute("INSERT INTO upgrade_configs SELECT ?2,action_id,parameters,contract_version FROM action_configs WHERE plugin_id=?1",params![id,op])?;
            tx.execute("INSERT INTO upgrade_settings SELECT ?2,setting_key,plain_json,sealed,trusted_hash,trusted_source FROM plugin_settings WHERE plugin_id=?1",params![id,op])?;
            tx.execute(
                "UPDATE installations SET enabled=0 WHERE plugin_id=?1",
                [id],
            )?;
            tx.commit()?;
            // The journal owns the destination before any rename. After interruption the old installation remains authoritative.
            let dst = self.packages.join(&staged.hash);
            let staged_result = (|| -> CatalogResult<()> {
                if !dst.try_exists()? {
                    fs::rename(staged.dir.path(), &dst)?;
                }
                let _verified =
                    package_files::verified_program(&self.packages, &staged.bytes, &staged.hash)?;
                if db.execute("UPDATE upgrade_operations SET owns_program=1 WHERE operation=?1 AND phase='draining'",[&op])?!=1 {
                    return Err("候选程序登记时升级已改变".into());
                }
                Ok(())
            })();
            if let Err(error) = staged_result {
                // Draining has not been exposed to the manager or reached standard storage yet.
                self.cancel_upgrade(id, &op)
                    .map_err(|e| format!("{error}；取消升级失败：{e}"))?;
                return Err(error);
            }
            host_log(format_args!(
                "event=upgrade_draining plugin_id={id:?} operation={op}"
            ));
            Ok(op)
        };
        run().map_err(|e| format!("无法开始升级：{e}"))
    }

    fn runtime_version(&self, v: &OwnedVersion, create: bool) -> CatalogResult<RuntimePackage> {
        let mut runtime = package_files::verified(
            &self.packages,
            &self.plugin_data,
            &v.manifest,
            &v.hash,
            &v.generation,
            create,
        )?;
        super::governance::attach_settings(
            &self.connection()?,
            &mut runtime,
            &v.hash,
            &v.source,
            false,
        )?;
        Ok(runtime)
    }

    pub(crate) fn prepare_upgrade(&self, id: &str, op: &str) -> Result<RuntimePackage, String> {
        let run = || -> CatalogResult<_> {
            let db = self.connection()?;
            let o = load(&db, id, op)?;
            if o.phase != "draining" || !o.new.owns_program {
                return Err("升级并非等待准备状态".into());
            }
            exited(o.old_process, "旧版")?;
            old_matches(&db, id, &o)?;
            if db.execute("UPDATE upgrade_operations SET phase='copying' WHERE operation=?1 AND phase='draining'",[op])?!=1 {
                return Err("升级操作已改变".into());
            }
            let old = self.runtime_version(&o.old, false)?;
            let new_manifest = Manifest::parse(&o.new.manifest)?;
            if !new_manifest.can_upgrade_data_from(old.manifest.data_schema_version()) {
                return Err(format!(
                    "数据版本 {} → {} 缺少已声明的迁移契约",
                    old.manifest.data_schema_version(),
                    new_manifest.data_schema_version()
                )
                .into());
            }
            // Publish the original recovery fingerprint before writing even the first candidate file.
            // A crash halfway through a copy can then still detect damage to the original.
            let expected = snapshot::fingerprint(&old.standard_data)?;
            if db.execute(
                "UPDATE upgrade_operations SET snapshot_hash=?2 WHERE operation=?1 AND phase='copying'",
                params![op,expected],
            )? != 1 {
                return Err("升级已离开快照阶段".into());
            }
            let _new_generation = package_files::create_generation(&self.plugin_data, id, op)?;
            if db.execute(
                "UPDATE upgrade_operations SET owns_data=1 WHERE operation=?1 AND phase='copying'",
                [op],
            )? != 1
            {
                return Err("候选目录登记时升级状态发生变化".into());
            }
            let candidate = self.runtime_version(&o.new, false)?;
            let digest = snapshot::copy_verified(&old.standard_data, &candidate.standard_data)?;
            if digest != expected {
                return Err("准备候选期间旧标准数据发生变化".into());
            }
            if db.execute("UPDATE upgrade_operations SET phase='probing' WHERE operation=?1 AND phase='copying' AND snapshot_hash=?2",params![op,digest])?!=1 {
                return Err("候选准备期间升级状态已改变".into());
            }
            host_log(format_args!(
                "event=upgrade_snapshot plugin_id={id:?} operation={op} snapshot_hash={digest}"
            ));
            Ok(candidate)
        };
        run().map_err(|e| format!("准备隔离升级与恢复点失败：{e}"))
    }

    pub(crate) fn candidate_runtime(&self, id: &str, op: &str) -> Result<RuntimePackage, String> {
        let run = || -> CatalogResult<_> {
            let db = self.connection()?;
            let o = load(&db, id, op)?;
            if o.phase != "probing" || !o.new.owns_program || !o.new.owns_data {
                return Err("候选不在校验阶段".into());
            }
            self.runtime_version(&o.new, false)
        };
        run().map_err(|e| format!("准备候选运行环境失败：{e}"))
    }

    pub(crate) fn guard_upgrade_old(
        &self,
        id: &str,
        op: &str,
        p: &ProcessIdentity,
    ) -> Result<(), String> {
        self.guard_upgrade_process(id, op, p, false)
    }
    pub(crate) fn guard_upgrade_candidate(
        &self,
        id: &str,
        op: &str,
        p: &ProcessIdentity,
    ) -> Result<(), String> {
        self.guard_upgrade_process(id, op, p, true)
    }
    fn guard_upgrade_process(
        &self,
        id: &str,
        op: &str,
        p: &ProcessIdentity,
        candidate: bool,
    ) -> Result<(), String> {
        let run = || -> CatalogResult<_> {
            let mut db = self.connection()?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let o = load(&tx, id, op)?;
            let (previous, sql) = if candidate && o.phase == "probing" {
                (
                    o.new_process,
                    "UPDATE upgrade_operations SET new_pid=?2,new_created=?3 WHERE operation=?1",
                )
            } else if !candidate && o.phase == "draining" {
                (
                    o.old_process,
                    "UPDATE upgrade_operations SET old_pid=?2,old_created=?3 WHERE operation=?1",
                )
            } else {
                return Err("升级运行实例阶段已改变".into());
            };
            if previous != Some(*p) {
                exited(previous, "上次登记的")?;
            }
            if p.pid == 0 || p.creation_time <= 0 {
                return Err("升级进程身份无效".into());
            }
            tx.execute(sql, params![op, p.pid, p.creation_time])?;
            tx.commit()?;
            Ok(())
        };
        run().map_err(|e| format!("登记升级进程失败：{e}"))
    }

    pub(crate) fn commit_upgrade(&self, id: &str, op: &str) -> Result<(), String> {
        let run = || -> CatalogResult<_> {
            let mut db = self.connection()?;
            let o = load(&db, id, op)?;
            if o.phase != "probing" || !o.new.owns_program || !o.new.owns_data || o.digest.is_none()
            {
                return Err("候选尚未完成快照和校验".into());
            }
            exited(o.old_process, "旧版")?;
            let old = self.runtime_version(&o.old, false)?;
            if Some(snapshot::fingerprint(&old.standard_data)?) != o.digest {
                return Err("旧数据恢复点的完整性校验失败".into());
            }
            let _new = self.runtime_version(&o.new, false)?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            old_matches(&tx, id, &o)?;
            // The manager supplies the registered formal session for an enabled upgrade, or
            // the completed private probe for a disabled upgrade. Re-read at the commit fence.
            let current = load(&tx, id, op)?;
            let process = current
                .new_process
                .ok_or("缺少候选健康检查的真实进程身份")?;
            let exited = process.has_exited()?;
            if current.was_enabled && exited {
                return Err("正式候选进程已退出，无法提交升级".into());
            }
            if !current.was_enabled && !exited {
                return Err("探活进程仍在运行，无法提交未启用的升级".into());
            }
            if tx.execute("UPDATE upgrade_operations SET phase='committed', diagnostic=NULL WHERE operation=?1 AND phase='probing'",[op])?!=1 {return Err("升级已不在候选校验阶段".into());}
            tx.execute("UPDATE installations SET manifest=?2,content_hash=?3,source=?4,data_generation=?5,enabled=?6 WHERE plugin_id=?1",
                params![id,o.new.manifest,o.new.hash,o.new.source,op,o.was_enabled])?;
            let accepted = Manifest::parse(&o.new.manifest)?;
            super::governance::protect_history(&tx, &accepted)?;
            super::panel::protect_named_inputs(&tx, &accepted)?;
            self.commit_feedback_change(id, tx)?;
            host_log(format_args!(
                "event=upgrade_committed plugin_id={id:?} operation={op}"
            ));
            Ok(())
        };
        run().map_err(|e| format!("提交升级失败：{e}"))
    }

    pub(crate) fn cancel_upgrade(&self, id: &str, op: &str) -> Result<(), String> {
        let run = || -> CatalogResult<_> {
            let mut db = self.connection()?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut o = load(&tx, id, op)?;
            if o.phase == "rolled_back" {
                return Ok(());
            }
            if o.phase != "draining" {
                return Err("已开始准备数据，无法取消等待".into());
            }
            old_matches(&tx, id, &o)?;
            self.adopt_verified_program(&tx, &mut o)?;
            tx.execute("UPDATE upgrade_operations SET phase='rolled_back',diagnostic='用户已取消等待' WHERE operation=?1",[op])?;
            tx.execute(
                "UPDATE installations SET enabled=?2 WHERE plugin_id=?1",
                params![id, o.was_enabled],
            )?;
            tx.commit()?;
            self.discard_rolled_back(id, &o);
            Ok(())
        };
        run().map_err(|e| format!("取消升级失败：{e}"))
    }

    pub(crate) fn rollback_upgrade(&self, id: &str, op: &str, reason: &str) -> Result<(), String> {
        let run = || -> CatalogResult<_> {
            let mut db = self.connection()?;
            let mut o = load(&db, id, op)?;
            if o.phase == "rolled_back" {
                return Ok(());
            }
            if o.phase == "committed" {
                return Err("已提交的升级不能作为未完成操作回退".into());
            }
            exited(o.new_process, "候选")?;
            exited(o.old_process, "旧版")?;
            let old = self.runtime_version(&o.old, false)?;
            if let Some(expected) = &o.digest
                && snapshot::fingerprint(&old.standard_data)? != *expected
            {
                return Err("旧标准数据恢复点损坏，请修复原恢复点后重试".into());
            }
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            old_matches(&tx, id, &o)?;
            self.adopt_verified_program(&tx, &mut o)?;
            if tx.execute("UPDATE upgrade_operations SET phase='rolled_back',diagnostic=COALESCE(diagnostic,?2),recovery_error=NULL WHERE operation=?1 AND phase NOT IN ('committed','rolled_back')",params![op,reason])?!=1 {return Err("恢复期间升级操作已改变".into());}
            tx.execute(
                "UPDATE installations SET enabled=?2 WHERE plugin_id=?1",
                params![id, o.was_enabled],
            )?;
            tx.commit()?;
            self.discard_rolled_back(id, &o);
            host_log(format_args!(
                "event=upgrade_rolled_back plugin_id={id:?} operation={op}"
            ));
            Ok(())
        };
        run().map_err(|error|{
            let message=format!("恢复失败/需人工处理：{error}");
            if let Ok(db)=self.connection() {
                if let Err(e)=db.execute("UPDATE upgrade_operations SET phase='recovery_failed',diagnostic=COALESCE(diagnostic,?3),recovery_error=?4 WHERE plugin_id=?1 AND operation=?2 AND phase NOT IN ('committed','rolled_back')",params![id,op,reason,message]){
                    host_log(format_args!("event=upgrade_diagnostic_write_failed operation={op} error={e}"));
                }
            }
            message
        })
    }

    // A crash may have renamed the verified package just before the ownership flag was written.
    fn adopt_verified_program(&self, db: &Connection, o: &mut Operation) -> CatalogResult<()> {
        if !o.new.owns_program
            && package_files::verified_program(&self.packages, &o.new.manifest, &o.new.hash).is_ok()
        {
            db.execute(
                "UPDATE upgrade_operations SET owns_program=1 WHERE operation=?1",
                [&o.id],
            )?;
            o.new.owns_program = true;
        }
        Ok(())
    }

    // Cleanup is best effort after the old version is usable. Its journal and all storage
    // references survive file sharing errors, so a later uninstall can finish the same work.
    fn discard_rolled_back(&self, id: &str, o: &Operation) {
        let clean = || -> CatalogResult<()> {
            if o.new.owns_data {
                package_files::discard_private_data(&self.plugin_data, id, &o.id)?;
            }
            let mut db = self.connection()?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let in_use:bool=tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM installations WHERE content_hash=?1 AND state!='retained') OR
                 EXISTS(SELECT 1 FROM upgrade_operations WHERE operation!=?2 AND
                   (old_hash=?1 OR (new_hash=?1 AND phase!='rolled_back')))",
                params![o.new.hash,o.id],|r|r.get(0))?;
            if !in_use
                && (o.new.owns_program
                    || package_files::verified_program(
                        &self.packages,
                        &o.new.manifest,
                        &o.new.hash,
                    )
                    .is_ok())
            {
                let mut origins = Vec::new();
                let mut q = tx.prepare(
                    "SELECT source,manifest FROM installations
                    UNION SELECT old_source,old_manifest FROM upgrade_operations
                    UNION SELECT new_source,new_manifest FROM upgrade_operations",
                )?;
                let mut rows = q.query([])?;
                while let Some(row) = rows.next()? {
                    let src = std::path::PathBuf::from(row.get::<_, String>(0)?);
                    let manifest = Manifest::parse(&row.get::<_, Vec<u8>>(1)?)?;
                    origins.extend([src.join(manifest.entrypoint), src]);
                }
                package_files::discard_private_program(
                    &self.packages,
                    &o.new.hash,
                    &Manifest::parse(&o.new.manifest)?,
                    &origins,
                )?;
            }
            tx.commit()?;
            Ok(())
        };
        if let Err(error) = clean() {
            host_log(format_args!(
                "event=upgrade_private_cleanup_pending plugin_id={id:?} operation={} error={error}",
                o.id
            ));
            if let Ok(db) = self.connection() {
                let _ = db.execute(
                    "UPDATE upgrade_operations SET cleanup_error=?2 WHERE operation=?1",
                    params![o.id, error.to_string()],
                );
            }
        }
    }

    pub(crate) fn mark_rollback_runtime_failed(
        &self,
        id: &str,
        op: &str,
        reason: &str,
    ) -> Result<(), String> {
        let run = || -> CatalogResult<_> {
            let mut db = self.connection()?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            require_idle(&tx, id)?;
            let o = load(&tx, id, op)?;
            if o.phase != "rolled_back" || !o.was_enabled {
                return Err("当前操作不是需要重新启动的旧版本".into());
            }
            let changed=tx.execute("UPDATE installations SET enabled=0 WHERE plugin_id=?1 AND state='installed' AND manifest=?2 AND content_hash=?3 AND data_generation=?4",
                params![id,o.old.manifest,o.old.hash,o.old.generation])?;
            if changed != 1 {
                return Err("旧版安装引用已改变".into());
            }
            tx.execute("UPDATE upgrade_operations SET phase='recovery_failed',recovery_error=?2 WHERE operation=?1",params![op,reason])?;
            tx.commit()?;
            Ok(())
        };
        run().map_err(|e| format!("记录旧版运行恢复失败：{e}"))
    }

    pub(crate) fn pending_upgrades(&self) -> Result<BTreeMap<String, String>, String> {
        let run = || -> CatalogResult<_> {
            let db = self.connection()?;
            let mut q=db.prepare("SELECT plugin_id,operation FROM upgrade_operations WHERE phase NOT IN ('committed','rolled_back')")?;
            Ok(q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<BTreeMap<_, _>, _>>()?)
        };
        run().map_err(|e| format!("读取升级恢复日志失败：{e}"))
    }
    pub(crate) fn recover_upgrade(&self, id: &str, op: &str) -> Result<bool, String> {
        let db = self.connection().map_err(|e| e.to_string())?;
        let o = load(&db, id, op).map_err(|e| format!("无法读取升级恢复点：{e}"))?;
        if o.phase == "committed" {
            if super::data_generation(&db, id)
                .map_err(|e| e.to_string())?
                .as_deref()
                == Some(op)
            {
                self.runtime_version(&o.new, false)
                    .map_err(|e| format!("已提交版本校验失败：{e}"))?;
            }
            return Ok(true);
        }
        self.rollback_upgrade(id, op, "Host 重启后恢复上次未提交的升级")?;
        Ok(false)
    }
}
