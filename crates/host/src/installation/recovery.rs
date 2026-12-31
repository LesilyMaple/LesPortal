//! Before the GPUI event loop starts, use the same Windows startup-dialog
//! path as the other fatal startup errors. Never create an empty fallback.
use std::{
    ffi::OsString,
    io,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows::{
    Win32::{
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoTaskMemFree, CoUninitialize,
        },
        UI::Shell::{
            FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog,
            IFileOpenDialog, SIGDN_FILESYSPATH,
        },
    },
    core::{HRESULT, w},
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    IDCONTINUE, IDTRYAGAIN, IDYES, MB_CANCELTRYCONTINUE, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO,
    MessageBoxW,
};

pub(super) enum Action {
    Cancel,
    Retry,
    Select(PathBuf),
}

fn message(text: &str, flags: u32) -> i32 {
    let text = text.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    unsafe {
        MessageBoxW(
            null_mut(),
            text.as_ptr(),
            windows_sys::w!("LesPortal · 数据目录"),
            flags | MB_ICONWARNING | MB_DEFBUTTON2,
        )
    }
}

pub(super) fn ask(error: &io::Error) -> io::Result<Action> {
    let text = format!(
        "无法打开免安装版数据目录。\n{error}\n\n恢复原目录或接入原磁盘后，请重试。\n选择「继续」可重新选择数据目录。选择「取消」将退出。"
    );
    match message(&text, MB_CANCELTRYCONTINUE) {
        IDTRYAGAIN => Ok(Action::Retry),
        IDCONTINUE => choose()
            .map(|target| target.map_or(Action::Cancel, Action::Select))
            .map_err(io::Error::other),
        _ => Ok(Action::Cancel),
    }
}

pub(super) fn confirm_empty(path: &Path) -> bool {
    let text = format!(
        "所选目录没有 LesPortal 数据。\n{}\n\n是否在这里创建新库？原目录和数据将保留。",
        path.display()
    );
    message(&text, MB_YESNO) == IDYES
}

fn choose() -> windows::core::Result<Option<PathBuf>> {
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() }
        }
    }
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let _com = Apartment;
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetTitle(w!("选择已有的免安装版数据目录或空目录"))?;
        dialog.SetOptions(
            dialog.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST,
        )?;
        if let Err(e) = dialog.Show(None) {
            if e.code() == HRESULT::from_win32(1223) {
                return Ok(None);
            }
            return Err(e);
        }
        let raw = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = PathBuf::from(OsString::from_wide(raw.as_wide()));
        CoTaskMemFree(Some(raw.as_ptr().cast()));
        Ok(Some(path))
    }
}
