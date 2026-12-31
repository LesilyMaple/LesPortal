//! Restore points live under App/Runtime and belong to one program and library.
use super::{PLATFORM, index::VERSION};
use crate::{
    catalog::{self, CatalogResult as Result},
    installation::Installation,
    private_data,
};
use rusqlite::{Connection, OpenFlags, backup::Progress};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read, Write},
    os::windows::fs::MetadataExt,
    path::Path,
};
pub(super) const EXE: &str = "LesPortal.exe";
const DB: &str = "platform.sqlite";
const RESOURCES: &str = "App/Resources";
const LICENSE: &str = "App/Resources/LICENSE";
const NOTICES: &str = "App/Resources/THIRD-PARTY";
const OWNER: &str = "host-update.owner";

#[derive(Serialize, Deserialize)]
pub(super) struct Point {
    pub version: String,
    pub successor: String,
    identity: String,
    owner: String,
    program: String,
    database: String,
}

pub(super) fn save<T: Serialize>(path: &Path, data: &T) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().ok_or("缺少备份目录")?)?;
    file.write_all(&private_data::seal(&serde_json::to_vec(data)?)?)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}
pub(super) fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let mut data = Vec::new();
    catalog::update_file(path)?
        .take(65536)
        .read_to_end(&mut data)?;
    Ok(serde_json::from_slice(&private_data::open(&data)?)?)
}
pub(super) fn identity(dir: &Path, platform: &Path) -> Result<String> {
    let mut sha = Sha256::new();
    for path in [dir, platform] {
        sha.update(path.canonicalize()?.as_os_str().as_encoded_bytes());
        sha.update([0]);
        sha.update(fs::metadata(path)?.creation_time().to_le_bytes());
    }
    Ok(format!("{:x}", sha.finalize()))
}

// Reopening the library in a different program tree invalidates the old
// recovery point even if the user later switches back to the original tree.
// Bind only libraries that have actually participated in a Host update.
#[derive(Serialize, Deserialize)]
struct Binding {
    identity: String,
    token: String,
}

fn bind(dir: &Path, platform: &Path) -> Result<Binding> {
    let path = platform.join(OWNER);
    let identity = identity(dir, platform)?;
    if path.try_exists()?
        && let Ok(existing) = read::<Binding>(&path)
        && existing.identity == identity
    {
        return Ok(existing);
    }
    let binding = Binding {
        identity,
        token: uuid::Uuid::new_v4().to_string(),
    };
    save(&path, &binding)?;
    Ok(binding)
}

pub(crate) fn bind_profile(app: &Installation) -> io::Result<()> {
    let platform = app.profile.join(PLATFORM);
    if platform.join(OWNER).try_exists()? {
        bind(&app.directory, &platform).map_err(io::Error::other)?;
    }
    Ok(())
}

pub(super) fn hash_file(path: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut catalog::update_file(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

fn collect(root: &Path, dest: Option<&Path>, path: &Path, sha: &mut Sha256) -> Result<()> {
    let src = root.join(path);
    let info = fs::symlink_metadata(&src)?;
    if info.is_dir() {
        let _guard = catalog::profile_directory(&src)?;
        if path.components().count() > 32 {
            return Err("许可目录嵌套过深".into());
        }
        if let Some(dir) = dest {
            fs::create_dir(dir.join(path))?;
        }
        let mut entries = fs::read_dir(&src)?.collect::<io::Result<Vec<_>>>()?;
        entries.sort_by_key(|e| e.file_name());
        for child in entries {
            collect(root, dest, &path.join(child.file_name()), sha)?;
        }
    } else {
        let mut input = catalog::update_file(&src)?;
        sha.update(path.as_os_str().as_encoded_bytes());
        sha.update([0]);
        sha.update(input.metadata()?.len().to_le_bytes());
        let mut output = dest
            .map(|d| fs::File::create_new(d.join(path)))
            .transpose()?;
        let mut buf = [0u8; 65536];
        loop {
            let n = input.read(&mut buf)?;
            if n == 0 {
                break;
            }
            sha.update(&buf[..n]);
            if let Some(out) = &mut output {
                out.write_all(&buf[..n])?;
            }
        }
        if let Some(file) = output {
            file.sync_all()?;
        }
    }
    Ok(())
}

fn program(dir: &Path, dest: Option<&Path>) -> Result<String> {
    let _guard = catalog::profile_directory(dir)?;
    let _app = catalog::profile_directory(&dir.join("App"))?;
    let _resources = catalog::profile_directory(&dir.join(RESOURCES))?;
    if let Some(target) = dest {
        fs::create_dir(target.join("App"))?;
        fs::create_dir(target.join(RESOURCES))?;
    }
    let mut sha = Sha256::new();
    for item in [EXE, LICENSE, NOTICES] {
        collect(dir, dest, Path::new(item), &mut sha)?;
    }
    Ok(format!("{:x}", sha.finalize()))
}

pub(super) fn database(platform: &Path, target: &Path) -> Result<()> {
    let source = platform.join(DB);
    let db = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.backup("main", target, None::<fn(Progress)>)?;
    let check = Connection::open_with_flags(target, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    if check.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))? != "ok" {
        return Err("数据库恢复点验证失败".into());
    }
    Ok(())
}
pub(super) fn snapshot(dir: &Path, platform: &Path, target: &Path, successor: &str) -> Result<()> {
    let contents = program(dir, Some(target))?;
    if contents != program(target, None)? {
        return Err("旧程序备份验证失败".into());
    }
    database(platform, &target.join(DB))?;
    let binding = bind(dir, platform)?;
    let point = Point {
        version: VERSION.into(),
        successor: successor.into(),
        identity: binding.identity,
        owner: binding.token,
        program: contents,
        database: hash_file(&target.join(DB))?,
    };
    save(&target.join("point"), &point)
}

// Only detach a recognizable, ordinary recovery directory. No data from an
// unauthenticated point is ever used to replace the program or database.
pub(super) fn check_layout(source: &Path) -> Result<()> {
    let _pin = catalog::profile_directory(source)?;
    for name in ["point", DB, EXE] {
        catalog::update_file(&source.join(name))?;
    }
    let _app = catalog::profile_directory(&source.join("App"))?;
    catalog::profile_directory(&source.join(RESOURCES))?;
    Ok(())
}

pub(super) fn check_slot(source: &Path) -> Result<Point> {
    let _point = catalog::profile_directory(source)?;
    read(&source.join("point"))
}

pub(super) fn point(dir: &Path, platform: &Path, source: &Path) -> Result<Point> {
    let point = check_slot(source)?;
    let binding: Binding = read(&platform.join(OWNER))?;
    if point.identity != identity(dir, platform)?
        || binding.identity != point.identity
        || binding.token != point.owner
    {
        return Err("恢复点属于其他程序或数据目录".into());
    }
    Ok(point)
}

pub(super) fn prepare_restore(
    dir: &Path,
    platform: &Path,
    source: &Path,
    stage: &Path,
    manual: bool,
) -> Result<String> {
    let point = point(dir, platform, source)?;
    if (manual && point.successor != VERSION)
        || program(source, Some(stage))? != point.program
        || program(stage, None)? != point.program
        || hash_file(&source.join(DB))? != point.database
    {
        return Err("无法验证恢复点，请使用完整发行包修复。".into());
    }
    Ok(point.version)
}

// Replace files on one volume. The EXE is replaced last, with no interval in
// which the normal application entry point is absent.
pub(super) fn install(dir: &Path, stage: &Path) -> Result<()> {
    let _resources = catalog::profile_directory(&dir.join(RESOURCES))?;
    let retired = tempfile::tempdir_in(stage)?;
    let retired_notices = retired.path().join("THIRD-PARTY");
    let old = dir.join(NOTICES);
    if old.try_exists()? {
        let _ = catalog::profile_directory(&old)?;
        fs::rename(&old, &retired_notices)?;
    }
    if let Err(e) = fs::rename(stage.join(NOTICES), &old) {
        let _ = fs::rename(&retired_notices, &old);
        return Err(e.into());
    }
    for name in [LICENSE, EXE] {
        fs::rename(stage.join(name), dir.join(name))?;
    }
    Ok(())
}

pub(super) fn restore_database(platform: &Path, source: &Path, manual: bool) -> Result<()> {
    let snapshot = source.join(DB);
    let mut db = Connection::open_with_flags(platform.join(DB), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    if manual {
        // Keep new bindings and settings when the previous Host uses the same schema.
        let old = Connection::open_with_flags(&snapshot, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let schema =
            |db: &Connection| db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0));
        if schema(&old)? == schema(&db)? {
            return Ok(());
        }
        // An older database must never be paired with different plugin binaries.
        let installed = |conn: &Connection| -> rusqlite::Result<Vec<(String, String)>> {
            conn.prepare("SELECT plugin_id,content_hash FROM installations ORDER BY plugin_id")?
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect()
        };
        if installed(&old)? != installed(&db)? {
            return Err("插件版本已改变，不能安全恢复旧数据库。".into());
        }
    }
    db.restore("main", &snapshot, None::<fn(Progress)>)?;
    Ok(())
}
