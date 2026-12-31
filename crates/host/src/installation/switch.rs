use super::{
    Installation, current,
    profile::{self, Access, checked},
};
use crate::catalog;
use std::{
    fs::{self, File},
    io,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};

static PENDING: Mutex<Option<ProfileChange>> = Mutex::new(None);

#[derive(Clone, Debug)]
pub(crate) struct ProfileChange {
    pub target: PathBuf,
    pub source: Option<PathBuf>,
    // A removable drive or a renamed parent must not redirect a confirmed
    // operation between the folder preview and service shutdown.
    _guards: Arc<Vec<File>>,
}

fn movable() -> io::Result<&'static Installation> {
    current().and_then(|i| {
        if i.movable {
            profile::require_recovered(&i.profile)?;
            Ok(i)
        } else {
            Err(io::Error::other("当前版本使用固定数据目录"))
        }
    })
}

pub(crate) fn prepare_switch(target: PathBuf) -> io::Result<ProfileChange> {
    let install = movable()?;
    if profile::same(&target, &install.directory.join("UserData")) && !profile::present(&target)? {
        fs::create_dir(&target)?;
    }
    let mut guards = profile::validate(&target, &install.directory)?;
    profile::separate(&install.profile.canonicalize()?, &target.canonicalize()?)?;
    let existing = profile::populated(&target)?;
    if existing {
        guards.extend(profile::inspect(&target, Access::Existing)?);
    } else {
        profile::require_empty(&target)?;
        guards.extend(profile::validate(&install.profile, &install.directory)?);
    }
    Ok(ProfileChange {
        target,
        source: (!existing).then(|| install.profile.clone()),
        _guards: Arc::new(guards),
    })
}

pub(crate) fn queue_switch(change: ProfileChange) -> io::Result<()> {
    movable()?;
    let mut pending = PENDING.lock().unwrap();
    if pending.is_some() {
        return Err(io::Error::other("已有目录更改等待重启"));
    }
    *pending = Some(change);
    Ok(())
}

pub(crate) fn cancel_switch() {
    PENDING.lock().unwrap().take();
}

// Called while the process still holds the single-instance mutex, after all
// library, plugin, diagnostic and appearance writers have stopped.
pub(crate) fn finish_switch() -> io::Result<bool> {
    let Some(change) = PENDING.lock().unwrap().take() else {
        return Ok(false);
    };
    apply(&change).inspect_err(|error| profile::diagnostic("profile_switch", error))?;
    Ok(true)
}

fn apply(change: &ProfileChange) -> io::Result<()> {
    let install = movable()?;
    let target = &change.target;
    let _pins = profile::validate(target, &install.directory)?;
    profile::separate(&install.profile.canonicalize()?, &target.canonicalize()?)?;
    if let Some(source) = &change.source {
        let _source = profile::validate(source, &install.directory)?;
        profile::separate(&source.canonicalize()?, &target.canonicalize()?)?;
        profile::require_empty(target)?;
        let _tree = profile::inspect(source, Access::Source)?;
        copy(source, target)?;
    }
    let _tree = profile::inspect(target, Access::Verify)?;
    let _lock = checked(catalog::update_lock(&target.join("Data/Platform")))?;
    profile::require_recovered(target)?;
    profile::persist(&install.directory, target)
}

fn publish(source: &Path, target: &Path) -> io::Result<()> {
    let wide = |p: &Path| {
        p.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>()
    };
    let from = wide(source);
    let to = wide(target);
    // Same-volume rename only, with no replacement of a concurrent file.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn copy(source: &Path, target: &Path) -> io::Result<()> {
    let stage = tempfile::Builder::new()
        .prefix(".lesportal-copy-")
        .tempdir_in(target)?;
    let _staging = checked(catalog::profile_directory(stage.path()))?;
    for name in profile::TREES {
        let origin = source.join(name);
        if name == "Updates" && !profile::present(&origin)? {
            continue;
        }
        let dest = stage.path().join(name);
        fs::create_dir(&dest)?;
        checked(catalog::copy_profile_tree(&origin, &dest))?;
    }
    profile::inspect(stage.path(), Access::Verify)?;
    // Publish the database last. If interrupted, the old pointer and original
    // files remain authoritative; a partial copy never looks like an old DB.
    for name in profile::TREES {
        let from = stage.path().join(name);
        if profile::present(&from)? {
            publish(&from, &target.join(name))?;
        }
    }
    Ok(())
}
