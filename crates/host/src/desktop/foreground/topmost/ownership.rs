//! The user-scoped property lives on the window, not in a plugin session.
//! It survives Host restarts but does not follow a recycled HWND.
use super::{Error, last_error, target_error};
use std::sync::OnceLock;
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, SetLastError},
        UI::WindowsAndMessaging::*,
    },
    core::BOOL,
};

pub(super) fn property_name() -> Result<&'static [u16], Error> {
    // Only the process account and Host variant determine this name.
    // Never cache a failed token lookup or the marker of an actual window.
    static NAME: OnceLock<Vec<u16>> = OnceLock::new();
    if let Some(name) = NAME.get() {
        return Ok(name);
    }
    let mut name = crate::single_instance::instance_name()
        .map_err(|e| ("failed", "USER_SCOPE", e.raw_os_error().map(|c| c as u32)))?;
    name.pop();
    name.extend(".WindowTopmost.v1".encode_utf16().chain(Some(0)));
    Ok(NAME.get_or_init(|| name))
}

#[derive(Clone, Copy)]
pub(super) struct Pin<'a> {
    key: &'a [u16],
    pub(super) hwnd: HWND,
    // On x64 the PID fits above the low bit. A pending asynchronous promotion
    // can still arrive after a timeout, even if the window looks ordinary.
    value: usize,
}

impl<'a> Pin<'a> {
    pub(super) fn find(key: &'a [u16], target: HWND) -> Result<Option<Self>, Error> {
        struct Search<'a> {
            key: &'a [u16],
            target: HWND,
            seen: bool,
            found: Option<Pin<'a>>,
        }
        impl Search<'_> {
            fn complete(&self) -> bool {
                self.seen && self.found.is_some()
            }
        }
        unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> BOOL {
            let search = unsafe { &mut *(data as *mut Search<'_>) };
            search.seen |= hwnd == search.target;
            if search.found.is_none() {
                let value = unsafe { GetPropW(hwnd, search.key.as_ptr()) } as usize;
                if value != 0 {
                    search.found = Some(Pin {
                        key: search.key,
                        hwnd,
                        value,
                    });
                }
            }
            i32::from(!search.complete())
        }
        let mut search = Search {
            key,
            target,
            seen: false,
            found: None,
        };
        unsafe { SetLastError(0) };
        let result = unsafe { EnumWindows(Some(visit), std::ptr::from_mut(&mut search) as LPARAM) };
        // EnumWindows also returns zero when our callback stops the walk.
        if result == 0 && !search.complete() {
            return Err(("failed", "FIND_PREVIOUS", last_error()));
        }
        // Do not pin a window we could not rediscover on the next invocation.
        if !search.seen {
            return Err(("cancelled", "UNSUPPORTED_WINDOW", None));
        }
        Ok(search.found)
    }

    pub(super) fn claim(key: &'a [u16], hwnd: HWND) -> Result<Self, Error> {
        let mut pid = 0;
        unsafe { SetLastError(0) };
        if unsafe { GetWindowThreadProcessId(hwnd, &mut pid) } == 0 {
            return Err(target_error(("PIN_WINDOW_OWNER", last_error())));
        }
        let pin = Self {
            key,
            hwnd,
            value: (pid as usize) << 1 | 1,
        };
        pin.write()?;
        Ok(pin)
    }

    fn write(self) -> Result<(), Error> {
        unsafe { SetLastError(0) };
        if unsafe { SetPropW(self.hwnd, self.key.as_ptr(), self.value as _) } == 0 {
            return Err(target_error(("MARK_PIN", last_error())));
        }
        Ok(())
    }

    pub(super) fn check(self) -> Result<(), Error> {
        let mut pid = 0;
        unsafe { SetLastError(0) };
        if unsafe { GetWindowThreadProcessId(self.hwnd, &mut pid) } == 0 {
            return Err(target_error(("VERIFY_WINDOW_OWNER", last_error())));
        }
        if pid as usize != self.value >> 1 {
            return Err(("cancelled", "TARGET_CHANGED", None));
        }
        unsafe { SetLastError(0) };
        if unsafe { GetPropW(self.hwnd, self.key.as_ptr()) } as usize != self.value {
            return Err(target_error(("VERIFY_WINDOW_MARK", last_error())));
        }
        Ok(())
    }

    pub(super) fn pending(self) -> bool {
        self.value & 1 != 0
    }

    pub(super) fn confirm(mut self) -> Result<Self, Error> {
        self.check()?;
        if self.pending() {
            self.value &= !1;
            self.write()?;
        }
        Ok(self)
    }

    pub(super) fn clear(self) -> Result<(), Error> {
        self.check()?;
        unsafe { SetLastError(0) };
        if unsafe { RemovePropW(self.hwnd, self.key.as_ptr()) }.is_null() {
            return Err(target_error(("UNMARK_PIN", last_error())));
        }
        Ok(())
    }
}
