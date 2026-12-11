use super::{Catalog, CatalogResult, UpgradePreview, archive::PackageZip, package_files};
use lesportal_protocol::Manifest;
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
    FileBasicInfo, GetFileInformationByHandleEx,
};

pub(crate) struct Candidate {
    pub preview: UpgradePreview,
    pub digest: String,
    pub review: Option<&'static str>,
    // Keep the checked source fixed until the library accepts or defers this preview.
    _guards: [File; 2],
}

pub(super) fn record(
    db: &Connection,
    digest: &str,
    id: Option<&str>,
    status: &str,
    detail: &str,
) -> rusqlite::Result<()> {
    db.execute("INSERT INTO debug_update_receipts(archive_sha256,plugin_id,status,detail) VALUES(?1,?2,?3,?4)
        ON CONFLICT(archive_sha256) DO UPDATE SET status=excluded.status,detail=excluded.detail",
        params![digest,id,status,detail])?;
    Ok(())
}

impl Catalog {
    pub(crate) fn finish_debug_archive(
        &self,
        digest: &str,
        id: Option<&str>,
        status: &str,
        detail: &str,
    ) -> Result<(), String> {
        let result = (|| -> CatalogResult<()> {
            record(&self.connection()?, digest, id, status, detail)?;
            self.log_debug_update(digest, id, status, detail)?;
            Ok(())
        })();
        result.map_err(|e| e.to_string())
    }

    pub(crate) fn log_debug_update(
        &self,
        digest: &str,
        id: Option<&str>,
        stage: &str,
        detail: &str,
    ) -> io::Result<()> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        crate::platform_log::append(
            self.platform_dir(),
            "debug-plugin-updates.log",
            "debug-plugin-updates.log.1",
            b"LesPortal debug plugin updates v1\n",
            &format!(
                "time_unix_ms={stamp} archive_sha256={digest} plugin={} stage={stage} detail={detail}\n",
                id.unwrap_or("-")
            ),
        )
    }
}

// Validation and runtime errors may include user paths or plugin-provided text.
// Use fixed categories for local logs. The live preview retains the original error.
pub(crate) fn diagnostic(message: &str) -> String {
    let category = [
        ("CRC", "zip_crc"),
        ("目录尾部", "zip_incomplete"),
        ("ZIP 文件大小", "zip_size"),
        ("中央目录", "zip_central_directory"),
        ("分卷", "zip_format"),
        ("ZIP 本地", "zip_local_header"),
        ("ZIP 数据越界", "zip_data_bounds"),
        ("重复或不安全", "unsafe_member_name"),
        ("清单声明的文件集合", "undeclared_members"),
        ("恰好有一份 manifest", "manifest_count"),
        ("不支持加密、链接", "unsupported_member"),
        ("ZIP 资源缺失", "missing_resource"),
        ("ZIP", "zip_layout"),
        ("SHA-256", "content_hash"),
        ("MANIFEST_INVALID", "manifest_contract"),
        ("JSON", "manifest_json"),
        ("expected", "manifest_json"),
        ("PE", "executable_format"),
        ("架构", "executable_target"),
        ("资源", "resource_validation"),
        ("依赖", "dependency"),
        ("迁移", "migration"),
        ("握手", "handshake"),
        ("注册", "registration"),
        ("进程", "process_state"),
        ("恢复点", "recovery_point"),
        ("版本", "version"),
        ("database", "database"),
        ("重解析", "unsafe_path"),
        ("读取", "read"),
    ]
    .into_iter()
    .find(|(pattern, _)| message.contains(pattern))
    .map_or("validation_or_io", |(_, code)| code);
    let os_code = message.split("os error ").nth(1).map(|tail| {
        tail.chars()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
    });
    match os_code.filter(|s| !s.is_empty()) {
        Some(code) => format!("{category} system_code={code}"),
        None => category.into(),
    }
}

fn review_change(old: &Manifest, new: &Manifest, enabled: bool) -> Option<&'static str> {
    if !enabled {
        // Even a private migration probe executes the candidate executable.
        return Some("对应的插件尚未启用，升级探活需要执行许可");
    }
    if new.publisher != old.publisher {
        return Some("发布者已变更");
    }
    if new
        .requested_permissions
        .iter()
        .any(|p| !old.requested_permissions.contains(p))
    {
        return Some("新增了请求权限");
    }
    if new
        .roles
        .iter()
        .any(|r| r == "backgroundServices" && !old.roles.contains(r))
    {
        return Some("新增了后台服务角色");
    }
    if old.runtime.is_some() && new.runtime.is_none() {
        return Some("改为启用时自动启动");
    }
    let high_risk = |risk: &str| matches!(risk, "privileged" | "destructive");
    for action in &new.actions {
        let before = old.actions.iter().find(|a| a.action_id == action.action_id);
        let increased_visibility =
            action.visibility == "public" && before.is_none_or(|a| a.visibility != "public");
        let changed_class = before.is_some_and(|a| high_risk(&a.risk) != high_risk(&action.risk));
        if changed_class || (increased_visibility && high_risk(&action.risk)) {
            return Some("更改了动作的高风险执行范围");
        }
    }
    None
}

// A completed stamp avoids rehashing large, unchanged ZIPs on each idle tick.
// The durable identity across file names and restarts is the SHA-256 of the locked bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    size: u64,
    modified: u64,
    created: u64,
    changed: i64,
}

struct Seen {
    stamp: Stamp,
    handled: bool,
    plugin: Option<String>,
}

impl Seen {
    fn new(stamp: Stamp) -> Self {
        Self {
            stamp,
            handled: false,
            plugin: None,
        }
    }
}

#[derive(Default)]
pub(crate) struct Scanner {
    observed: BTreeMap<PathBuf, Seen>,
    read_errors: BTreeMap<PathBuf, String>,
    initialized: bool,
}

impl Scanner {
    fn log_read_error(
        &mut self,
        catalog: &Catalog,
        path: &Path,
        error: &io::Error,
    ) -> io::Result<()> {
        let detail = format!("system_code={:?}", error.raw_os_error());
        if self.read_errors.get(path) != Some(&detail) {
            catalog.log_debug_update("-", None, "open_file", &detail)?;
            self.read_errors.insert(path.to_owned(), detail);
        }
        Ok(())
    }

    pub(crate) fn scan(
        &mut self,
        catalog: &Catalog,
        directory: &Path,
        blocked: &BTreeSet<String>,
    ) -> CatalogResult<Option<Candidate>> {
        let dir_guard = package_files::ensure_directory(directory)?;
        let db = catalog.connection()?;
        if !self.initialized {
            // This table exists only in an explicitly started development profile.
            db.execute_batch("CREATE TABLE IF NOT EXISTS debug_update_receipts(
                archive_sha256 TEXT PRIMARY KEY, plugin_id TEXT, status TEXT NOT NULL, detail TEXT NOT NULL,
                received_at INTEGER NOT NULL DEFAULT(unixepoch()))")?;
            self.initialized = true;
        }
        let mut paths = BTreeSet::new();
        for item in fs::read_dir(directory)? {
            let entry = item?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let path = entry.path();
            if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
            {
                paths.insert(path);
            }
        }
        self.observed.retain(|path, _| paths.contains(path));
        self.read_errors.retain(|path, _| paths.contains(path));
        for path in paths {
            // Windows denies this handle while *any* writer owns the file, including
            // a paused Explorer copy. The handle also denies future writes and renames.
            let mut file = match OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&path)
            {
                Ok(file) => file,
                Err(e) if matches!(e.raw_os_error(), Some(2 | 32 | 33)) => continue,
                Err(e) => {
                    self.log_read_error(catalog, &path, &e)?;
                    continue;
                }
            };
            self.read_errors.remove(&path);
            let locked = file.metadata()?;
            if !locked.is_file() || locked.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                continue;
            }
            // NTFS change time also catches a same-name, same-size copy that preserves its mtime.
            let mut basic = FILE_BASIC_INFO::default();
            let _ = unsafe {
                GetFileInformationByHandleEx(
                    file.as_raw_handle(),
                    FileBasicInfo,
                    (&raw mut basic).cast(),
                    size_of::<FILE_BASIC_INFO>() as u32,
                )
            };
            let stamp = Stamp {
                size: locked.len(),
                modified: locked.last_write_time(),
                created: locked.creation_time(),
                changed: basic.ChangeTime,
            };
            let seen = match self.observed.entry(path.clone()) {
                Entry::Vacant(entry) => {
                    entry.insert(Seen::new(stamp));
                    continue;
                }
                Entry::Occupied(entry) => entry.into_mut(),
            };
            if seen.stamp != stamp {
                *seen = Seen::new(stamp);
                continue;
            }
            if seen.handled || seen.plugin.as_ref().is_some_and(|id| blocked.contains(id)) {
                continue;
            }
            if stamp.size > super::archive::LIMIT {
                catalog.log_debug_update(
                    "-",
                    None,
                    "inspect_failed",
                    &format!("zip_size bytes={}", stamp.size),
                )?;
                seen.handled = true;
                continue;
            }
            let mut hash = Sha256::new();
            let mut bytes = [0; 64 * 1024];
            loop {
                let size = file.read(&mut bytes)?;
                if size == 0 {
                    break;
                }
                hash.update(&bytes[..size]);
            }
            let digest = format!("{:x}", hash.finalize());
            let done: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM debug_update_receipts WHERE archive_sha256=?1)",
                [&digest],
                |row| row.get(0),
            )?;
            if done {
                seen.handled = true;
                continue;
            }
            let manifest = match PackageZip::open(&path).and_then(|mut zip| zip.manifest()) {
                Ok((_, manifest)) => manifest,
                Err(error) => {
                    catalog.finish_debug_archive(
                        &digest,
                        None,
                        "inspect_failed",
                        &diagnostic(&error.to_string()),
                    )?;
                    seen.handled = true;
                    continue;
                }
            };
            let id = &manifest.plugin_id;
            seen.plugin = Some(id.clone());
            if blocked.contains(id) {
                continue;
            }
            let old: Option<(Vec<u8>, String)> = db
                .query_row(
                    "SELECT manifest,content_hash FROM installations WHERE plugin_id=?1 AND state='installed'",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                ).optional()?;
            let Some((old, old_hash)) = old else {
                catalog.finish_debug_archive(&digest, Some(id), "ignored", "not_installed")?;
                seen.handled = true;
                continue;
            };
            let old = Manifest::parse(&old)?;
            if !manifest.version_precedence(&old)?.is_gt() {
                catalog.finish_debug_archive(&digest, Some(id), "ignored", "version_not_higher")?;
                seen.handled = true;
                continue;
            }
            match catalog.preview_upgrade(Some(id), &path) {
                Ok(preview) if preview.old_hash != old_hash => continue,
                Ok(preview) => {
                    let review = review_change(&old, &manifest, preview.was_enabled);
                    return Ok(Some(Candidate {
                        preview,
                        review,
                        digest,
                        _guards: [dir_guard, file],
                    }));
                }
                Err(error) => {
                    catalog.finish_debug_archive(
                        &digest,
                        Some(id),
                        "verify_failed",
                        &diagnostic(&error),
                    )?;
                    seen.handled = true;
                }
            }
        }
        Ok(None)
    }
}
