//! Mutations require the original target identity and a still-live confirmation.
//! The caller runs this off the UI thread and verifies results by rescanning.
use crate::scan::{
    identity,
    local::{Entry, MAX_DEPTH, open_target, ordinary},
};
use std::{
    ffi::c_void,
    fs::{self, File, OpenOptions},
    io,
    mem::{offset_of, size_of},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    ptr::null_mut,
    sync::atomic::{AtomicBool, Ordering},
};
use windows::{
    Win32::{
        System::Com::{
            COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree,
            CoUninitialize,
        },
        UI::Shell::{
            BHID_Transfer, FOLDERID_RecycleBinFolder, IShellItem, ITransferSource, KF_FLAG_DEFAULT,
            SHCreateItemFromParsingName, SHGetKnownFolderItem, SHQUERYRBINFO, SHQueryRecycleBinW,
            SICHINT_CANONICAL, SIGDN_FILESYSPATH, TSF_NORMAL,
        },
    },
    core::PCWSTR,
};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, ERROR_SHARING_VIOLATION, HANDLE},
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, COPY_FILE_COPY_SYMLINK, COPY_FILE_FAIL_IF_EXISTS, CopyFileExW,
        DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_NO_RECALL,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_RENAME_INFO, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FileRenameInfo, GetDriveTypeW, GetFileInformationByHandle,
        GetFinalPathNameByHandleW, PROGRESS_CANCEL, PROGRESS_CONTINUE, SetFileInformationByHandle,
        VOLUME_NAME_GUID,
    },
};

#[derive(Clone)]
pub enum FileAction {
    Rename(String),
    Move(PathBuf),
    Copy(PathBuf),
    Recycle,
}

type Id = (u32, u64);
const CHANGED: &str = "目标已变化或无法核对身份，请重新检查。";
const CANCELLED: &str = "本次文件操作已取消。";
const UNAVAILABLE: &str = "无法确认此位置支持回收，请保留原文件。";
const UNCERTAIN: &str = "无法确认回收结果，请先核对原位置和回收站，不要重复提交。";

fn check(live: &AtomicBool) -> Result<(), String> {
    if live.load(Ordering::Acquire) {
        Ok(())
    } else {
        Err(CANCELLED.into())
    }
}

fn explain(error: io::Error) -> String {
    match error.raw_os_error().map(|v| v as u32) {
        Some(ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS) => {
            "已有同名项目，未覆盖。请换个名称或位置。".into()
        }
        Some(ERROR_SHARING_VIOLATION) => "共享冲突，请先关闭相关文件，再重新检查。".into(),
        Some(code) => format!("文件操作未完成，请检查权限与目标位置（Windows 错误 {code}）。"),
        None => "文件操作未完成，请检查权限与目标位置。".into(),
    }
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

fn file_id(file: &File) -> Option<Id> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle stays open for the duration of the information query.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
        || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
    {
        return None;
    }
    Some((
        info.dwVolumeSerialNumber,
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}

/// Resolve SUBST drive aliases before deciding whether a tree contains the
/// proposed destination. A lexical comparison of the UI paths is insufficient.
fn final_path(file: &File) -> Result<PathBuf, String> {
    let mut name = vec![0u16; 32768];
    // SAFETY: file is live; Windows writes at most name.len() UTF-16 units.
    let len = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            name.as_mut_ptr(),
            name.len() as u32,
            VOLUME_NAME_GUID,
        )
    } as usize;
    if len == 0 || len >= name.len() {
        return Err(CHANGED.into());
    }
    Ok(std::ffi::OsString::from_wide(&name[..len]).into())
}

pub fn execute(
    target: &Path,
    identity: Id,
    action: FileAction,
    live: &AtomicBool,
) -> Result<String, String> {
    check(live)?;
    let (_parents, entry) = open_target(target)?;
    if identity.1 == 0 || entry.id != identity {
        return Err(CHANGED.into());
    }
    let leaf = entry
        .path
        .file_name()
        .ok_or("不能对磁盘根目录执行此操作。")?;
    match action {
        FileAction::Rename(name) => {
            if name.is_empty()
                || !ordinary(name.as_ref())
                || name.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*'])
                || name.chars().any(char::is_control)
            {
                return Err("请填写合法的文件名，不要包含路径或保留名称。".into());
            }
            let dest = entry.path.with_file_name(name);
            rename(entry, dest, live)?;
            Ok("已重命名并核对目标。".into())
        }
        FileAction::Move(ref dir) | FileAction::Copy(ref dir) => {
            let (ancestors, folder) = open_target(dir)?;
            if !folder.directory {
                return Err("请选择已有的本地文件夹。".into());
            }
            if entry.directory
                && (folder.id == entry.id
                    || final_path(&folder.file)?.starts_with(final_path(&entry.file)?)
                    || ancestors
                        .iter()
                        .any(|ancestor| file_id(ancestor).is_none_or(|id| id == entry.id)))
            {
                return Err("请选择原文件夹及其子目录以外的位置。".into());
            }
            let dest = folder.path.join(leaf);
            if matches!(action, FileAction::Move(_)) {
                if entry.id.0 != folder.id.0 {
                    return Err("移动仅支持同一磁盘卷，请改用复制。".into());
                }
                rename(entry, dest, live)?;
                Ok("已移动并核对目标。".into())
            } else {
                copy(&entry, &dest, 0, None, live)?;
                Ok("已完成复制，原目标保持不变。".into())
            }
        }
        FileAction::Recycle => recycle(entry, live),
    }
}

/// Reopen for DELETE access and compare on the exact handle being renamed.
/// FileRenameInfo rejects cross-volume moves and never falls back to copy/delete.
fn rename(entry: Entry, dest: PathBuf, live: &AtomicBool) -> Result<(), String> {
    if entry.path == dest {
        return Err("目标与原位置相同，请更换名称或目录。".into());
    }
    drop(entry.file);
    let source = OpenOptions::new()
        .access_mode(DELETE | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL,
        )
        .open(&entry.path)
        .map_err(explain)?;
    if file_id(&source) != Some(entry.id) {
        return Err(CHANGED.into());
    }
    let name = wide(&dest);
    if name.len() > 32767 {
        return Err("目标路径过长，请选择更短的路径。".into());
    }
    let bytes = size_of::<FILE_RENAME_INFO>() + name.len() * 2;
    let mut buf = vec![0usize; bytes.div_ceil(size_of::<usize>())];
    let ptr = buf.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    check(live)?;
    // SAFETY: pointer-aligned, zeroed storage includes the full UTF-16 tail.
    // ReplaceIfExists stays false and RootDirectory stays null.
    let ok = unsafe {
        (*ptr).FileNameLength = ((name.len() - 1) * 2) as u32;
        let tail = ptr
            .cast::<u8>()
            .add(offset_of!(FILE_RENAME_INFO, FileName))
            .cast::<u16>();
        std::ptr::copy_nonoverlapping(name.as_ptr(), tail, name.len());
        SetFileInformationByHandle(
            source.as_raw_handle(),
            FileRenameInfo,
            ptr.cast(),
            bytes as u32,
        )
    };
    if ok == 0 {
        return Err(explain(io::Error::last_os_error()));
    }
    drop(source);
    if identity(&dest) != Some(entry.id) {
        return Err("系统已处理，但无法确认新位置，请先核对源目录和目标目录。".into());
    }
    Ok(())
}

unsafe extern "system" fn progress(
    _: i64,
    _: i64,
    _: i64,
    _: i64,
    _: u32,
    _: u32,
    _: HANDLE,
    _: HANDLE,
    data: *const c_void,
) -> u32 {
    // SAFETY: CopyFileExW is synchronous. The caller keeps this AtomicBool alive.
    if unsafe { &*data.cast::<AtomicBool>() }.load(Ordering::Acquire) {
        PROGRESS_CONTINUE
    } else {
        PROGRESS_CANCEL
    }
}

fn copy(
    entry: &Entry,
    dest: &Path,
    depth: usize,
    output_root: Option<Id>,
    live: &AtomicBool,
) -> Result<(), String> {
    check(live)?;
    if output_root == Some(entry.id) {
        return Err("复制目录与来源重叠，已停止。".into());
    }
    if depth >= MAX_DEPTH {
        return Err("文件夹层级过深，已停止复制。".into());
    }
    if entry.directory {
        let children = fs::read_dir(&entry.path).map_err(explain)?;
        fs::create_dir(dest).map_err(explain)?;
        let folder = Entry::open(dest.to_owned())?;
        if !folder.directory || folder.id.1 == 0 {
            return Err(CHANGED.into());
        }
        let output_root = output_root.or(Some(folder.id));
        let visit = || -> Result<(), String> {
            for child in children {
                check(live)?;
                let item = child.map_err(explain)?;
                let source = Entry::open(item.path())?;
                copy(
                    &source,
                    &folder.path.join(item.file_name()),
                    depth + 1,
                    output_root,
                    live,
                )?;
            }
            Ok(())
        };
        return visit().map_err(|e| {
            if depth == 0 {
                format!("{e} 复制未全部完成，请核对目标目录，已复制的内容会保留。")
            } else {
                e
            }
        });
    }
    let src = wide(&entry.path);
    let dst = wide(dest);
    // SAFETY: source and destination are terminated. Source and both directory
    // chains remain pinned. Do not follow an existing destination symlink.
    let copied = unsafe {
        CopyFileExW(
            src.as_ptr(),
            dst.as_ptr(),
            Some(progress),
            (live as *const AtomicBool).cast(),
            null_mut(),
            COPY_FILE_FAIL_IF_EXISTS | COPY_FILE_COPY_SYMLINK,
        )
    };
    if copied == 0 {
        let error = io::Error::last_os_error();
        check(live)?;
        return Err(explain(error));
    }
    Ok(())
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: constructed only after a successful CoInitializeEx on this thread.
        unsafe { CoUninitialize() }
    }
}

fn shell_path(item: &IShellItem) -> Option<PathBuf> {
    // SAFETY: the Shell allocates a nul-terminated name using the COM task allocator.
    unsafe {
        let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        if name.is_null() {
            return None;
        }
        let path = name.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(name.0.cast()));
        path
    }
}

/// Use the dedicated recycle verb. A generic delete with "recycle if
/// possible" is not acceptable, even with confirmation dialogs suppressed.
fn recycle(entry: Entry, live: &AtomicBool) -> Result<String, String> {
    let path = wide(&entry.path);
    let root = [path[0], b':' as u16, b'\\' as u16, 0];
    if entry
        .path
        .components()
        .nth(2)
        .is_some_and(|p| p.as_os_str().eq_ignore_ascii_case("$Recycle.Bin"))
    {
        return Err(UNAVAILABLE.into());
    }
    // SAFETY: the STA and input buffers outlive every Shell object. This
    // operation is invoked only on local, fixed drives with a queryable bin.
    unsafe {
        if GetDriveTypeW(root.as_ptr()) != 3 {
            return Err(UNAVAILABLE.into());
        }
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
            .ok()
            .map_err(|_| UNAVAILABLE)?;
        let _apartment = Apartment;
        let mut info = SHQUERYRBINFO {
            cbSize: size_of::<SHQUERYRBINFO>() as u32,
            ..Default::default()
        };
        SHQueryRecycleBinW(PCWSTR(root.as_ptr()), &mut info).map_err(|_| UNAVAILABLE)?;
        let bin: IShellItem =
            SHGetKnownFolderItem(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None)
                .map_err(|_| UNAVAILABLE)?;
        let source: IShellItem =
            SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None).map_err(|_| UNAVAILABLE)?;
        let folder = source.GetParent().map_err(|_| UNAVAILABLE)?;
        let transfer: ITransferSource = folder
            .BindToHandler(None, &BHID_Transfer)
            .map_err(|_| UNAVAILABLE)?;
        if shell_path(&source).as_deref() != Some(entry.path.as_path())
            || identity(&entry.path) != Some(entry.id)
        {
            return Err(CHANGED.into());
        }
        check(live)?;
        drop(entry.file);
        let recycled = transfer
            .RecycleItem(&source, &bin, TSF_NORMAL.0 as u32)
            .map_err(|_| {
                if identity(&entry.path) == Some(entry.id) {
                    "未能移入回收站，原项目仍在原处。请先核对占用和权限。"
                } else {
                    UNCERTAIN
                }
            })?;
        let in_bin = recycled
            .GetParent()
            .and_then(|p| p.Compare(&bin, SICHINT_CANONICAL.0 as u32))
            .is_ok_and(|order| order == 0);
        let verified_path = shell_path(&recycled).is_some_and(|p| {
            p.components()
                .nth(2)
                .is_some_and(|name| name.as_os_str().eq_ignore_ascii_case("$Recycle.Bin"))
                && identity(&p) == Some(entry.id)
        });
        if !(in_bin || verified_path) || !entry.path.try_exists().is_ok_and(|exists| !exists) {
            return Err(UNCERTAIN.into());
        }
    }
    Ok("已移入回收站，需要时可从回收站还原。".into())
}
