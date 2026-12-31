//! Upgrade cleanup is unattended. Inspect all remaining files before marking any
//! for deletion, and unlink by the very handles that were checked.
use super::{
    BACKUP_SEMANTICS, CatalogResult, OPEN_REPARSE_POINT, REPARSE_POINT, SHARE_READ, SHARE_WRITE,
    package_directory, package_hash, package_layout, protect_sources, read_manifest,
};
use lesportal_protocol::{
    Manifest,
    package::{entry_path, package_path},
};
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io,
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
};
use windows_sys::Win32::{
    Foundation::{ERROR_HANDLE_EOF, GENERIC_READ},
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, DELETE, FILE_DISPOSITION_INFO, FILE_STREAM_INFO,
        FileDispositionInfo, FileStreamInfo, GetFileInformationByHandle,
        GetFileInformationByHandleEx, SetFileInformationByHandle,
    },
};

// Neither the package digest nor a ZIP receipt covers named data streams.
fn only_default_stream(file: &File) -> io::Result<bool> {
    let mut buffer = [0_u64; 64];
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileStreamInfo,
            buffer.as_mut_ptr().cast(),
            size_of_val(&buffer) as u32,
        )
    } == 0
    {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(code) if code == ERROR_HANDLE_EOF as i32 => Ok(true),
            _ => Err(error),
        };
    }
    let first = unsafe { &*buffer.as_ptr().cast::<FILE_STREAM_INFO>() };
    let offset = std::mem::offset_of!(FILE_STREAM_INFO, StreamName);
    let len = first.StreamNameLength as usize;
    if first.NextEntryOffset != 0 || len > size_of_val(&buffer) - offset || len % 2 != 0 {
        return Ok(false);
    }
    let ptr = unsafe { buffer.as_ptr().cast::<u8>().add(offset).cast::<u16>() };
    let name = unsafe { std::slice::from_raw_parts(ptr, len / 2) };
    Ok(name.is_empty() || name.iter().copied().eq("::$DATA".encode_utf16()))
}

pub(in crate::catalog) fn open_for_discard(path: &Path, directory: bool) -> CatalogResult<File> {
    let file = OpenOptions::new()
        .access_mode(GENERIC_READ | DELETE)
        .share_mode(if directory {
            SHARE_READ | SHARE_WRITE
        } else {
            SHARE_READ
        })
        .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS)
        .open(path)?;
    let meta = file.metadata()?;
    if meta.is_dir() != directory
        || (!directory && !meta.is_file())
        || meta.file_attributes() & REPARSE_POINT != 0
        || meta.permissions().readonly()
        || !only_default_stream(&file)?
    {
        return Err("保留非普通、只读或含额外数据流的项目".into());
    }
    if !directory {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        if info.nNumberOfLinks != 1 {
            return Err("保留共享的文件".into());
        }
    }
    Ok(file)
}

pub(in crate::catalog) fn dispose(file: File) -> CatalogResult<()> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&raw const info).cast(),
            size_of_val(&info) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

pub(in crate::catalog) fn discard_upgraded_program(
    packages: &Path,
    hash: &str,
    bytes: &[u8],
    manifest: &Manifest,
    originals: &[PathBuf],
) -> CatalogResult<()> {
    let root = package_directory(packages, hash)?;
    protect_sources(&root, originals)?;
    // The catalog already pins plugins/. BTreeMap orders each parent before
    // its children. A previous interruption may have removed some of them.
    let mut dirs = Vec::new();
    let mut present = BTreeSet::new();
    for (parent, expected) in package_layout(manifest)? {
        if !parent.as_os_str().is_empty() && !present.remove(&parent) {
            continue;
        }
        let path = root.join(&parent);
        dirs.push(open_for_discard(&path, true)?);
        for child in fs::read_dir(path)? {
            let name = child?.file_name();
            if !expected.contains(&name) {
                return Err("旧包含清单之外的项目".into());
            }
            present.insert(parent.join(name));
        }
    }
    let mut files = Vec::new();
    for resource in &manifest.package_files {
        let path = package_path(&resource.path)?;
        if present.remove(&path) {
            let file = open_for_discard(&root.join(path), false)?;
            resource.verify_copy(&file, io::sink())?;
            files.push(file);
        }
    }
    let entry = entry_path(&manifest.entrypoint)?;
    if present.remove(&entry) {
        let mut file = open_for_discard(&root.join(entry), false)?;
        if package_hash(bytes, &mut file)? != hash {
            return Err("旧包程序摘要已改变".into());
        }
        files.push(file);
    }
    if present.remove(Path::new("manifest.json")) {
        let file = open_for_discard(&root.join("manifest.json"), false)?;
        if read_manifest(&file)? != bytes {
            return Err("旧包清单已改变".into());
        }
        files.push(file);
    }
    if !present.is_empty() {
        return Err("旧包中有无法确认归属的项目".into());
    }
    for file in files.into_iter().chain(dirs.into_iter().rev()) {
        dispose(file)?;
    }
    Ok(())
}
