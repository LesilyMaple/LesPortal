use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::{
    Foundation::{GlobalFree, HWND},
    System::{
        DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
        Ole::CF_UNICODETEXT,
    },
};

pub(crate) enum CopyError {
    ClipboardUnavailable,
    EmbeddedNul,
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
        let transferred = EmptyClipboard() != 0
            && !SetClipboardData(u32::from(CF_UNICODETEXT), allocation).is_null();
        CloseClipboard();
        // SetClipboardData transfers ownership to the system only on success.
        if !transferred {
            GlobalFree(allocation);
            return Err(CopyError::ClipboardUnavailable);
        }
        Ok(())
    }
}
