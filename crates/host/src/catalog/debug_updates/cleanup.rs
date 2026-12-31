//! Public installations consume verified archives only in their two managed
//! locations. Development retains its original duplicate-only policy.
use super::{
    Catalog, CatalogResult, Connection, File, Path, PathBuf, Sha256, diagnostic, package_files,
};
use crate::official::{self, Entry};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use sha2::Digest;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
};

#[derive(Default)]
pub(super) struct Copies(BTreeMap<String, PathBuf>);

fn hash(file: &mut File) -> CatalogResult<String> {
    if file.metadata()?.len() > super::super::archive::LIMIT {
        return Err("ZIP 过大".into());
    }
    let mut digest = Sha256::new();
    io::copy(file, &mut digest)?;
    Ok(format!("{:x}", digest.finalize()))
}

// A signed bundle entry or a committed inbox receipt binds the archive to
// an installed content hash. Pin and verify the successor before releasing
// the ZIP, even if the plugin is disabled. Preserve unrelated or failed work.
fn consume(
    catalog: &Catalog,
    db: &Connection,
    protected: &BTreeSet<String>,
    id: &str,
    content: &str,
    path: &Path,
    digest: &str,
) -> CatalogResult<bool> {
    if protected.contains(&content.to_ascii_lowercase()) {
        return Ok(false);
    }
    let active: Option<(Vec<u8>, String)> = db.query_row(
        "SELECT manifest,content_hash FROM installations i
         WHERE plugin_id=?1 AND state='installed'
           AND (content_hash=?2 OR EXISTS(
             SELECT 1 FROM upgrade_operations WHERE plugin_id=?1 AND phase='committed' AND old_hash=?2))
           AND NOT EXISTS(SELECT 1 FROM upgrade_operations WHERE plugin_id=?1
             AND phase NOT IN ('committed','rolled_back'))",
        params![id, content],
        |r| Ok((r.get(0)?, r.get(1)?)),
    ).optional()?;
    let Some((manifest, current)) = active else {
        return Ok(false);
    };
    let (_, installed, _pins) =
        package_files::verified_program(&catalog.packages, &manifest, &current)?;
    if installed.plugin_id != id {
        return Err("插件包与安装记录身份不一致".into());
    }
    let mut archive = package_files::open_for_discard(path, false)?;
    if hash(&mut archive)? != digest {
        return Err("插件包 SHA-256 已改变".into());
    }
    package_files::dispose(archive)?;
    Ok(true)
}

impl Catalog {
    pub(crate) fn try_retire_bundled(&self, entries: &[Entry]) {
        if let Err(error) = self.retire_bundled(entries) {
            let _ = self.log_debug_update(
                "-",
                None,
                "cleanup_deferred",
                &diagnostic(&error.to_string()),
            );
        }
    }

    fn retire_bundled(&self, entries: &[Entry]) -> CatalogResult<usize> {
        if entries.is_empty() || !crate::installation::switchable() {
            return Ok(0);
        }
        let app = crate::installation::current()?;
        let bundle = app.directory.join(official::BUNDLED);
        let _guard = package_files::directory_handle(&bundle)?;
        let mut removed = 0;
        let mut protected = None;
        let mut db = self.connection()?;
        for entry in entries {
            let path = entry.bundled_path();
            if path.parent() != Some(bundle.as_path())
                || matches!(fs::symlink_metadata(&path), Err(e) if e.kind() == io::ErrorKind::NotFound)
            {
                continue;
            }
            if protected.is_none() {
                protected = Some(self.recovery_hashes()?);
            }
            let Some(protected) = &protected else {
                continue;
            };
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let result = consume(
                self,
                &tx,
                protected,
                &entry.plugin_id,
                &entry.content_hash,
                &path,
                &entry.sha256,
            );
            tx.commit()?;
            let (stage, detail) = match result {
                Ok(false) => continue,
                Ok(true) => {
                    removed += 1;
                    ("bundle_removed", String::from("installed"))
                }
                Err(e) => ("cleanup_deferred", diagnostic(&e.to_string())),
            };
            let _ = self.log_debug_update(&entry.sha256, Some(&entry.plugin_id), stage, &detail);
        }
        Ok(removed)
    }
}

impl Copies {
    // The caller holds guards on both inbox directories. Reopen the source
    // with DELETE access and recheck its bytes on that very handle.
    pub(super) fn retire(
        &mut self,
        catalog: &Catalog,
        db: &mut Connection,
        path: &Path,
        digest: &str,
    ) -> CatalogResult<bool> {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let committed: Option<(String, String)> = tx
            .query_row(
                "SELECT r.plugin_id,u.new_hash FROM debug_update_receipts r
             JOIN upgrade_operations u ON r.plugin_id=u.plugin_id AND r.detail=u.operation
             JOIN installations i ON i.plugin_id=u.plugin_id AND i.state='installed'
             WHERE r.archive_sha256=?1 AND r.status='submitted' AND u.phase='committed'
             AND NOT EXISTS (SELECT 1 FROM upgrade_operations p WHERE p.plugin_id=r.plugin_id
                             AND p.phase NOT IN ('committed','rolled_back'))",
                [digest],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((id, content)) = committed else {
            return Ok(false);
        };
        if crate::installation::switchable() {
            let inbox = crate::installation::current()?.profile.join("Updates");
            if path.parent() != Some(inbox.as_path()) {
                return Ok(false);
            }
            let removed = consume(
                catalog,
                &tx,
                &catalog.recovery_hashes()?,
                &id,
                &content,
                path,
                digest,
            )?;
            tx.commit()?;
            return Ok(removed);
        }
        drop(tx);
        let mut guards = Vec::new();
        let mut retained = None;
        if let Some(other) = self.0.get(digest)
            && other != path
            && other.parent() == path.parent()
            && let Ok(mut file) = package_files::file_handle(other)
            && hash(&mut file)? == digest
        {
            retained = Some(file);
        }
        if retained.is_none() {
            if let Ok(entries) = crate::official::bundled()
                && let Some(entry) = entries.iter().find(|e| e.sha256 == digest)
            {
                let bundle = entry.bundled_path();
                guards.push(package_files::directory_handle(
                    bundle.parent().ok_or("缺少插件目录")?,
                )?);
                let mut file = package_files::file_handle(&bundle)?;
                if file.metadata()?.len() == entry.size && hash(&mut file)? == digest {
                    retained = Some(file);
                }
            }
            if retained.is_none() {
                self.0.insert(digest.to_owned(), path.to_owned());
                return Ok(false);
            }
        }
        let mut duplicate = package_files::open_for_discard(path, false)?;
        if hash(&mut duplicate)? != digest {
            return Ok(false);
        }
        package_files::dispose(duplicate)?;
        drop(retained);
        Ok(true)
    }

    pub(super) fn process(
        &mut self,
        catalog: &Catalog,
        db: &mut Connection,
        path: &Path,
        digest: &str,
    ) -> bool {
        let success = if crate::installation::switchable() {
            "update_removed"
        } else {
            "duplicate_removed"
        };
        let (stage, detail) = match self.retire(catalog, db, path, digest) {
            Ok(false) => return false,
            Ok(true) => (success, String::from("committed")),
            Err(e) => ("cleanup_deferred", diagnostic(&e.to_string())),
        };
        let _ = catalog.log_debug_update(digest, None, stage, &detail);
        stage == success
    }
}

// Offline maintenance never queues imports or starts plugin processes.
pub(crate) fn clean_current() -> CatalogResult<(usize, usize)> {
    let app = crate::installation::current()?;
    if !crate::installation::switchable()
        || !app.profile.join("Data/Platform/platform.sqlite").is_file()
        || app
            .directory
            .join(crate::host_update::WORK)
            .join("pending")
            .try_exists()?
        || app
            .profile
            .join("Data/Platform")
            .join(crate::host_update::PROFILE_PENDING)
            .try_exists()?
    {
        return Err("请先完成更新，并在已有资料库的免安装版中运行维护".into());
    }
    let root = &app.profile;
    super::super::inspect_profile(root, true)?;
    let catalog = Catalog::open(root)?;
    let programs = catalog.retire_upgraded_programs()?;
    let entries = official::bundled()?;
    let mut archives = catalog.retire_bundled(&entries)?;
    let inbox = root.join("Updates");
    let Some(_inbox) = package_files::existing_directory(&inbox)? else {
        return Ok((programs, archives));
    };
    let mut db = catalog.connection()?;
    if !db.table_exists(None, "debug_update_receipts")? {
        return Ok((programs, archives));
    }
    let mut copies = Copies::default();
    for entry in fs::read_dir(inbox)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_file()
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
            && let Ok(digest) = package_files::file_handle(&path).and_then(|mut f| hash(&mut f))
            && copies.process(&catalog, &mut db, &path, &digest)
        {
            archives += 1;
        }
    }
    Ok((programs, archives))
}
