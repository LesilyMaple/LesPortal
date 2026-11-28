use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::{
    Foundation::{GlobalFree, HWND},
    System::{
        DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
        Ole::CF_UNICODETEXT,
    },
};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CopyError {
    ClipboardUnavailable,
    ClearedWithoutCopy,
    EmbeddedNul,
}

fn replace_contents(
    empty: impl FnOnce() -> bool,
    set: impl FnOnce() -> bool,
) -> Result<(), CopyError> {
    if !empty() {
        return Err(CopyError::ClipboardUnavailable);
    }
    if !set() {
        return Err(CopyError::ClearedWithoutCopy);
    }
    Ok(())
}

pub(crate) fn copy_result(window: &gpui_kit::Window, text: &str) -> Result<(), CopyError> {
    // CF_UNICODETEXT ends at the first NUL. A partial result is not a delivery.
    if text.contains('\0') {
        return Err(CopyError::EmbeddedNul);
    }
    let Some(RawWindowHandle::Win32(owner)) = HasWindowHandle::window_handle(window)
        .ok()
        .map(|handle| handle.as_raw())
    else {
        return Err(CopyError::ClipboardUnavailable);
    };
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let allocation = GlobalAlloc(GMEM_MOVEABLE, std::mem::size_of_val(wide.as_slice()));
        if allocation.is_null() {
            return Err(CopyError::ClipboardUnavailable);
        }
        let destination = GlobalLock(allocation).cast::<u16>();
        if destination.is_null() {
            GlobalFree(allocation);
            return Err(CopyError::ClipboardUnavailable);
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), destination, wide.len());
        GlobalUnlock(allocation);
        if OpenClipboard(owner.hwnd.get() as HWND) == 0 {
            GlobalFree(allocation);
            return Err(CopyError::ClipboardUnavailable);
        }
        let result = replace_contents(
            || EmptyClipboard() != 0,
            || !SetClipboardData(u32::from(CF_UNICODETEXT), allocation).is_null(),
        );
        CloseClipboard();
        // SetClipboardData transfers ownership to the system only on success.
        if result.is_err() {
            GlobalFree(allocation);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_failure_reports_whether_the_previous_contents_were_cleared() {
        let clipboard = std::cell::Cell::new("old");
        assert_eq!(
            replace_contents(|| false, || panic!("cannot write without clearing")),
            Err(CopyError::ClipboardUnavailable)
        );
        assert_eq!(clipboard.get(), "old");
        assert_eq!(
            replace_contents(
                || {
                    clipboard.set("");
                    true
                },
                || false
            ),
            Err(CopyError::ClearedWithoutCopy)
        );
        assert_eq!(clipboard.get(), "");
        assert_eq!(
            replace_contents(
                || true,
                || {
                    clipboard.set("new");
                    true
                }
            ),
            Ok(())
        );
        assert_eq!(clipboard.get(), "new");
    }
}
