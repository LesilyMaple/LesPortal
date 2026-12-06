use super::{ManagedFile, Store};
use crate::{diagnostics, exchange::MAX_FILE_BYTES};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read},
    os::windows::{
        ffi::OsStringExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_DIR_NOT_EMPTY, ERROR_HANDLE_EOF, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER,
        ERROR_MORE_DATA, GENERIC_READ,
    },
    Storage::FileSystem::{
        DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FILE_STREAM_INFO, FileDispositionInfo, FileStreamInfo, GetFileInformationByHandleEx,
        GetFinalPathNameByHandleW, SetFileInformationByHandle,
    },
};

impl Store {
    pub fn has_retired(&self) -> bool {
        !self.library.retired.is_empty()
    }

    pub fn execution_assets(&self, id: &str) -> Vec<PathBuf> {
        let Some(entry) = self.library.scripts.iter().find(|e| e.id == id) else {
            return Vec::new();
        };
        let managed = self
            .library
            .origins
            .get(id)
            .and_then(|o| o.managed.as_ref());
        self.references
            .for_execution(&self.directory, &entry.script, managed)
    }

    /// Called by the idle writer. Never wait for running actions or independently owned terminals.
    /// Return true only when retrying without a library change could make progress.
    pub fn collect_retired(
        &mut self,
        owner: Option<&str>,
        yield_to_edit: &AtomicBool,
    ) -> io::Result<bool> {
        if !self.has_retired() {
            return Ok(false);
        }
        let lock = Arc::clone(&self.current);
        let mut current = lock
            .lock()
            .map_err(|_| io::Error::other("脚本库写入状态异常。"))?;
        if *current != self.generation {
            return Err(io::Error::other("脚本库已经更改，等待下一次回收。"));
        }
        if yield_to_edit.load(Ordering::Relaxed) {
            return Ok(true);
        }
        let Some(expected) = &self.collection_root else {
            return Ok(false);
        };
        let standard = physical_root(&self.directory)?;
        if !standard
            .as_os_str()
            .eq_ignore_ascii_case(expected.as_os_str())
        {
            diagnostics::record(owner, "ASSET_GC_ROOT_CHANGED", None, None, None);
            return Ok(false);
        }
        // Re-evaluate external path aliases against the current library before unlinking.
        let protected = self.references.protected(&self.directory, &self.library);
        let mut removed = Vec::new();
        let mut retry = false;
        let mut recorded = std::collections::HashSet::new();
        for (slot, f) in &self.library.retired {
            if yield_to_edit.load(Ordering::Relaxed) {
                retry = true;
                break;
            }
            if self.preserved.contains(slot) || protected.contains(&slot.to_ascii_lowercase()) {
                continue;
            }
            match remove_owned(&standard, f) {
                Ok(Outcome::Removed) => removed.push(slot.clone()),
                Ok(Outcome::Changed) => {
                    Arc::make_mut(&mut self.preserved).insert(slot.clone());
                    if recorded.insert(("ASSET_GC_PRESERVED", None)) {
                        diagnostics::record(owner, "ASSET_GC_PRESERVED", None, None, None);
                    }
                }
                Err(error) => {
                    let code = error.raw_os_error();
                    // Invalid data identifies a foreign or replaced path. Revisit on the next edit.
                    if error.kind() != io::ErrorKind::InvalidData {
                        retry = true;
                    }
                    let step = if matches!(code, Some(32 | 33)) {
                        "ASSET_GC_IN_USE"
                    } else {
                        "ASSET_GC_CHECK_FILE"
                    };
                    if recorded.insert((step, code)) {
                        diagnostics::record(owner, step, code, None, None);
                    }
                }
            }
        }
        if !removed.is_empty() {
            let mut next = (*self.library).clone();
            for slot in removed {
                next.retired.remove(&slot);
            }
            self.publish(next, &mut current)?;
        }
        Ok(retry)
    }
}

enum Outcome {
    Removed,
    Changed,
}

fn unsafe_path() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "受管目录或文件已被替换。")
}

fn directory(path: &Path, remove: bool) -> io::Result<File> {
    let access = FILE_READ_ATTRIBUTES | if remove { DELETE } else { 0 };
    let file = OpenOptions::new()
        .access_mode(access)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(unsafe_path());
    }
    Ok(file)
}

pub(super) fn physical_root(path: &Path) -> io::Result<PathBuf> {
    let handle = directory(path, false)?;
    let mut buffer = vec![0; 256];
    loop {
        let len = unsafe {
            GetFinalPathNameByHandleW(
                handle.as_raw_handle(),
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                0,
            )
        } as usize;
        if len == 0 {
            return Err(io::Error::last_os_error());
        }
        if len < buffer.len() {
            return Ok(PathBuf::from(std::ffi::OsString::from_wide(&buffer[..len])));
        }
        buffer.resize(len + 1, 0);
    }
}

fn dispose(file: &File) -> io::Result<()> {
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
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn remove_owned(standard: &Path, f: &ManagedFile) -> io::Result<Outcome> {
    if !f.generated() || !standard.is_absolute() {
        return Err(unsafe_path());
    }
    let root = standard.join("managed-scripts");
    // Pin every ancestor before looking up its child; a junction or a concurrent rename must
    // never redirect the verification/deletion. No recursive deletion or wildcard enumeration.
    let mut pins = Vec::new();
    for path in root.ancestors().collect::<Vec<_>>().into_iter().rev() {
        match directory(path, false) {
            Ok(handle) => pins.push(handle),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Outcome::Removed),
            Err(e) => return Err(e),
        }
    }
    let slot_path = root.join(&f.slot);
    let slot = match directory(&slot_path, true) {
        Ok(handle) => handle,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Outcome::Removed),
        Err(e) => return Err(e),
    };
    let path = slot_path.join(&f.filename);
    if let Ok(meta) = std::fs::symlink_metadata(&path)
        && (!meta.is_file()
            || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || meta.permissions().readonly())
    {
        return Ok(Outcome::Changed);
    }
    let open = OpenOptions::new()
        .access_mode(GENERIC_READ | DELETE)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(&path);
    match open {
        Ok(mut file) => {
            let metadata = file.metadata()?;
            if !metadata.is_file()
                || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
                || metadata.len() > MAX_FILE_BYTES as u64
                || metadata.permissions().readonly()
                || extra_streams(&file)?
            {
                return Ok(Outcome::Changed);
            }
            // A no-delete lease held by a running process prevents even opening this handle.
            // Read, verify and mark the very same handle; deny file changes throughout.
            let mut hash = Sha256::new();
            let mut buffer = [0; 65536];
            loop {
                let n = file.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                hash.update(&buffer[..n]);
            }
            if format!("{:x}", hash.finalize()) != f.digest {
                return Ok(Outcome::Changed);
            }
            dispose(&file)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    if !extra_streams(&slot)? {
        match dispose(&slot) {
            Err(e) if e.raw_os_error() == Some(ERROR_DIR_NOT_EMPTY as i32) => {}
            other => other?,
        }
    }
    Ok(Outcome::Removed)
}

// Stream enumeration uses the same pinned handle and does not re-open a delete-locked path.
// A single unnamed stream fits this buffer. More than that is enough to preserve the file.
fn extra_streams(file: &File) -> io::Result<bool> {
    let mut buffer = [0u64; 64];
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
        return match error.raw_os_error().map(|n| n as u32) {
            Some(ERROR_HANDLE_EOF) => Ok(false),
            Some(
                ERROR_INVALID_PARAMETER
                | windows_sys::Win32::Foundation::ERROR_NOT_SUPPORTED
                | windows_sys::Win32::Foundation::ERROR_INVALID_FUNCTION,
            ) => {
                // Some removable filesystems implement neither stream queries nor alternate streams.
                const FILE_NAMED_STREAMS: u32 = 0x40000;
                let mut flags = 0;
                let null = std::ptr::null_mut();
                let ok = unsafe {
                    windows_sys::Win32::Storage::FileSystem::GetVolumeInformationByHandleW(
                        file.as_raw_handle(),
                        null,
                        0,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        &mut flags,
                        null,
                        0,
                    )
                };
                Ok(ok == 0 || flags & FILE_NAMED_STREAMS != 0)
            }
            Some(ERROR_MORE_DATA | ERROR_INSUFFICIENT_BUFFER) => Ok(true),
            _ => Err(error),
        };
    }
    let first = unsafe { &*buffer.as_ptr().cast::<FILE_STREAM_INFO>() };
    if first.NextEntryOffset != 0 {
        return Ok(true);
    }
    let len = first.StreamNameLength as usize;
    let offset = std::mem::offset_of!(FILE_STREAM_INFO, StreamName);
    if len == 0 {
        return Ok(false);
    }
    if len > size_of_val(&buffer) - offset || len % 2 != 0 {
        return Ok(true);
    }
    let ptr = unsafe { buffer.as_ptr().cast::<u8>().add(offset).cast::<u16>() };
    let name = unsafe { std::slice::from_raw_parts(ptr, len / 2) };
    Ok(!name.iter().copied().eq("::$DATA".encode_utf16()))
}
