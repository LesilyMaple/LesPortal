//! The current user's Startup shortcut is the source of truth. No Run key,
//! second launcher or preference in a switchable library is needed.
use super::profile;
use std::{
    ffi::OsString,
    fs, io,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows::{
    Win32::{
        Storage::FileSystem::CopyFileW,
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoTaskMemFree, CoUninitialize, IPersistFile, STGM_READ,
        },
        UI::Shell::{
            FOLDERID_Startup, IShellLinkW, KF_FLAG_CREATE, KF_FLAG_DONT_VERIFY,
            SHGetKnownFolderPath, SLGP_RAWPATH, ShellLink,
        },
    },
    core::{HSTRING, Interface, w},
};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_BINARY, RegGetValueW},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Enabled,
    Disabled,
    Blocked,
    Conflict,
    Failed,
}

pub(crate) fn available() -> bool {
    !cfg!(any(test, debug_assertions))
        && super::switchable()
        && super::RUNTIME.get().is_some_and(|r| !r.temporary)
}

pub(crate) fn initialize() -> Status {
    run(std::env::var_os("LESPORTAL_UPDATE_HEALTH").is_none(), None)
}

pub(crate) fn update(enabled: Option<bool>) -> Status {
    run(false, enabled)
}

fn run(initialize: bool, enabled: Option<bool>) -> Status {
    if !available() {
        return Status::Failed;
    }
    match apply(initialize, enabled) {
        Ok(status) => status,
        Err(e) => {
            crate::platform_log::record("login_start", None, e.raw_os_error());
            Status::Failed
        }
    }
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

fn apply(initialize: bool, enabled: Option<bool>) -> io::Result<Status> {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
    let _apartment = Apartment;
    let ordinary = initialize && !crate::background_start();
    let flags = if enabled == Some(true) || ordinary {
        KF_FLAG_CREATE
    } else {
        KF_FLAG_DONT_VERIFY
    };
    let folder = unsafe {
        let raw = SHGetKnownFolderPath(&FOLDERID_Startup, flags, None)?;
        let path = PathBuf::from(OsString::from_wide(raw.as_wide()));
        CoTaskMemFree(Some(raw.as_ptr().cast()));
        path
    };
    if !profile::present(&folder)? {
        return Ok(Status::Disabled);
    }
    let _pins = profile::pin(&folder)?;
    let path = folder.join("LesPortal.lnk");
    let exe = std::env::current_exe()?;
    let before = inspect(&path, &exe)?;
    if before == Status::Conflict || (!initialize && enabled.is_none()) {
        return Ok(before);
    }

    // Apply the default once per portable copy. Removing the shortcut through
    // Windows or switching libraries must not silently undo the user's choice.
    let marker = super::current()?
        .directory
        .join("App/Runtime/login-start.initialized");
    let first = !profile::present(&marker)?;
    // A background launch can adopt an existing link, never add one.
    if initialize && (!first || (!ordinary && before == Status::Disabled)) {
        return Ok(before);
    }
    if before == Status::Disabled && (enabled == Some(true) || (ordinary && !blocked()?)) {
        create(&path, &exe)?;
    }
    if first {
        fs::File::create_new(&marker)?;
    }
    if enabled == Some(false)
        && before == Status::Enabled
        && inspect(&path, &exe)? == Status::Enabled
    {
        fs::remove_file(&path)?;
    }
    inspect(&path, &exe)
}

// Read the user's Windows Startup Apps decision, never change it or
// bypass it with a new filename.
fn blocked() -> io::Result<bool> {
    let mut value = [0u8; 32];
    let mut size = value.len() as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            windows_sys::w!(
                r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\StartupFolder"
            ),
            windows_sys::w!("LesPortal.lnk"),
            RRF_RT_REG_BINARY,
            null_mut(),
            value.as_mut_ptr().cast(),
            &mut size,
        )
    };
    match result {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(false),
        ERROR_SUCCESS => Ok(size < 4 || !matches!(value[0], 2 | 6)),
        code => Err(io::Error::from_raw_os_error(code as i32)),
    }
}

fn inspect(path: &Path, exe: &Path) -> io::Result<Status> {
    if !profile::present(path)? {
        return Ok(Status::Disabled);
    }
    let file = profile::checked(crate::catalog::update_file(path))?;
    if profile::ordinary(&file).is_err() {
        return Ok(Status::Conflict);
    }
    let link: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)? };
    let persist: IPersistFile = link.cast()?;
    let mut target = vec![0u16; 32768];
    let mut args = vec![0u16; 32768];
    unsafe {
        // Never resolve a missing target interactively or follow link tracking.
        if persist
            .Load(&HSTRING::from(path.as_os_str()), STGM_READ)
            .is_err()
        {
            return Ok(Status::Conflict);
        }
        link.GetPath(&mut target, null_mut(), SLGP_RAWPATH.0 as u32)?;
        link.GetArguments(&mut args)?;
    }
    let target = OsString::from_wide(target.split(|&c| c == 0).next().unwrap_or_default());
    let args = OsString::from_wide(args.split(|&c| c == 0).next().unwrap_or_default());
    Ok(
        if !profile::same(Path::new(&target), exe) || args != "--background" {
            Status::Conflict
        } else if blocked()? {
            Status::Blocked
        } else {
            Status::Enabled
        },
    )
}

fn create(path: &Path, exe: &Path) -> io::Result<()> {
    let temp = tempfile::Builder::new()
        .suffix(".lnk")
        .tempfile()?
        .into_temp_path();
    let source = HSTRING::from(temp.as_os_str());
    let program = HSTRING::from(exe.as_os_str());
    let directory = HSTRING::from(super::current()?.directory.as_os_str());
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&program)?;
        link.SetArguments(w!("--background"))?;
        link.SetWorkingDirectory(&directory)?;
        link.SetIconLocation(&program, 0)?;
        let persist: IPersistFile = link.cast()?;
        persist.Save(&source, true)?;
        // Never replace a shortcut created between inspection and publication.
        CopyFileW(&source, &HSTRING::from(path.as_os_str()), true)?;
    }
    Ok(())
}
