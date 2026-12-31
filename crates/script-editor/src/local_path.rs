//! Windows locations that may be inspected without opening an unconfirmed network share.
use std::{
    env,
    ffi::OsStr,
    os::windows::ffi::OsStrExt,
    path::{Component, Path, PathBuf, Prefix},
};
use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;

// An archive may name a remote share or a device. Inspect syntax and the drive type
// before any metadata/content read; probing an unselected share can start network I/O.
fn drive_kind(letter: u8) -> u32 {
    let root = format!("{}:\\", letter as char);
    let root: Vec<_> = OsStr::new(&root).encode_wide().chain([0]).collect();
    unsafe { GetDriveTypeW(root.as_ptr()) }
}

pub fn needs_explicit_probe(path: &Path) -> bool {
    matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::UNC(..)) || matches!(p.kind(), Prefix::Disk(letter) if path.has_root() && drive_kind(letter) == 4))
}

pub fn probe_allowed(path: &Path, approvals: &[String]) -> bool {
    let text = path.as_os_str().to_string_lossy();
    let confirmed = approvals
        .iter()
        .any(|v| OsStr::new(v).eq_ignore_ascii_case(path.as_os_str()));
    match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(letter) if path.has_root() => {
                let kind = drive_kind(letter);
                // DRIVE_REMOVABLE, FIXED, CDROM and RAMDISK.
                matches!(kind, 2 | 3 | 5 | 6) || (kind == 4 && confirmed)
            }
            Prefix::UNC(..) => confirmed,
            _ => false,
        },
        _ => {
            !text.starts_with(['\\', '/']) && !text.contains(':') && path.components().count() == 1
        }
    }
}

pub fn local_program(name: &str) -> Option<PathBuf> {
    let file = Path::new(name);
    if file.components().count() != 1
        || !matches!(file.components().next(), Some(Component::Normal(_)))
    {
        return None;
    }
    let file = if file.extension().is_none() {
        file.with_extension("exe")
    } else {
        file.to_owned()
    };
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|dir| dir.is_absolute() && probe_allowed(dir, &[]))
        .map(|d| d.join(&file))
        .find(|p| p.is_file())
}
