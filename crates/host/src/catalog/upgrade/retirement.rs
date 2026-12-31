//! Committed operations are the ownership journal. Never infer ownership by
//! enumerating plugins/, and retain the journal and every data generation.
use super::{Catalog, CatalogResult, Manifest, exited, host_log, load, package_files};
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

// A host rollback may restore an older catalog. No cleanup if a recovery
// database cannot be checked, or while an automatic rollback is possible.
fn recovery_hashes(root: &Path) -> CatalogResult<BTreeSet<String>> {
    let mut protected = BTreeSet::new();
    let Some(_root) = package_files::existing_directory(root)? else {
        return Ok(protected);
    };
    for item in fs::read_dir(root)? {
        let path = item?.path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("无法识别主程序恢复目录")?
            .to_ascii_lowercase();
        if name == "pending" {
            return Err("主程序更新尚未完成".into());
        }
        let _point;
        let backup = if name.starts_with("previous-") || name == "undo" {
            _point = package_files::directory_handle(&path)?;
            path.join("platform.sqlite")
        } else if name.ends_with(".sqlite") {
            path
        } else {
            continue;
        };
        let _file = package_files::file_handle(&backup)?;
        crate::catalog::validate_database_paths(&backup, true)?;
        let db = Connection::open_with_flags(&backup, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.execute_batch("PRAGMA trusted_schema=OFF")?;
        let schema: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if !(1..=17).contains(&schema) {
            return Err("无法识别恢复点的数据库版本".into());
        }
        let sql = if schema >= 4 {
            "SELECT content_hash FROM installations
             UNION SELECT old_hash FROM upgrade_operations WHERE phase NOT IN ('committed','rolled_back')
             UNION SELECT new_hash FROM upgrade_operations WHERE phase NOT IN ('committed','rolled_back')"
        } else {
            "SELECT content_hash FROM installations"
        };
        for row in db
            .prepare(sql)?
            .query_map([], |row| row.get::<_, String>(0))?
        {
            protected.insert(row?.to_ascii_lowercase());
        }
    }
    Ok(protected)
}

impl Catalog {
    pub(in crate::catalog) fn recovery_hashes(&self) -> CatalogResult<BTreeSet<String>> {
        if !crate::installation::switchable() {
            return recovery_hashes(&self.platform_dir().join("host-update"));
        }
        let app = crate::installation::current()?;
        let platform = self.platform_dir();
        if platform.canonicalize()? != app.profile.join("Data/Platform").canonicalize()?
            || !matches!(fs::symlink_metadata(platform.join(crate::host_update::PROFILE_PENDING)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        {
            return Err("资料库不匹配或主程序更新尚未完成".into());
        }
        // Runtime and its ancestors are pinned by installation::init_runtime.
        recovery_hashes(&app.directory.join(crate::host_update::WORK))
    }

    pub(crate) fn try_retire_programs(&self, operation: Option<&str>) {
        if let Err(error) = self.retire_programs(operation) {
            host_log(format_args!(
                "event=upgrade_cleanup_deferred reason={}",
                crate::catalog::debug_updates::diagnostic(&error.to_string())
            ));
        }
    }

    pub(crate) fn retire_upgraded_programs(&self) -> CatalogResult<usize> {
        self.retire_programs(None)
    }

    fn retire_programs(&self, operation: Option<&str>) -> CatalogResult<usize> {
        let mut db = self.connection()?;
        let records = db
            .prepare(
                "SELECT plugin_id,operation,old_hash FROM upgrade_operations
             WHERE phase='committed' AND owns_program=1 AND owns_data=1
               AND (?1 IS NULL OR operation=?1)",
            )?
            .query_map([operation], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut recovery = None;
        let mut removed = 0;
        for (id, op, hash) in records {
            let dir = package_files::package_directory(&self.packages, &hash)?;
            if matches!(fs::symlink_metadata(&dir), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
            {
                continue;
            }
            if recovery.is_none() {
                recovery = Some(self.recovery_hashes()?);
            }
            if recovery
                .as_ref()
                .is_some_and(|set| set.contains(&hash.to_ascii_lowercase()))
            {
                continue;
            }
            match self.retire_program(&mut db, &id, &op, &hash, operation.is_none()) {
                Ok(true) => {
                    removed += 1;
                    host_log(format_args!(
                        "event=upgrade_old_program_removed plugin_id={id:?} operation={op}"
                    ));
                }
                Ok(false) => {}
                Err(error) => host_log(format_args!(
                    "event=upgrade_cleanup_deferred plugin_id={id:?} operation={op} reason={}",
                    crate::catalog::debug_updates::diagnostic(&error.to_string())
                )),
            }
        }
        Ok(removed)
    }

    fn retire_program(
        &self,
        db: &mut Connection,
        id: &str,
        op: &str,
        hash: &str,
        recheck_active: bool,
    ) -> CatalogResult<bool> {
        // Serialize with installs, uninstalls and candidate registration. A
        // committed successor in the same plugin's history is not a live owner.
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let o = load(&tx, id, op)?;
        if o.phase != "committed" || !o.new.owns_program || !o.new.owns_data || o.old.hash != hash {
            return Ok(false);
        }
        let in_use: bool = tx.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM installations WHERE plugin_id=?1 AND state='installed')
             OR EXISTS(SELECT 1 FROM installations WHERE content_hash=?2 COLLATE NOCASE)
             OR EXISTS(SELECT 1 FROM upgrade_operations
                WHERE (plugin_id=?1 AND phase NOT IN ('committed','rolled_back'))
                   OR (plugin_id!=?1 AND (old_hash=?2 COLLATE NOCASE OR new_hash=?2 COLLATE NOCASE)))",
            params![id, hash], |r| r.get(0),
        )?;
        if in_use {
            return Ok(false);
        }
        exited(o.old_process, "旧版")?;
        // commit_upgrade still holds its verified candidate. A later startup
        // or offline sweep must first establish that a usable successor exists.
        let _active;
        if recheck_active {
            let (bytes, current): (Vec<u8>, String) = tx.query_row(
                "SELECT manifest,content_hash FROM installations WHERE plugin_id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let (_, manifest, guards) =
                package_files::verified_program(&self.packages, &bytes, &current)?;
            if manifest.plugin_id != id {
                return Err("当前安装包身份不匹配".into());
            }
            _active = guards;
        }
        let originals = tx
            .prepare(
                "SELECT source FROM installations UNION SELECT old_source FROM upgrade_operations
             UNION SELECT new_source FROM upgrade_operations",
            )?
            .query_map([], |row| row.get::<_, String>(0).map(PathBuf::from))?
            .collect::<Result<Vec<_>, _>>()?;
        package_files::discard_upgraded_program(
            &self.packages,
            hash,
            &o.old.manifest,
            &Manifest::parse(&o.old.manifest)?,
            &originals,
        )?;
        tx.commit()?;
        Ok(true)
    }
}
