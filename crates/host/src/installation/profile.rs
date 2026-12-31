//! Durable profile selection for the public ZIP entry point only.
use crate::catalog;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::{Component, Path, PathBuf, Prefix},
    time::{SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ, GetDriveTypeW, GetFileInformationByHandle,
};

pub(super) const TREES: [&str; 3] = ["Plugins", "Updates", "Data"];
const LOCATION: &str = "App/location.json";
const MAX_SETTING: u64 = 128 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Location {
    version: u8,
    profile: PathBuf,
}

pub(super) fn diagnostic(step: &'static str, error: &io::Error) {
    let code = error.raw_os_error();
    let line = format!(
        "time_unix_ms={} step={step} kind={:?} system_code={code:?}\n",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
        error.kind()
    );
    crate::plugin_process::host_log(format_args!("event=profile_error {line}"));
    if let Ok(exe) = std::env::current_exe()
        && let Some(program) = exe.parent()
        && let dir = program.join("App/Runtime")
        && let Ok(_pins) = pin(&dir)
    {
        let _ = crate::platform_log::append(
            &dir,
            "profile-switch.log",
            "profile-switch.log.1",
            b"LesPortal profile diagnostics v1\n",
            &line,
        );
    }
}

pub(super) fn checked<T>(result: catalog::CatalogResult<T>) -> io::Result<T> {
    result.map_err(|e| match e.downcast::<io::Error>() {
        Ok(e) => *e,
        Err(e) => io::Error::other(e),
    })
}

pub(super) fn present(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn file_info(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

pub(crate) fn ordinary(file: &File) -> io::Result<()> {
    let info = file_info(file)?;
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !file.metadata()?.is_file() {
        return Err(io::Error::other("数据文件不能是目录或重解析点"));
    }
    if info.nNumberOfLinks != 1 {
        return Err(io::Error::other("数据文件有多个硬链接，请选择独立目录"));
    }
    Ok(())
}

pub(crate) fn read(path: &Path) -> io::Result<Vec<u8>> {
    let file = checked(catalog::update_file(path))?;
    ordinary(&file)?;
    let mut bytes = Vec::new();
    file.take(MAX_SETTING + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_SETTING {
        return Err(io::Error::other("数据目录配置过大"));
    }
    Ok(bytes)
}

pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("缺少配置目录"))?;
    let _pin = checked(catalog::profile_directory(parent))?;
    if present(path)? {
        ordinary(&checked(catalog::update_file(path))?)?;
    }
    let mut temp = NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

fn key(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text).to_lowercase())
}

pub(super) fn same(a: &Path, b: &Path) -> bool {
    key(a) == key(b)
}

fn overlaps(a: &Path, b: &Path) -> bool {
    let (a, b) = (key(a), key(b));
    a.starts_with(&b) || b.starts_with(&a)
}

// Reject UNC, mapped network drives, parent traversal and paths crossing
// reparse points. Keep every checked ancestor open until the operation ends.
pub(super) fn pin(path: &Path) -> io::Result<Vec<File>> {
    let local = matches!(path.components().next(), Some(Component::Prefix(p))
        if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)));
    if !local || !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return Err(io::Error::other("请选择本机磁盘或移动磁盘上的完整目录"));
    }
    let mut parents = path.ancestors().collect::<Vec<_>>();
    let root = parents.pop().ok_or_else(|| io::Error::other("目录无效"))?;
    let drive = root
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect::<Vec<_>>();
    // DRIVE_REMOVABLE, DRIVE_FIXED
    if !matches!(unsafe { GetDriveTypeW(drive.as_ptr()) }, 2 | 3) {
        return Err(io::Error::other("数据目录必须在本机磁盘或移动磁盘上"));
    }
    parents
        .into_iter()
        .rev()
        .map(|dir| checked(catalog::profile_directory(dir)))
        .collect()
}

pub(super) fn separate(a: &Path, b: &Path) -> io::Result<()> {
    if overlaps(a, b) {
        return Err(io::Error::other("数据目录不能相同或互相包含"));
    }
    Ok(())
}

pub(super) fn validate(path: &Path, program: &Path) -> io::Result<Vec<File>> {
    let guards = pin(path)?;
    let canonical = path.canonicalize()?;
    let program = program.canonicalize()?;
    let default = same(&canonical, &program.join("UserData"));
    if canonical.parent().is_none() || (!default && overlaps(&canonical, &program)) {
        return Err(io::Error::other("请选择独立目录或程序旁的 UserData"));
    }
    for parent in canonical.ancestors().filter(|p| p.parent().is_some()) {
        if !same(parent, &canonical) && present(&parent.join("Data/Platform/platform.sqlite"))? {
            return Err(io::Error::other("不能使用另一份资料库的子目录"));
        }
        if !(default && same(parent, &program)) {
            for entry in [
                "LesPortal.exe",
                "lesportal-desktop.exe",
                "lesportal-debug.exe",
            ] {
                if present(&parent.join(entry))? {
                    return Err(io::Error::other("资料库不能与其他程序目录混用"));
                }
            }
        }
    }
    Ok(guards)
}

pub(super) fn populated(root: &Path) -> io::Result<bool> {
    for tree in TREES {
        if present(&root.join(tree))? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn require_empty(root: &Path) -> io::Result<()> {
    if fs::read_dir(root)?.next().transpose()?.is_some() {
        return Err(io::Error::other(
            "目标目录已有内容，请选择空目录。原数据不会被覆盖",
        ));
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Access {
    Startup,
    Source,
    Existing,
    Verify,
}

pub(super) fn inspect(root: &Path, access: Access) -> io::Result<Vec<File>> {
    let mut guards = Vec::new();
    for sub in [
        "Data",
        "Data/Platform",
        "Plugins",
        "Data/Plugins",
        "Updates",
    ] {
        let path = root.join(sub);
        if sub == "Updates" && !present(&path)? {
            continue;
        }
        guards.push(checked(catalog::profile_directory(&path))?);
    }
    if access != Access::Startup {
        require_recovered(root)?;
    }
    let source = access == Access::Source;
    if source {
        // Pin existing files without creating SQLite sidecars during the copy.
        let lock = root.join("Data/Platform/host.lock");
        if present(&lock)? {
            guards.push(checked(catalog::update_file(&lock))?);
        }
    }
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let path = root.join(format!("Data/Platform/platform.sqlite{suffix}"));
        if suffix.is_empty() || present(&path)? {
            let file = fs::OpenOptions::new()
                .read(true)
                .write(!source)
                .share_mode(FILE_SHARE_READ)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&path)
                .map_err(|e| {
                    io::Error::other(format!(
                        "无法打开数据库或日志文件，请检查权限和占用情况。{e}"
                    ))
                })?;
            ordinary(&file)?;
            if source {
                guards.push(file);
            }
        }
    }
    if !source {
        NamedTempFile::new_in(root.join("Data/Platform"))?;
        checked(catalog::inspect_profile(root, access == Access::Verify))?;
    }
    Ok(guards)
}

pub(super) fn require_recovered(root: &Path) -> io::Result<()> {
    if present(
        &root
            .join("Data/Platform")
            .join(crate::host_update::PROFILE_PENDING),
    )? {
        return Err(io::Error::other(
            "资料库有未完成的主程序更新，请从上次执行更新的程序目录启动并恢复",
        ));
    }
    Ok(())
}

fn location(path: &Path) -> io::Result<Location> {
    let value: Location = serde_json::from_slice(&read(path)?)?;
    if value.version != 1 {
        return Err(io::Error::other("无法识别数据目录配置版本"));
    }
    Ok(value)
}

pub(super) fn persist(program: &Path, target: &Path) -> io::Result<()> {
    let _pins = pin(&program.join("App"))?;
    let path = program.join(LOCATION);
    if same(
        &program.canonicalize()?.join("UserData"),
        &target.canonicalize()?,
    ) {
        if present(&path)? {
            ordinary(&checked(catalog::update_file(&path))?)?;
            fs::remove_file(path)?;
        }
        return Ok(());
    }
    atomic_write(
        &path,
        &serde_json::to_vec(&Location {
            version: 1,
            profile: target.to_owned(),
        })?,
    )
}

// Only a new default profile may be created implicitly. Never silently
// replace a disconnected or damaged custom library with an empty one.
pub(super) fn resolve(program: &Path, selected: Option<&Path>) -> io::Result<(PathBuf, bool)> {
    let _app = pin(&program.join("App"))?;
    let marker = program.join(LOCATION);
    let (path, default) = if let Some(target) = selected {
        (target.to_owned(), false)
    } else if present(&marker)? {
        (location(&marker)?.profile, false)
    } else {
        let path = program.join("UserData");
        if !present(&path)? {
            if std::env::var_os("LESPORTAL_UPDATE_HEALTH").is_some() {
                return Err(io::Error::other("更新后未找到原资料库"));
            }
            fs::create_dir(&path)?;
        }
        (path, true)
    };
    let _pins = validate(&path, program).map_err(|error| {
        if !default && error.kind() == io::ErrorKind::NotFound {
            io::Error::other("未找到指定资料库，请接入原磁盘或重新选择资料库")
        } else {
            error
        }
    })?;
    if populated(&path)? {
        let access = if selected.is_some() {
            Access::Existing
        } else {
            Access::Startup
        };
        let _tree = inspect(&path, access)?;
        let _lock = checked(catalog::update_lock(&path.join("Data/Platform")))?;
    } else {
        if (!default && selected.is_none()) || std::env::var_os("LESPORTAL_UPDATE_HEALTH").is_some()
        {
            return Err(io::Error::other(
                "未找到原数据库，请接入原磁盘或重新选择资料库",
            ));
        }
        require_empty(&path)?;
        NamedTempFile::new_in(&path)?;
        if selected.is_some() && !super::recovery::confirm_empty(&path) {
            return Err(io::Error::other("未创建新数据，请重新选择原资料库"));
        }
    }
    Ok((path, selected.is_some()))
}
