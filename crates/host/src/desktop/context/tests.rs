use super::*;
use std::ptr::null_mut;
use windows_sys::Win32::UI::Controls::EM_SETSEL;

// A message-only EDIT never takes focus or sends input to the interactive desktop.
struct HiddenEdit(HWND);

impl HiddenEdit {
    fn new() -> Self {
        let class = "EDIT\0".encode_utf16().collect::<Vec<_>>();
        let text = "test fixture\0".encode_utf16().collect::<Vec<_>>();
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                text.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null_mut(),
                null_mut(),
                std::ptr::null(),
            )
        };
        assert!(!hwnd.is_null());
        unsafe { SendMessageW(hwnd, EM_SETSEL, 0, 4) };
        Self(hwnd)
    }
}

impl Drop for HiddenEdit {
    fn drop(&mut self) {
        unsafe { DestroyWindow(self.0) };
    }
}

#[test]
fn native_password_enabled_after_anchor_prevents_body_read() {
    let edit = HiddenEdit::new();
    let stamp = Stamp::for_test_window(edit.0);
    assert!(matches!(
        TrayWatch::start(stamp).native_range(),
        NativeSelection::Range(0x40000)
    ));
    let reads = Cell::new(0);
    let read = || {
        reads.set(reads.get() + 1);
        Ok("fixture")
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    assert_eq!(
        read_body(stamp, || true, || true, deadline, read),
        Ok(Some("fixture"))
    );
    assert_eq!(
        read_body(stamp, || true, || false, deadline, read),
        Ok(None)
    );

    // A provider can still claim the range is readable after the HWND changes style.
    let style = unsafe { GetWindowLongPtrW(edit.0, GWL_STYLE) };
    unsafe { SetWindowLongPtrW(edit.0, GWL_STYLE, style | ES_PASSWORD as isize) };
    assert!(matches!(
        TrayWatch::start(stamp).native_range(),
        NativeSelection::Protected
    ));
    assert_eq!(
        read_body(stamp, || true, || true, deadline, read),
        Err(lesportal_ui::zh!("context.protected").into())
    );
    assert_eq!(reads.get(), 1);
}
