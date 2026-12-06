use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::{File, OpenOptions},
    io,
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{
        CompareObjectHandles, DuplicateHandle, ERROR_FILE_NOT_FOUND, ERROR_INVALID_HANDLE,
        ERROR_PATH_NOT_FOUND, HANDLE,
    },
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FILE_TYPE_DISK, FILE_TYPE_UNKNOWN, FileAttributeTagInfo, FileIdInfo,
        GetFileInformationByHandle, GetFileInformationByHandleEx, GetFileType, SECURITY_ANONYMOUS,
        SYNCHRONIZE,
    },
    System::Threading::{GetCurrentProcess, GetProcessId, OpenProcess, PROCESS_DUP_HANDLE},
};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) enum LeaseFile {
    FileId {
        path: PathBuf,
        volume: u64,
        index: [u8; 16],
    },
    ParentHandle(usize),
}

struct Lease {
    reference: LeaseFile,
    file: File,
}

pub struct AssetLeases(Vec<Lease>);

impl AssetLeases {
    /// Acquire before the worker is enqueued. The Windows share mode, including
    /// across other plugin processes, arbitrates acquisition against deletion.
    pub fn acquire(paths: &[PathBuf]) -> io::Result<Self> {
        let mut unique = HashSet::new();
        let mut leases = Vec::new();
        for path in paths {
            if !unique.insert(path.as_path()) {
                continue;
            }
            match open(path) {
                Ok(lease) => leases.push(lease),
                Err(error) => {
                    // Conservative references may point at a file already
                    // removed by the user. Handoff, below, must be strict.
                    let code = error.raw_os_error().map(|n| n as u32);
                    if !matches!(code, Some(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND)) {
                        return Err(error);
                    }
                }
            }
        }
        Ok(Self(leases))
    }

    pub(super) fn handoff(&self) -> Vec<LeaseFile> {
        self.0.iter().map(|lease| lease.reference.clone()).collect()
    }

    pub(super) fn accept(references: &[LeaseFile], parent: &OwnedHandle) -> io::Result<Self> {
        let duplication = references
            .iter()
            .any(|r| matches!(r, LeaseFile::ParentHandle(_)))
            .then(|| duplication_source(parent))
            .transpose()?;
        let source = duplication.as_ref().unwrap_or(parent);
        let mut leases = Vec::with_capacity(references.len());
        for expected in references {
            let lease = match expected {
                LeaseFile::FileId { path, .. } => {
                    let lease = open(path)?;
                    if &lease.reference != expected {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "受管脚本在交接时发生变化。",
                        ));
                    }
                    lease
                }
                LeaseFile::ParentHandle(raw) => {
                    let file = parent_file(source, *raw)?;
                    Lease {
                        reference: LeaseFile::ParentHandle(file.as_raw_handle() as usize),
                        file,
                    }
                }
            };
            leases.push(lease);
        }
        Ok(Self(leases))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The target is our newly created, still-suspended process. Only a
    /// synchronization handle is installed, without read/write access or
    /// inheritance. Windows closes it when this process actually exits.
    pub(super) fn keep_in(&self, target: &OwnedHandle) -> io::Result<()> {
        for lease in &self.0 {
            let mut remote: HANDLE = null_mut();
            if unsafe {
                DuplicateHandle(
                    GetCurrentProcess(),
                    lease.file.as_raw_handle(),
                    target.as_raw_handle(),
                    &mut remote,
                    SYNCHRONIZE,
                    0,
                    0,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            // 'remote' belongs to the child handle table, never to this one.
        }
        Ok(())
    }
}

fn duplication_source(verified: &OwnedHandle) -> io::Result<OwnedHandle> {
    // Only the server process already authenticated by our private pipe and
    // image check can supply file handles. Bind any additional rights to it.
    let pid = unsafe { GetProcessId(verified.as_raw_handle()) };
    if pid == 0 {
        return Err(io::Error::last_os_error());
    }
    let raw = unsafe { OpenProcess(PROCESS_DUP_HANDLE, 0, pid) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    let source = unsafe { OwnedHandle::from_raw_handle(raw) };
    if unsafe { CompareObjectHandles(verified.as_raw_handle(), source.as_raw_handle()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(source)
}

fn parent_file(source: &OwnedHandle, value: usize) -> io::Result<File> {
    if value == 0 || value > isize::MAX as usize {
        return Err(io::Error::from_raw_os_error(ERROR_INVALID_HANDLE as i32));
    }
    let mut raw = null_mut();
    if unsafe {
        DuplicateHandle(
            source.as_raw_handle(),
            value as HANDLE,
            GetCurrentProcess(),
            &mut raw,
            SYNCHRONIZE,
            0,
            0,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    check_disk_file(handle.as_raw_handle())?;
    Ok(File::from(handle))
}

fn check_disk_file(handle: HANDLE) -> io::Result<()> {
    let kind = unsafe { GetFileType(handle) };
    if kind == FILE_TYPE_DISK {
        return Ok(());
    }
    if kind == FILE_TYPE_UNKNOWN {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(0) {
            return Err(error);
        }
    }
    Err(io::Error::from_raw_os_error(ERROR_INVALID_HANDLE as i32))
}

fn open(path: &Path) -> io::Result<Lease> {
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "受管脚本须使用绝对路径。",
        ));
    }
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .security_qos_flags(SECURITY_ANONYMOUS)
        .open(path)?;
    check_disk_file(file.as_raw_handle())?;
    let mut basic = BY_HANDLE_FILE_INFORMATION::default();
    let classic_info = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut basic) } != 0;
    let attributes = if classic_info {
        basic.dwFileAttributes
    } else {
        // Verify the file's attributes independently on providers which do
        // not implement the legacy information query with its file index.
        let mut tag = FILE_ATTRIBUTE_TAG_INFO::default();
        if unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileAttributeTagInfo,
                (&mut tag as *mut FILE_ATTRIBUTE_TAG_INFO).cast(),
                size_of_val(&tag) as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        tag.FileAttributes
    };
    if attributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "受管脚本必须是常规文件。",
        ));
    }
    let mut info = FILE_ID_INFO::default();
    let identity = if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&mut info as *mut FILE_ID_INFO).cast(),
            size_of_val(&info) as u32,
        )
    } != 0
        && info.FileId.Identifier != [0; 16]
    {
        Some((info.VolumeSerialNumber, info.FileId.Identifier))
    } else {
        // Older portable volumes can expose only the classic file index.
        let id = (u64::from(basic.nFileIndexHigh) << 32) | u64::from(basic.nFileIndexLow);
        let mut bytes = [0; 16];
        bytes[..8].copy_from_slice(&id.to_le_bytes());
        (classic_info && id != 0).then_some((u64::from(basic.dwVolumeSerialNumber), bytes))
    };
    // Some filesystems provide no stable ID. Keep the open object itself and
    // hand off that very handle instead of trusting a second path lookup.
    let reference = match identity {
        Some((volume, index)) => LeaseFile::FileId {
            path: path.to_path_buf(),
            volume,
            index,
        },
        None => LeaseFile::ParentHandle(file.as_raw_handle() as usize),
    };
    Ok(Lease { reference, file })
}
