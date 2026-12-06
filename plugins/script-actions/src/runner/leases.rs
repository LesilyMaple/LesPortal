use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::{File, OpenOptions},
    io,
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{
        DuplicateHandle, ERROR_FILE_NOT_FOUND, ERROR_NOT_SUPPORTED, ERROR_PATH_NOT_FOUND, HANDLE,
    },
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_SHARE_READ, FILE_SHARE_WRITE, FileIdInfo,
        GetFileInformationByHandle, GetFileInformationByHandleEx, SECURITY_ANONYMOUS, SYNCHRONIZE,
    },
    System::Threading::GetCurrentProcess,
};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) struct LeaseFile {
    path: PathBuf,
    volume: u64,
    index: [u8; 16],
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

    pub(super) fn accept(references: &[LeaseFile]) -> io::Result<Self> {
        let mut leases = Vec::with_capacity(references.len());
        for expected in references {
            let lease = open(&expected.path)?;
            if &lease.reference != expected {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "受管脚本在交接时发生变化。",
                ));
            }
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
    let mut basic = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut basic) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if basic.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "受管脚本必须是常规文件。",
        ));
    }
    let mut info = FILE_ID_INFO::default();
    let (volume, index) = if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&mut info as *mut FILE_ID_INFO).cast(),
            size_of_val(&info) as u32,
        )
    } != 0
        && info.FileId.Identifier != [0; 16]
    {
        (info.VolumeSerialNumber, info.FileId.Identifier)
    } else {
        // Older portable volumes can expose only the classic file index.
        let id = (u64::from(basic.nFileIndexHigh) << 32) | u64::from(basic.nFileIndexLow);
        if id == 0 {
            return Err(io::Error::from_raw_os_error(ERROR_NOT_SUPPORTED as i32));
        }
        let mut bytes = [0; 16];
        bytes[..8].copy_from_slice(&id.to_le_bytes());
        (u64::from(basic.dwVolumeSerialNumber), bytes)
    };
    Ok(Lease {
        reference: LeaseFile {
            path: path.to_path_buf(),
            volume,
            index,
        },
        file,
    })
}
