//! First-run setup, release previews and verified plugin downloads.
use std::collections::{BTreeMap, btree_map};
use std::io::{self, Read, Seek, SeekFrom};

use lesportal_protocol::Manifest;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use sha2::{Digest, Sha256};

use super::{
    Catalog, CatalogResult, InstalledPackage, StagedPackage, archive::PackageZip, package_files,
};
use crate::official::{Entry, github::Release, package};

pub(super) fn initialize(db: &Connection, fresh_release: bool) -> CatalogResult<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS official_setup(
             singleton INTEGER PRIMARY KEY CHECK(singleton=1),
             phase TEXT NOT NULL CHECK(phase IN ('pending','choice'))
         );
         CREATE TABLE IF NOT EXISTS official_content(
             content_hash TEXT PRIMARY KEY,
             plugin_id TEXT NOT NULL,
             version TEXT NOT NULL
         );",
    )?;
    if fresh_release {
        db.execute("INSERT INTO official_setup VALUES(1,'pending')", [])?;
    }
    Ok(())
}

// Manual imports and the update inbox use canonical absolute paths. Only a
// package verified against a signed index receives this content-bound source.
const SOURCE: &str = "官方/";

// Align blocks from EOF so the entire ZIP trailer fits in the first request.
// Even a sparse or malformed directory can fetch at most 12 blocks (1.5 MiB).
struct ReleaseReader<'a> {
    release: &'a Release,
    position: u64,
    blocks: BTreeMap<u64, Vec<u8>>,
}

impl Seek for ReleaseReader<'_> {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let next = match from {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(n) => self.position.checked_add_signed(n),
            SeekFrom::End(n) => self.release.size.checked_add_signed(n),
        };
        self.position = next
            .filter(|&n| n <= self.release.size)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "插件包读取位置越界。"))?;
        Ok(self.position)
    }
}

impl Read for ReleaseReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        const BLOCK: u64 = 128 * 1024;
        let remaining = self.release.size - self.position;
        if buf.is_empty() || remaining == 0 {
            return Ok(0);
        }
        let end = self.release.size - (remaining - 1) / BLOCK * BLOCK;
        let start = end.saturating_sub(BLOCK);
        let full = self.blocks.len() >= 12;
        let block = match self.blocks.entry(start) {
            btree_map::Entry::Occupied(cached) => cached.into_mut(),
            btree_map::Entry::Vacant(missing) => {
                if full {
                    return Err(io::Error::other(
                        "插件包目录或清单超过在线检查限制，请手动导入。",
                    ));
                }
                let bytes = self
                    .release
                    .read_range(start, end - 1)
                    .map_err(io::Error::other)?;
                missing.insert(bytes)
            }
        };
        let offset = (self.position - start) as usize;
        let count = (&block[offset..]).read(buf)?;
        self.position += count as u64;
        Ok(count)
    }
}

impl Release {
    /// A preview is only used to select candidates. Installation still requires
    /// the complete ZIP and its SHA-256, checked again by stage_download.
    pub(crate) fn read_manifest(&self, id: &str) -> Result<Option<Manifest>, String> {
        let read = || -> CatalogResult<Option<Manifest>> {
            let reader = ReleaseReader {
                release: self,
                position: 0,
                blocks: BTreeMap::new(),
            };
            let mut zip = PackageZip::from_reader(reader, self.size)?;
            let (_, manifest) = zip.manifest()?;
            if manifest.plugin_id != id && !self.names_plugin(id) {
                // Shared repositories may contain a lone unversioned ZIP
                // for a different plugin, or plugins with the same short ID.
                return Ok(None);
            }
            if manifest.plugin_id != id || manifest.version != self.version {
                return Err("插件 ID 或版本与更新信息不符。".into());
            }
            zip.check_files(&manifest)?;
            Ok(Some(manifest))
        };
        read().map_err(|e| e.to_string())
    }
}

impl InstalledPackage {
    pub(crate) fn catalog_source_hash(&self) -> Option<&str> {
        self.source.strip_prefix(SOURCE)
    }

    pub(crate) fn downloaded_upgrade(
        &self,
        staged: &StagedPackage,
    ) -> Result<super::UpgradePreview, String> {
        super::upgrade::preview(self, staged).map_err(|e| format!("检查升级包失败：{e}"))
    }
}

fn insert_identity(db: &Connection, entry: &Entry) -> rusqlite::Result<usize> {
    db.execute(
        "INSERT OR IGNORE INTO official_content(content_hash,plugin_id,version)
         VALUES(?1,?2,?3)",
        [&entry.content_hash, &entry.plugin_id, &entry.version],
    )
}

impl Catalog {
    // A hot installation needs one cache entry, not the complete history.
    pub(crate) fn remember_verified_content(&self, entry: &Entry) -> CatalogResult<()> {
        let db = self.connection()?;
        insert_identity(&db, entry)?;
        Ok(())
    }

    /// Keep the signed content identities across index changes. A local ZIP
    /// or inbox upgrade can match without rewriting the user's trusted source.
    pub(crate) fn remember_official(
        &self,
        entries: &[Entry],
    ) -> Result<BTreeMap<String, (String, String)>, String> {
        let run = || -> CatalogResult<_> {
            let mut db = self.connection()?;
            let tx = db.transaction()?;
            for entry in entries {
                insert_identity(&tx, entry)?;
            }
            tx.commit()?;
            let mut query =
                db.prepare("SELECT content_hash,plugin_id,version FROM official_content")?;
            let rows = query.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?;
            Ok(rows.collect::<rusqlite::Result<BTreeMap<_, _>>>()?)
        };
        run().map_err(|e| format!("记录官方插件身份失败：{e}"))
    }

    pub(crate) fn stage_official(&self, entry: &Entry) -> Result<StagedPackage, String> {
        let mut staged = self.stage_download(
            &entry.plugin_id,
            &entry.version,
            entry.size,
            &entry.sha256,
            |path| package(entry, path),
        )?;
        if staged.hash != entry.content_hash {
            return Err("插件内容与签名目录不符。".into());
        }
        staged.source = format!("{SOURCE}{}", staged.hash);
        Ok(staged)
    }

    pub(crate) fn stage_github(
        &self,
        id: &str,
        release: &Release,
    ) -> Result<StagedPackage, String> {
        let mut staged = self.stage_download(
            id,
            &release.version,
            release.size,
            &release.sha256,
            |path| release.download(path),
        )?;
        staged.source = format!("https://github.com/{}", release.repository);
        Ok(staged)
    }

    fn stage_download(
        &self,
        id: &str,
        version: &str,
        size: u64,
        sha256: &str,
        download: impl FnOnce(&std::path::Path) -> Result<(), String>,
    ) -> Result<StagedPackage, String> {
        let run = || -> CatalogResult<_> {
            let temp = tempfile::tempdir()?;
            let _guard = package_files::directory_handle(temp.path())?;
            let path = temp.path().join("plugin.zip");
            download(&path)?;

            // Bind the verified digest to the same ZIP throughout extraction.
            let mut file = package_files::file_handle(&path)?;
            if file.metadata()?.len() != size {
                return Err("插件包大小已改变，请重新获取。".into());
            }
            let mut hash = Sha256::new();
            let mut buffer = [0; 64 * 1024];
            loop {
                let size = file.read(&mut buffer)?;
                if size == 0 {
                    break;
                }
                hash.update(&buffer[..size]);
            }
            if format!("{:x}", hash.finalize()) != sha256 {
                return Err("插件包校验失败，请重新获取。".into());
            }
            let staged = self.stage_install(&path)?;
            let manifest = &staged.manifest;
            if manifest.plugin_id != id || manifest.version != version {
                return Err("插件 ID 或版本与更新信息不符。".into());
            }
            if let Some(reason) = manifest.platform_issue() {
                return Err(reason.into());
            }
            Ok(staged)
        };
        run().map_err(|e| e.to_string())
    }

    /// Called before admitting any commands. The same transaction publishes
    /// every disabled installation and advances to the durable selection step.
    pub(crate) fn prepare_official(&self, entries: &[Entry]) -> Result<bool, String> {
        let run = || -> CatalogResult<bool> {
            let mut db = self.connection()?;
            let phase: Option<String> = db
                .query_row("SELECT phase FROM official_setup", [], |r| r.get(0))
                .optional()?;
            match phase.as_deref() {
                Some("choice") => return Ok(true),
                Some("pending") => {}
                _ => return Ok(false),
            }
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let occupied: bool =
                tx.query_row("SELECT EXISTS(SELECT 1 FROM installations)", [], |r| {
                    r.get(0)
                })?;
            // A fresh library may be selected after this distribution consumed
            // its original ZIPs. Keep the signed identities, but do not request
            // a second install. A partial bundle still fails full staging.
            let index_only = entries.iter().all(|entry| {
                matches!(std::fs::symlink_metadata(entry.bundled_path()),
                    Err(e) if e.kind() == io::ErrorKind::NotFound)
            });
            if index_only || occupied {
                tx.execute("DELETE FROM official_setup WHERE phase='pending'", [])?;
                tx.commit()?;
                return Ok(false);
            }
            if entries.iter().any(|e| !e.compatible()) {
                return Err("随附插件不兼容，请重新获取完整发行包。".into());
            }
            let packages = entries
                .iter()
                .map(|entry| self.stage_official(entry))
                .collect::<Result<Vec<_>, _>>()?;
            for staged in &packages {
                self.install_in_transaction(&tx, staged)?;
            }
            tx.execute("UPDATE official_setup SET phase='choice'", [])?;
            tx.commit()?;
            Ok(true)
        };
        run().map_err(|e| format!("预装未完成：{e}"))
    }

    pub(crate) fn finish_official_setup(&self, ids: &[String]) -> Result<(), String> {
        let run = || -> CatalogResult<()> {
            let mut db = self.connection()?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if tx.execute("DELETE FROM official_setup WHERE phase='choice'", [])? != 1 {
                return Err("首次选择已完成，请到插件详情中启用。".into());
            }
            for id in ids {
                self.pinned_record(&tx, id, false)?.verify_entrypoint()?;
                if tx.execute(
                    "UPDATE installations SET enabled=1 WHERE plugin_id=?1 AND state='installed'
                     AND enabled=0 AND EXISTS (SELECT 1 FROM official_content AS c
                     WHERE c.plugin_id=?1 AND c.content_hash=installations.content_hash)",
                    [id],
                )? != 1
                {
                    return Err("插件状态已改变，请重新选择。".into());
                }
            }
            tx.commit()?;
            Ok(())
        };
        run().map_err(|e| format!("保存启用选择失败：{e}"))
    }
}
