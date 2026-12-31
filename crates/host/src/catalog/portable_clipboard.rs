//! Rebase only the screen recorder's managed copies in clipboard history v1 or v2.
//! The original path is a string to match, never a file to probe or open.
use super::{Catalog, CatalogResult, package_files, validate_database_paths};
use crate::installation::check_profile_file;
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use sha2::{Digest, Sha256};
use std::{
    fs::OpenOptions,
    os::windows::fs::OpenOptionsExt,
    path::{Component, Path, Prefix},
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

const RECORDER: &str = "org.lesportal.screenshot";

impl Catalog {
    pub(super) fn relocate_clipboard(&self) -> CatalogResult<()> {
        let data = package_files::data_directory(&self.plugin_data, "org.lesportal.clipboard");
        let history = data.join("history");
        let Some(_data) = package_files::existing_directory(&data)? else {
            return Ok(());
        };
        let Some(_history) = package_files::existing_directory(&history)? else {
            return Ok(());
        };
        let path = history.join("history.sqlite3");
        if !path.try_exists()? {
            return Ok(());
        }
        // Avoid a history scan at every startup. Record the location only
        // after committing the repair, without storing another absolute path.
        let db = self.connection()?;
        let stamp = format!("{:x}", Sha256::digest(path.as_os_str().as_encoded_bytes()));
        if db.query_row(
            "SELECT EXISTS(SELECT 1 FROM desktop_preferences
             WHERE name='clipboard_cache_root' AND value=?1)",
            [&stamp],
            |row| row.get::<_, bool>(0),
        )? {
            return Ok(());
        }
        validate_database_paths(&path, true)?;
        for suffix in ["-journal", "-wal", "-shm"] {
            let sidecar = history.join(format!("history.sqlite3{suffix}"));
            if sidecar.try_exists()? {
                check_profile_file(&package_files::file_handle(&sidecar)?)?;
            }
        }
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)?;
        check_profile_file(&file)?;
        let mut clipboard = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        clipboard.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA secure_delete=ON;")?;
        let tx = clipboard.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version = tx.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?;
        // v2 adds a cloud restriction. Rebase only the file list and its identity.
        if !matches!(version, 1 | 2)
            || tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='trigger')",
                [],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err("无法识别剪贴板历史格式".into());
        }
        let rows = tx
            .prepare("SELECT id,files FROM entries WHERE kind=3 AND instr(files,'record-')>0")?
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let recorder = package_files::data_directory(&self.plugin_data, RECORDER);
        for (id, files) in rows {
            let mut paths: Vec<String> = serde_json::from_str(&files)?;
            let mut changed = false;
            for value in &mut paths {
                if let Some(target) = managed_copy(&recorder, Path::new(value))
                    && *value != target
                {
                    *value = target;
                    changed = true;
                }
            }
            if changed {
                let updated = serde_json::to_string(&paths)?;
                if tx.execute(
                    "UPDATE entries SET files=?2,identity=?3 WHERE id=?1 AND kind=3 AND identity=?4",
                    params![id, updated, identity(&updated), identity(&files)],
                )? != 1
                {
                    return Err("剪贴板文件记录校验失败".into());
                }
            }
        }
        tx.commit()?;
        db.execute(
            "INSERT INTO desktop_preferences(name,value) VALUES('clipboard_cache_root',?1)
             ON CONFLICT(name) DO UPDATE SET value=excluded.value",
            [&stamp],
        )?;
        Ok(())
    }
}

// Same file-list discriminator and JSON representation as clipboard::data.
fn identity(files: &str) -> Vec<u8> {
    Sha256::new()
        .chain_update([1])
        .chain_update(files.as_bytes())
        .finalize()
        .to_vec()
}

fn managed_copy(recorder: &Path, old: &Path) -> Option<String> {
    if !old.is_absolute()
        || !matches!(old.components().next()?, Component::Prefix(p)
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    {
        return None;
    }
    let name = old.file_name()?.to_str()?;
    let token = name.strip_prefix("record-")?.strip_suffix(".mp4")?;
    let recordings = old.parent()?;
    let cache = recordings.parent()?;
    if token.len() != 12
        || !token.bytes().all(|b| b.is_ascii_alphanumeric())
        || recordings.file_name()? != "recordings"
        || cache.file_name()? != "cache"
    {
        return None;
    }
    let dir = cache.parent()?;
    let (plugin, generation) = if dir.parent()?.file_name()? == "generations" {
        (dir.parent()?.parent()?, dir.file_name()?.to_str()?)
    } else {
        (dir, "")
    };
    if plugin.file_name()? != recorder.file_name()?
        || !plugin
            .parent()?
            .file_name()?
            .eq_ignore_ascii_case("plugins")
        || !plugin
            .parent()?
            .parent()?
            .file_name()?
            .eq_ignore_ascii_case("data")
    {
        return None;
    }
    // generation_directory validates UUIDs and pins each component. Missing
    // cache entries are normal after cleanup and keep their old reference.
    let (current, _guards) =
        package_files::generation_directory(recorder.parent()?, RECORDER, generation, false)
            .ok()?;
    let cache = current.join("cache");
    let _cache = package_files::directory_handle(&cache).ok()?;
    let recordings = cache.join("recordings");
    let _recordings = package_files::directory_handle(&recordings).ok()?;
    let target = recordings.join(name);
    check_profile_file(&package_files::file_handle(&target).ok()?).ok()?;
    let text = target.to_str()?;
    Some(text.strip_prefix(r"\\?\").unwrap_or(text).to_owned())
}
