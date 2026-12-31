//! Only local disk objects. Keep the inspected directory chain open during
//! traversal, so that an ancestor cannot be replaced by a junction.
use std::{
    ffi::OsStr,
    fs::{File, OpenOptions},
    mem::size_of,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::{Component, Path, PathBuf, Prefix},
};
use windows_sys::{
    Wdk::{
        Storage::FileSystem::{FileProcessIdsUsingFileInformation, NtQueryInformationFile},
        System::SystemServices::FILE_PROCESS_IDS_USING_FILE_INFORMATION,
    },
    Win32::{
        Foundation::{
            STATUS_BUFFER_OVERFLOW, STATUS_BUFFER_TOO_SMALL, STATUS_INFO_LENGTH_MISMATCH,
        },
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_OFFLINE,
            FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_NO_RECALL,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
            FILE_TYPE_DISK, GetDriveTypeW, GetFileInformationByHandle, GetFileType,
        },
        System::IO::IO_STATUS_BLOCK,
    },
};

pub(crate) struct Entry {
    pub path: PathBuf,
    pub file: File,
    pub id: (u32, u64),
    pub directory: bool,
    pub size: Option<u64>,
}

pub(crate) const MAX_DEPTH: usize = 128;
const LOCAL_ONLY: &str = "请选择本地磁盘上的常规文件或文件夹。";
const REDIRECTED: &str = "已跳过链接、重解析点或未下载到本地的项目。";
const UNAVAILABLE: &str = "部分项目已变化或没有读取权限。";

pub(crate) fn ordinary(name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    if name.contains([':', '\0']) || name.ends_with([' ', '.']) {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    if let Some(suffix) = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
    {
        return suffix.chars().count() != 1 || !suffix.starts_with(char::is_numeric);
    }
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    )
}

impl Entry {
    /// The caller holds the parent open. Read attributes only, never file data.
    pub fn open(path: PathBuf) -> Result<Self, &'static str> {
        if path.file_name().is_some_and(|name| !ordinary(name)) {
            return Err(LOCAL_ONLY);
        }
        let file = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(
                FILE_FLAG_OPEN_NO_RECALL
                    | FILE_FLAG_OPEN_REPARSE_POINT
                    | FILE_FLAG_BACKUP_SEMANTICS,
            )
            .open(&path)
            .map_err(|_| UNAVAILABLE)?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: file remains open and the output points to valid writable storage.
        unsafe {
            if GetFileType(file.as_raw_handle()) != FILE_TYPE_DISK
                || GetFileInformationByHandle(file.as_raw_handle(), &mut info) == 0
            {
                return Err(UNAVAILABLE);
            }
        }
        let attrs = info.dwFileAttributes;
        if attrs
            & (FILE_ATTRIBUTE_REPARSE_POINT
                | FILE_ATTRIBUTE_OFFLINE
                | FILE_ATTRIBUTE_RECALL_ON_OPEN
                | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
            != 0
        {
            return Err(REDIRECTED);
        }
        let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
        let directory = attrs & FILE_ATTRIBUTE_DIRECTORY != 0;
        let size = (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow);
        Ok(Self {
            path,
            file,
            id: (info.dwVolumeSerialNumber, index),
            directory,
            size: (!directory).then_some(size),
        })
    }
}

pub(crate) fn open_target(path: &Path) -> Result<(Vec<File>, Entry), &'static str> {
    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return Err(LOCAL_ONLY);
    };
    let Prefix::Disk(letter) = prefix.kind() else {
        return Err(LOCAL_ONLY);
    };
    if parts.next() != Some(Component::RootDir) {
        return Err(LOCAL_ONLY);
    }
    let root = [u16::from(letter), b':' as u16, b'\\' as u16, 0];
    // SAFETY: a null-terminated drive root. Do not traverse mapped shares.
    if !matches!(unsafe { GetDriveTypeW(root.as_ptr()) }, 2 | 3 | 6) {
        return Err(LOCAL_ONLY);
    }
    let mut current = PathBuf::from(prefix.as_os_str());
    current.push("\\");
    let mut parents = Vec::new();
    let mut parts = parts.peekable();
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return Err(LOCAL_ONLY);
        };
        if parents.len() >= MAX_DEPTH {
            return Err("目录层级过深，请选择层级较浅的本地目标。");
        }
        current.push(name);
        if parts.peek().is_some() {
            let parent = Entry::open(current.clone())?;
            if !parent.directory {
                return Err(UNAVAILABLE);
            }
            parents.push(parent.file);
        }
    }
    Ok((parents, Entry::open(current)?))
}

/// Ask the filesystem about this object only. No global handle table, no
/// PROCESS_DUP_HANDLE, and no cross-process handle close operation.
pub(super) fn users(file: &File) -> Option<Vec<u32>> {
    const HEADER: usize =
        std::mem::offset_of!(FILE_PROCESS_IDS_USING_FILE_INFORMATION, ProcessIdList);
    const WORD: usize = size_of::<usize>();
    let mut buf = vec![0usize; 16];
    loop {
        let mut status = IO_STATUS_BLOCK::default();
        let bytes = buf.len() * WORD;
        // SAFETY: this is a synchronous disk handle. The pointer-aligned output
        // buffer and IO_STATUS_BLOCK live through completion of the call.
        let code = unsafe {
            NtQueryInformationFile(
                file.as_raw_handle(),
                &mut status,
                buf.as_mut_ptr().cast(),
                bytes as u32,
                FileProcessIdsUsingFileInformation,
            )
        };
        if matches!(
            code,
            STATUS_BUFFER_OVERFLOW | STATUS_INFO_LENGTH_MISMATCH | STATUS_BUFFER_TOO_SMALL
        ) && buf.len() < 8192
        {
            buf.resize(buf.len() * 2, 0);
            continue;
        }
        if code != 0 || status.Information < HEADER || status.Information > bytes {
            return None;
        }
        let count = buf[0] as u32 as usize;
        if count > (status.Information - HEADER) / WORD {
            return None;
        }
        let ids = &buf[HEADER / WORD..][..count];
        return ids.iter().map(|&pid| u32::try_from(pid).ok()).collect();
    }
}
