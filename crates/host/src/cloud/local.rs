//! Per Windows account and per physical profile. Never put keys in the portable profile.
use super::{
    Config, Item, Items, Result, collect,
    crypto::{Header, Key},
    digest,
};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

const IO: &str = "[pause]无法读写本机同步状态，请检查账户、目录权限和可用空间。";
const BACKUP: &str = "备份文件无效、超过大小限制或无法访问。";
const MAGIC: &[u8] = b"LPBACKUP\x01";
const MAX: u64 = 96 * 1024 * 1024 + 16384;

pub(super) fn location(root: &Path) -> Result<PathBuf> {
    use std::os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, GetFileInformationByHandle,
    };
    let root = root.canonicalize().map_err(|_| IO)?;
    let exe = std::env::current_exe()
        .and_then(fs::canonicalize)
        .map_err(|_| IO)?;
    let dir = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(&root)
        .map_err(|_| IO)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the directory handle lives through this call and info is writable.
    if unsafe { GetFileInformationByHandle(dir.as_raw_handle(), &mut info) } == 0 {
        return Err(IO.into());
    }
    let id = digest(&(
        exe.as_os_str().encode_wide().collect::<Vec<_>>(),
        root.as_os_str().encode_wide().collect::<Vec<_>>(),
        info.dwVolumeSerialNumber,
        info.nFileIndexHigh,
        info.nFileIndexLow,
        info.ftCreationTime.dwLowDateTime,
        info.ftCreationTime.dwHighDateTime,
    ));
    let parent = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(IO)?)
        .canonicalize()
        .map_err(|_| IO)?;
    let path = parent.join("LesPortal/Cloud/v1").join(id);
    if path.starts_with(&root) {
        return Err(IO.into());
    }
    Ok(path)
}

fn read(path: &Path, max: u64, error: &str) -> Result<Vec<u8>> {
    let mut data = vec![];
    File::open(path)
        .and_then(|f| f.take(max + 1).read_to_end(&mut data))
        .map_err(|_| error)?;
    if data.len() as u64 > max {
        return Err(error.into());
    }
    Ok(data)
}

pub(super) fn load<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    read_state(&path.join("connection.bin"))
}

pub(super) fn checkpoint(dir: &Path) -> Result<Items> {
    let (binding, items): (PathBuf, Items) =
        read_state(&dir.join("before-import.bin"))?.ok_or(IO)?;
    if binding != dir || items.iter().any(|(key, item)| item.key() != *key) {
        return Err(IO.into());
    }
    Ok(items)
}

fn read_state<T: DeserializeOwned>(file: &Path) -> Result<Option<T>> {
    if !file.try_exists().map_err(|_| IO)? {
        return Ok(None);
    }
    let plain = crate::private_data::open(&read(&file, MAX, IO)?).map_err(|_| IO)?;
    serde_json::from_slice(&plain)
        .map(Some)
        .map_err(|_| IO.into())
}

fn temp(path: &Path, bytes: &[u8]) -> Result<NamedTempFile> {
    let mut tmp = NamedTempFile::new_in(path).map_err(|_| IO)?;
    tmp.write_all(bytes)
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|_| IO)?;
    Ok(tmp)
}

pub(super) fn save(dir: &Path, name: &str, value: &impl Serialize) -> Result<()> {
    fs::create_dir_all(dir).map_err(|_| IO)?;
    let sealed =
        crate::private_data::seal(&serde_json::to_vec(value).map_err(|_| IO)?).map_err(|_| IO)?;
    if sealed.len() as u64 > MAX {
        return Err(IO.into());
    }
    temp(dir, &sealed)?
        .persist(dir.join(name))
        .map_err(|_| IO)?;
    Ok(())
}

pub(super) fn clear(dir: &Path) -> Result<()> {
    for name in ["connection.bin", "before-import.bin"] {
        match fs::remove_file(dir.join(name)) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(_) => return Err(IO.into()),
        }
    }
    Ok(())
}

pub(super) fn backup(
    path: &Path,
    password: &str,
    config: &Config,
    items: Items,
) -> Result<(String, usize)> {
    let included: Vec<Item> = items
        .into_values()
        .filter(|x| config.scope(x).0.selected)
        .collect();
    if included.is_empty() {
        return Err("当前范围没有可备份的条目。".into());
    }
    let (header, key, recovery) = Header::create(password, "backup")?;
    let mut bytes = MAGIC.to_vec();
    let json = serde_json::to_vec(&header).map_err(|_| BACKUP)?;
    bytes.extend_from_slice(&(json.len() as u32).to_be_bytes());
    bytes.extend(json);
    bytes.extend(key.seal(&format!("backup/{}", header.vault), &included)?);
    temp(path.parent().ok_or(BACKUP)?, &bytes)?
        .persist_noclobber(path)
        .map_err(|_| "备份文件已存在或目录不可写。")?;
    Ok((recovery, included.len()))
}

pub(super) fn restore(path: &Path, password: &str) -> Result<Items> {
    let bytes = read(path, MAX, BACKUP)?;
    let contents = bytes.strip_prefix(MAGIC).ok_or(BACKUP)?;
    let (size, data) = contents.split_at_checked(4).ok_or(BACKUP)?;
    let n = u32::from_be_bytes(size.try_into().map_err(|_| BACKUP)?) as usize;
    if n > 8192 {
        return Err(BACKUP.into());
    }
    let (info, payload) = data.split_at_checked(n).ok_or(BACKUP)?;
    let header: Header = serde_json::from_slice(info).map_err(|_| BACKUP)?;
    let key: Key = header.unlock(password, "backup")?;
    collect(key.open(&format!("backup/{}", header.vault), payload.to_vec())?)
}
