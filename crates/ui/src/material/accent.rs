//! Windows accent policies used by the GPUI backend and the opt-in Win10 host backdrop.
use std::{ffi::c_void, mem::size_of, sync::OnceLock};
use windows::{
    Win32::Foundation::E_FAIL,
    core::{Error, Result},
};
use windows_sys::Win32::{
    Foundation::{ERROR_PROC_NOT_FOUND, HWND},
    System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
};

const WCA_ACCENT_POLICY: u32 = 19;

#[repr(C)]
struct AccentPolicy {
    state: u32,
    flags: u32,
    gradient_color: u32,
    animation_id: u32,
}

#[repr(C)]
struct Attribute {
    kind: u32,
    data: *mut c_void,
    size: usize,
}

type SetAttribute = unsafe extern "system" fn(HWND, *mut Attribute) -> i32;

fn apply(hwnd: HWND, state: u32, flags: u32, gradient_color: u32) -> Result<()> {
    static SET: OnceLock<Option<SetAttribute>> = OnceLock::new();
    let set = SET
        .get_or_init(|| unsafe {
            let module = GetModuleHandleW(windows_sys::w!("user32.dll"));
            if module.is_null() {
                return None;
            }
            // The User32 entry point has no import library. This is its native ABI.
            let symbol = GetProcAddress(module, windows_sys::s!("SetWindowCompositionAttribute"))?;
            Some(std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                SetAttribute,
            >(symbol))
        })
        .ok_or_else(|| Error::from(windows::core::HRESULT::from_win32(ERROR_PROC_NOT_FOUND)))?;
    let mut policy = AccentPolicy {
        state,
        flags,
        gradient_color,
        animation_id: 0,
    };
    let mut attr = Attribute {
        kind: WCA_ACCENT_POLICY,
        data: (&raw mut policy).cast(),
        size: size_of::<AccentPolicy>(),
    };
    if unsafe { set(hwnd, &raw mut attr) } == 0 {
        // This call does not guarantee a useful last-error code.
        return Err(Error::new(
            E_FAIL,
            format!("Windows 拒绝窗口合成策略 {state}"),
        ));
    }
    Ok(())
}

/// Win10 compatibility path from Win32Acrylic. Use only on the auxiliary HWND,
/// otherwise GPUI's foreground transparency policy would overwrite the host backdrop.
pub(super) fn enable_host_backdrop(hwnd: HWND) -> Result<()> {
    apply(hwnd, 5, 0, 0)
}

// GPUI ignores User32's return value. Reapply its identical policy on transitions so
// that a rejected request is never recorded as a successful system or Gaussian blur.
pub(super) fn transparent_foreground(hwnd: HWND) -> Result<()> {
    apply(hwnd, 2, 2, 0)
}

pub(super) fn system_blur(hwnd: HWND) -> Result<()> {
    apply(hwnd, 4, 0, 0x0100_0000)
}

pub(super) fn clear(hwnd: HWND) -> Result<()> {
    apply(hwnd, 0, 2, 0)
}
