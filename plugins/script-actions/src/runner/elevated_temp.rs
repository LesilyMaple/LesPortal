use super::{Result, capture::wide, io_error};
use std::{
    ffi::{OsStr, OsString},
    fs::{self, File, OpenOptions},
    io,
    os::windows::{ffi::OsStringExt, fs::OpenOptionsExt},
    path::PathBuf,
    ptr::null_mut,
};
use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{Authorization::*, SECURITY_ATTRIBUTES},
    Storage::FileSystem::*,
    System::SystemInformation::GetSystemWindowsDirectoryW,
};

/// A medium-integrity process must not change an inline file after UAC has
/// approved it and before the elevated interpreter opens it by name.
pub(super) struct ElevatedTemp {
    pub path: PathBuf,
    directory: Option<File>,
}
impl ElevatedTemp {
    pub fn new() -> Result<Self> {
        let mut windows = [0u16; 32768];
        let n = unsafe { GetSystemWindowsDirectoryW(windows.as_mut_ptr(), windows.len() as u32) };
        if n == 0 || n as usize >= windows.len() {
            return Err(io_error("SYSTEM_TEMP")(io::Error::last_os_error()));
        }
        let path = PathBuf::from(OsString::from_wide(&windows[..n as usize]))
            .join("Temp")
            .join(format!("LesPortal-{}", Uuid::new_v4()));
        let mut descriptor = null_mut();
        // The label is inherited by files. It also protects this directory's
        // descriptor from writes using the unelevated token of the same user.
        let sddl = wide(OsStr::new(
            "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)S:(ML;OICI;NW;;;HI)",
        ));
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        } == 0
        {
            return Err(io_error("TEMP_SECURITY")(io::Error::last_os_error()));
        }
        let attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let ok = unsafe { CreateDirectoryW(wide(path.as_os_str()).as_ptr(), &attrs) };
        let e = if ok == 0 {
            Some(io::Error::last_os_error())
        } else {
            None
        };
        unsafe {
            LocalFree(descriptor);
        }
        if let Some(e) = e {
            return Err(io_error("ELEVATED_TEMP_CREATE")(e));
        }
        let mut dir = Self {
            path,
            directory: None,
        };
        dir.directory = Some(
            OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&dir.path)
                .map_err(io_error("ELEVATED_TEMP_LOCK"))?,
        );
        Ok(dir)
    }
}
impl Drop for ElevatedTemp {
    fn drop(&mut self) {
        drop(self.directory.take());
        let _ = fs::remove_dir(&self.path);
    }
}
