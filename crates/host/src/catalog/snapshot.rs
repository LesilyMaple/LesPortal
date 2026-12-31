use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

use sha2::{Digest, Sha256};
use windows_sys::Win32::{
    Foundation::{ERROR_HANDLE_EOF, ERROR_INVALID_PARAMETER, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{
        FindClose, FindFirstStreamW, FindNextStreamW, FindStreamInfoStandard,
        WIN32_FIND_STREAM_DATA,
    },
};

use super::{CatalogResult, package_files::directory_handle};

pub(super) fn fingerprint(source: &Path) -> CatalogResult<String> {
    digest_tree(source, None, Scope::Standard)
}

pub(super) fn copy_verified(source: &Path, target: &Path) -> CatalogResult<String> {
    copy_tree(source, target, Scope::Standard)
}

#[derive(Clone, Copy, PartialEq)]
enum Scope {
    Standard,
    ProfileData,
    ProfilePackages,
}

pub(crate) fn copy_profile_tree(source: &Path, target: &Path) -> CatalogResult<()> {
    let scope = if source
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("data"))
    {
        Scope::ProfileData
    } else {
        Scope::ProfilePackages
    };
    copy_tree(source, target, scope).map(|_| ())
}

fn copy_tree(source: &Path, target: &Path, scope: Scope) -> CatalogResult<String> {
    let _target = directory_handle(target)?;
    if fs::read_dir(target)?.next().transpose()?.is_some() {
        return Err("候选标准数据目录必须为空".into());
    }
    let expected = digest_tree(source, Some(target), scope)?;
    if digest_tree(target, None, scope)? != expected
        || digest_tree(source, None, scope)? != expected
    {
        return Err("标准数据在快照期间发生变化或副本校验失败".into());
    }
    Ok(expected)
}

fn digest_tree(source: &Path, target: Option<&Path>, scope: Scope) -> CatalogResult<String> {
    let mut digest = Sha256::new();
    visit(source, target, scope, 0, &mut digest)?;
    Ok(format!("{:x}", digest.finalize()))
}

fn visit(
    source: &Path,
    target: Option<&Path>,
    scope: Scope,
    depth: usize,
    digest: &mut Sha256,
) -> CatalogResult<()> {
    if depth > 256 {
        return Err("标准数据目录嵌套过深，无法制作升级快照".into());
    }
    let _source_guard = directory_handle(source)?;
    check_streams(source, false)?;
    let _target_guard = target.map(directory_handle).transpose()?;
    let mut entries = fs::read_dir(source)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name();
        if scope == Scope::ProfileData
            && depth == 1
            && source
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("platform"))
            && (name.eq_ignore_ascii_case("host.lock") || name.eq_ignore_ascii_case("host-update"))
        {
            continue;
        }
        let src = entry.path();
        let dest = target.map(|base| base.join(&name));
        let meta = fs::symlink_metadata(&src)?;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(format!("标准数据包含重解析点：{}", src.display()).into());
        }
        // Length-prefixed UTF-16 names, type tags and directory end markers
        // distinguish empty directories, nesting and arbitrary Windows names.
        digest.update(if meta.is_dir() { b"D" } else { b"F" });
        let name: Vec<u16> = name.encode_wide().collect();
        digest.update((name.len() as u64).to_le_bytes());
        for unit in name {
            digest.update(unit.to_le_bytes());
        }
        if meta.is_dir() {
            if let Some(path) = &dest {
                fs::create_dir(path)?;
            }
            visit(&src, dest.as_deref(), scope, depth + 1, digest)?;
        } else {
            let mut input = OpenOptions::new()
                .read(true)
                .share_mode(1)
                .custom_flags(0x0020_0000)
                .open(&src)?;
            let meta = input.metadata()?;
            if !meta.is_file() || meta.file_attributes() & 0x400 != 0 {
                return Err(format!("无法快照非普通文件：{}", src.display()).into());
            }
            let zone = check_streams(&src, scope != Scope::Standard)?;
            let mut output = dest.as_ref().map(File::create_new).transpose()?;
            digest.update([u8::from(meta.permissions().readonly())]);
            digest.update(meta.len().to_le_bytes());
            let mut copied = 0u64;
            let mut buffer = vec![0u8; 64 * 1024];
            loop {
                let count = input.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                digest.update(&buffer[..count]);
                if let Some(file) = &mut output {
                    file.write_all(&buffer[..count])?;
                }
                copied += count as u64;
            }
            if copied != meta.len() {
                return Err("标准文件在快照期间长度发生变化".into());
            }
            if scope != Scope::Standard {
                digest.update([u8::from(zone)]);
                if zone {
                    copy_zone(&src, dest.as_deref(), digest)?;
                }
            }
            if let Some(file) = output {
                file.set_modified(meta.modified()?)?;
                file.set_permissions(meta.permissions())?;
                file.sync_all()?;
            }
        }
    }
    digest.update(b"E");
    Ok(())
}

// The standard-data copier handles ordinary file contents. Refuse a named
// NTFS stream rather than commit a generation missing part of the user's data.
fn check_streams(path: &Path, allow_zone: bool) -> CatalogResult<bool> {
    let name: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut data = WIN32_FIND_STREAM_DATA::default();
    let output = (&mut data as *mut WIN32_FIND_STREAM_DATA).cast();
    let handle = unsafe { FindFirstStreamW(name.as_ptr(), FindStreamInfoStandard, output, 0) };
    if handle == INVALID_HANDLE_VALUE {
        let error = std::io::Error::last_os_error();
        // A directory with no streams, or a filesystem without stream support.
        return match error.raw_os_error().map(|code| code as u32) {
            Some(ERROR_HANDLE_EOF | ERROR_INVALID_PARAMETER) => Ok(false),
            _ => Err(error.into()),
        };
    }
    let mut zone = false;
    let result = loop {
        let stream = data
            .cStreamName
            .split(|&c| c == 0)
            .next()
            .unwrap_or_default();
        if allow_zone
            && String::from_utf16_lossy(&stream).eq_ignore_ascii_case(":Zone.Identifier:$DATA")
        {
            zone = true;
        } else if !stream.iter().copied().eq("::$DATA".encode_utf16()) {
            break Err(format!("标准数据包含暂不支持的命名数据流：{}", path.display()).into());
        }
        if unsafe { FindNextStreamW(handle, output) } == 0 {
            let error = std::io::Error::last_os_error();
            break if error.raw_os_error() == Some(ERROR_HANDLE_EOF as i32) {
                Ok(zone)
            } else {
                Err(error.into())
            };
        }
    };
    unsafe { FindClose(handle) };
    result
}

// Downloaded plugin ZIPs can carry Windows' mark of the web. Never drop it
// on a destination filesystem which cannot store alternate streams.
fn copy_zone(source: &Path, target: Option<&Path>, digest: &mut Sha256) -> CatalogResult<()> {
    let stream = |path: &Path| {
        let mut name = path.as_os_str().to_owned();
        name.push(":Zone.Identifier");
        name
    };
    let mut input = super::package_files::file_handle(Path::new(&stream(source)))?;
    let size = input.metadata()?.len();
    digest.update(size.to_le_bytes());
    let mut output = target
        .map(|p| File::create_new(stream(p)))
        .transpose()
        .map_err(|e| format!("目标磁盘无法保留下载来源标记，请选择支持数据流的目录：{e}"))?;
    let mut copied = 0;
    let mut buffer = [0u8; 8192];
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        digest.update(&buffer[..n]);
        if let Some(file) = &mut output {
            file.write_all(&buffer[..n])?;
        }
        copied += n as u64;
    }
    if copied != size {
        return Err("下载来源标记在复制期间变化".into());
    }
    if let Some(file) = output {
        file.sync_all()?;
    }
    Ok(())
}
