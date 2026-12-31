use crate::Failure;
use std::{
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{GetLastError, GlobalFree, HWND, RPC_E_CHANGED_MODE},
    Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, GetDriveTypeW, GetFileAttributesW, INVALID_FILE_ATTRIBUTES,
    },
    System::{
        Com::{
            COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree,
            CoUninitialize,
        },
        DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
        Ole::CF_UNICODETEXT,
        WindowsProgramming::{DRIVE_CDROM, DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE},
    },
    UI::{
        Shell::{SHOpenFolderAndSelectItems, SHParseDisplayName, ShellExecuteW},
        WindowsAndMessaging::SW_SHOWNORMAL,
    },
};

fn last_error(step: &'static str, message: &'static str) -> Failure {
    let code = unsafe { GetLastError() };
    let failure = Failure::new(step, message);
    if code == 0 {
        failure
    } else {
        failure.system(code)
    }
}

fn with_shell(action: impl FnOnce() -> Result<(), Failure>) -> Result<(), Failure> {
    let mode = COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE;
    let hr = unsafe { CoInitializeEx(null(), mode as u32) };
    // A GPUI worker may already have initialized COM in a different apartment.
    if hr < 0 && hr != RPC_E_CHANGED_MODE {
        return Err(
            Failure::new("SHELL_INIT_FAILED", "无法连接系统服务，请重试。").system(hr as u32),
        );
    }
    let result = action();
    if hr >= 0 {
        unsafe { CoUninitialize() };
    }
    result
}

pub(super) fn open_web(url: &url::Url) -> Result<(), Failure> {
    if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
        return Err(Failure::new(
            "WEB_URL_INVALID",
            "请选择完整的 HTTP 或 HTTPS 网址。",
        ));
    }
    let wide: Vec<_> = url.as_str().encode_utf16().chain(Some(0)).collect();
    with_shell(|| {
        let status = unsafe {
            ShellExecuteW(
                null_mut(),
                windows_sys::w!("open"),
                wide.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        } as isize;
        if status <= 32 {
            return Err(
                Failure::new("WEB_OPEN_FAILED", "无法打开网页，请检查默认浏览器。")
                    .system(status as u32),
            );
        }
        Ok(())
    })
}

fn device_name(part: &str) -> bool {
    let stem = part
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|suffix| {
            matches!(suffix.as_bytes(), [b'1'..=b'9']) || matches!(suffix, "¹" | "²" | "³")
        })
}

pub(super) fn reveal(path: &Path) -> Result<(), Failure> {
    let invalid = || Failure::new("PATH_INVALID", "请选择带盘符的本地文件或文件夹路径。");
    let path = path.to_str().ok_or_else(invalid)?.replace('/', "\\");
    let [letter, b':', b'\\', ..] = path.as_bytes() else {
        return Err(invalid());
    };
    if !letter.is_ascii_alphabetic()
        || path[3..].contains([':', '"', '*', '?', '|', '<', '>'])
        || path.chars().any(char::is_control)
        || path[3..].split('\\').any(device_name)
    {
        return Err(invalid());
    }
    let root = [*letter as u16, ':' as u16, '\\' as u16, 0];
    if !matches!(
        unsafe { GetDriveTypeW(root.as_ptr()) },
        DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK | DRIVE_CDROM
    ) {
        return Err(invalid());
    }
    let wide: Vec<_> = path.encode_utf16().chain(Some(0)).collect();
    let attributes = unsafe { GetFileAttributesW(wide.as_ptr()) };
    if attributes == INVALID_FILE_ATTRIBUTES {
        return Err(last_error(
            "PATH_READ_FAILED",
            "无法访问该路径，请检查路径和访问权限。",
        ));
    }
    with_shell(|| {
        if attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            let status = unsafe {
                ShellExecuteW(
                    null_mut(),
                    windows_sys::w!("explore"),
                    wide.as_ptr(),
                    null(),
                    null(),
                    SW_SHOWNORMAL,
                )
            } as isize;
            if status <= 32 {
                return Err(
                    Failure::new("FOLDER_OPEN_FAILED", "无法打开文件夹，请检查路径。")
                        .system(status as u32),
                );
            }
            return Ok(());
        }
        // Passing a full PIDL and zero children selects the file in its parent.
        // Never pass files to ShellExecute, including shortcuts and executables.
        let mut item = null_mut();
        let hr = unsafe { SHParseDisplayName(wide.as_ptr(), null_mut(), &mut item, 0, null_mut()) };
        if hr < 0 || item.is_null() {
            return Err(
                Failure::new("FILE_PARSE_FAILED", "无法识别文件，请检查路径。").system(hr as u32),
            );
        }
        let hr = unsafe { SHOpenFolderAndSelectItems(item, 0, null(), 0) };
        unsafe { CoTaskMemFree(item.cast()) };
        if hr < 0 {
            return Err(
                Failure::new("FILE_REVEAL_FAILED", "无法定位文件，请检查路径。").system(hr as u32),
            );
        }
        Ok(())
    })
}

pub(super) fn copy(hwnd: u64, text: &str) -> Result<(), Failure> {
    if hwnd == 0 || text.contains('\0') {
        return Err(Failure::new(
            "COPY_TEXT_INVALID",
            "无法将完整文本写入剪贴板。",
        ));
    }
    let wide: Vec<_> = text.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let allocation = GlobalAlloc(GMEM_MOVEABLE, std::mem::size_of_val(wide.as_slice()));
        if allocation.is_null() {
            return Err(last_error("COPY_ALLOC_FAILED", "复制失败，请重试。"));
        }
        let dst = GlobalLock(allocation).cast::<u16>();
        if dst.is_null() {
            let error = last_error("COPY_LOCK_FAILED", "复制失败，请重试。");
            GlobalFree(allocation);
            return Err(error);
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
        // A zero return is normal when the last lock was released.
        if GlobalUnlock(allocation) == 0 && GetLastError() != 0 {
            let error = last_error("COPY_UNLOCK_FAILED", "复制失败，请重试。");
            GlobalFree(allocation);
            return Err(error);
        }
        if OpenClipboard(hwnd as HWND) == 0 {
            let error = last_error("COPY_OPEN_FAILED", "剪贴板正忙或不可用，请重试。");
            GlobalFree(allocation);
            return Err(error);
        }
        let result = if EmptyClipboard() == 0 {
            Err(last_error("COPY_EMPTY_FAILED", "无法写入剪贴板，请重试。"))
        } else if SetClipboardData(CF_UNICODETEXT.into(), allocation).is_null() {
            Err(last_error(
                "COPY_SET_FAILED",
                "剪贴板已清空，文本写入失败，请重试。",
            ))
        } else {
            Ok(())
        };
        // Only a successful SetClipboardData transfers ownership to Windows.
        if result.is_err() {
            GlobalFree(allocation);
        }
        if CloseClipboard() == 0 && result.is_ok() {
            return Err(last_error(
                "COPY_CLOSE_FAILED",
                "已写入文本，剪贴板未能释放，请重试。",
            ));
        }
        result
    }
}
