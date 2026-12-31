//! An independent copy of this release handles replacements after the GUI,
//! plugin workers and SQLite have shut down. Only launch it from an explicit
//! handoff, or to recover a journal left by an interrupted replacement.
use super::{
    PLATFORM, PROFILE_PENDING, WORK,
    backup::{self, EXE},
    index::{self, Release, VERSION},
    model, storage, supported,
};
use crate::{
    catalog::{self, CatalogResult as Result},
    installation::{self, Installation},
};
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, ExitCode, Stdio},
    sync::atomic::{AtomicU8, Ordering},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const HELPER: &str = "lesportal-update.exe";
const HEALTH: &str = "LESPORTAL_UPDATE_HEALTH";
const PENDING: &str = "pending";
const PREVIOUS: &str = "previous-host";
static STARTED: AtomicU8 = AtomicU8::new(0);

// Pin every parent before creating or opening the next directory. In
// particular, a junction at App or Runtime must not redirect the helper.
pub(super) fn pin_work(dir: &Path, create: bool) -> io::Result<Vec<File>> {
    let mut path = dir.to_owned();
    let mut pins = vec![catalog::profile_directory(dir).map_err(io::Error::other)?];
    for part in Path::new(WORK) {
        path.push(part);
        if create {
            match fs::create_dir(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        pins.push(catalog::profile_directory(&path).map_err(io::Error::other)?);
    }
    Ok(pins)
}

#[derive(Serialize, Deserialize)]
struct Request {
    pid: u32,
    profile: PathBuf,
    rollback: bool,
    recover: bool,
}
#[derive(Serialize, Deserialize)]
struct Journal {
    id: String,
    profile: PathBuf,
    target: String,
    undo: bool,
    identity: String,
}

pub(super) fn previous(app: &Installation) -> Option<String> {
    let platform = app.profile.join(PLATFORM);
    let path = storage(app).join(PREVIOUS);
    let point = backup::point(&app.directory, &platform, &path).ok()?;
    (point.successor == VERSION).then_some(point.version)
}

pub(super) fn last_error(app: &Installation) -> Option<String> {
    let path = storage(app).join("last-error");
    let reason = fs::read_to_string(&path).ok()?;
    let _ = fs::remove_file(path);
    Some(reason)
}

fn lock(work: &Path) -> Result<File> {
    let lock = File::options()
        .read(true)
        .write(true)
        .truncate(false)
        .create(true)
        .open(work.join("update.lock"))?;
    lock.try_lock()
        .map_err(|_| "正在更新主程序，请稍后重试。")?;
    Ok(lock)
}
pub(super) fn preflight(app: &Installation) -> std::result::Result<(), String> {
    let work = app.directory.join(WORK);
    let _pins = pin_work(&app.directory, true)
        .map_err(|e| format!("程序目录不可写，请退出并手动更新。{e}"))?;
    let _lock = lock(&work).map_err(|e| e.to_string())?;
    if work.join(PENDING).exists() {
        return Err("有未结束的更新，请先重新启动。".into());
    }
    tempfile::NamedTempFile::new_in(work)
        .map_err(|e| format!("无法暂存主程序，请检查权限：{e}"))?;
    Ok(())
}

// Keep the executable handle pinned from validation through CreateProcess.
// The helper derives the program directory from its own position, never a
// download, a user-provided executable path or a network response.
fn handoff(dir: &Path, request: Request) -> Result<()> {
    let work = dir.join(WORK);
    let _pins = pin_work(dir, false)?;
    let _lock = lock(&work)?;
    let helper = work.join(HELPER);
    let mut tmp = tempfile::NamedTempFile::new_in(&work)?;
    let mut exe = catalog::update_file(&env::current_exe()?)?;
    io::copy(&mut exe, &mut tmp)?;
    tmp.as_file().sync_all()?;
    tmp.persist(&helper)?;
    let _pinned = catalog::update_file(&helper)?;
    if backup::hash_file(&helper)? != backup::hash_file(&env::current_exe()?)? {
        return Err("更新程序校验失败。".into());
    }
    let mut proc = Command::new(&helper)
        .current_dir(&work)
        .arg("--apply-host-update")
        .stdin(Stdio::piped())
        .spawn()?;
    let mut input = proc.stdin.take().ok_or("无法建立更新进程通道")?;
    input.write_all(&crate::private_data::seal(&serde_json::to_vec(&request)?)?)?;
    Ok(())
}

pub(crate) fn finish(app: &Installation) -> io::Result<bool> {
    let Some(rollback) = model().restart.take() else {
        return Ok(false);
    };
    if !supported() {
        return Err(io::Error::other("本机开发入口不接受公开更新。"));
    }
    handoff(
        &app.directory,
        Request {
            pid: std::process::id(),
            profile: app.profile.clone(),
            rollback,
            recover: false,
        },
    )
    .map_err(io::Error::other)?;
    Ok(true)
}

// Before opening SQLite, check for an unacknowledged switch. Recovery is
// independent of whether the newly installed Host understands the old schema.
pub(crate) fn interrupted() -> io::Result<bool> {
    if !cfg!(feature = "public-release") {
        return Ok(false);
    }
    let exe = env::current_exe()?;
    if !exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case(EXE)) {
        return Ok(false);
    }
    let dir = exe
        .parent()
        .ok_or_else(|| io::Error::other("无法定位程序目录"))?;
    let work = dir.join(WORK);
    if !work.try_exists()? {
        return Ok(false);
    }
    let _pins = pin_work(dir, false)?;
    let marker = work.join(PENDING);
    if marker.try_exists()? {
        let journal: Journal = backup::read(&marker).map_err(io::Error::other)?;
        let platform = journal.profile.join(PLATFORM);
        let _store = catalog::profile_directory(&platform).map_err(io::Error::other)?;
        let pending = platform.join(PROFILE_PENDING);
        if !pending.try_exists()? {
            // Crash between creating the two markers, or after a completed commit.
            // The state of the shared profile is authoritative.
            let _active = lock(&work).map_err(io::Error::other)?;
            fs::remove_file(marker)?;
            return Ok(false);
        }
        if backup::read::<String>(&pending).map_err(io::Error::other)? != journal.id {
            return Err(io::Error::other("请先从上次执行升级的程序目录恢复数据。"));
        }
        if env::var(HEALTH).is_ok_and(|v| v == journal.id) && journal.target == VERSION {
            return Ok(false);
        }
        // Recovery can launch an interactive helper and reopen the main window.
        if crate::background_start() {
            return Err(io::Error::other("请正常启动 LesPortal 以完成更新恢复。"));
        }
        handoff(
            dir,
            Request {
                pid: std::process::id(),
                profile: journal.profile,
                rollback: false,
                recover: true,
            },
        )
        .map_err(io::Error::other)?;
        return Ok(true);
    }
    if work.join("update.lock").exists() {
        let _guard = lock(&work).map_err(io::Error::other)?;
    }
    Ok(false)
}

// The restarted Host can run before Windows releases the helper image.
// Retry only in the existing update worker. Never wait for it on the UI thread.
pub(super) fn cleanup_helper(work: &Path) {
    let helper = work.join(HELPER);
    if !work.join("update.lock").is_file() || !helper.is_file() {
        return;
    }
    for _ in 0..50 {
        if let Ok(_lock) = lock(work) {
            if !matches!(work.join(PENDING).try_exists(), Ok(false)) {
                return;
            }
            if fs::remove_file(&helper).is_ok() || !helper.exists() {
                return;
            }
        }
        thread::sleep(Duration::from_millis(100));
    }
}

// A second standalone extraction may point to this same profile. It must
// never write to a database which is still eligible for automatic restore.
pub(crate) fn guard_profile(app: &Installation) -> io::Result<()> {
    if !supported() {
        return Ok(());
    }
    let probe = env::var(HEALTH).ok();
    let platform = app.profile.join(PLATFORM);
    let pending = platform.join(PROFILE_PENDING);
    if pending.try_exists()? {
        let id = backup::read::<String>(&pending).map_err(io::Error::other)?;
        if probe.as_ref() != Some(&id) {
            return Err(io::Error::other(
                "数据目录有未完成的主程序更新，请从上次执行更新的目录启动以恢复。",
            ));
        }
        let _pins = pin_work(&app.directory, false)?;
        let j: Journal =
            backup::read(&app.directory.join(WORK).join(PENDING)).map_err(io::Error::other)?;
        if j.id != id
            || j.target != VERSION
            || backup::identity(&app.directory, &platform).map_err(io::Error::other)? != j.identity
        {
            return Err(io::Error::other("更新期间数据目录已更改。"));
        }
    } else if probe.is_some() {
        return Err(io::Error::other("找不到本次更新的数据恢复记录。"));
    }
    Ok(())
}

// A launch is healthy only when both the database/worker and main window
// have initialized. A second process merely activating a window cannot commit.
pub(crate) fn health(window: bool) {
    if env::var_os(HEALTH).is_none() {
        return;
    }
    let mask = if window { 1 } else { 2 };
    if STARTED.fetch_or(mask, Ordering::AcqRel) | mask != 3 {
        return;
    }
    let commit = || -> io::Result<()> {
        let app = installation::current()?;
        guard_profile(app)?;
        fs::remove_file(app.profile.join(PLATFORM).join(PROFILE_PENDING))?;
        let _ = fs::remove_file(app.directory.join(WORK).join(PENDING));
        Ok(())
    };
    for _ in 0..4 {
        if commit().is_ok() {
            return;
        }
        thread::sleep(Duration::from_millis(60));
    }
    // Never accept edits that the next recovery would silently overwrite.
    std::process::exit(1);
}

pub(crate) fn command() -> Option<ExitCode> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let result = match args.as_slice() {
        [flag, path] if flag == "--verify-host-update" => {
            index::verify_distribution(Path::new(path)).map_err(io::Error::other)
        }
        [flag] if flag == "--apply-host-update" && cfg!(feature = "public-release") => {
            helper().map_err(io::Error::other)
        }
        _ => return None,
    };
    Some(match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("主程序更新失败：{e}");
            ExitCode::FAILURE
        }
    })
}

fn wait_for_exit(pid: u32) -> io::Result<()> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, WAIT_OBJECT_0},
        System::Threading::{OpenProcess, WaitForSingleObject},
    };
    let handle = unsafe { OpenProcess(0x00100000, 0, pid) };
    if handle.is_null() {
        let e = io::Error::last_os_error();
        return if e.raw_os_error() == Some(87) {
            Ok(())
        } else {
            Err(e)
        };
    }
    let result = unsafe { WaitForSingleObject(handle, 60_000) };
    unsafe { CloseHandle(handle) };
    if result != WAIT_OBJECT_0 {
        return Err(io::Error::other("原程序尚未退出，未替换文件。"));
    }
    Ok(())
}

fn launch(dir: &Path, health: Option<&str>) -> io::Result<Child> {
    let mut cmd = Command::new(dir.join(EXE));
    cmd.current_dir(dir).env_remove(HEALTH);
    if let Some(id) = health {
        cmd.env(HEALTH, id);
    }
    cmd.spawn()
}

fn helper() -> Result<()> {
    let exe = env::current_exe()?;
    let work = exe.parent().ok_or("更新程序目录无效")?;
    let dir = work
        .ancestors()
        .nth(Path::new(WORK).components().count())
        .ok_or("缺少程序目录")?;
    if work != dir.join(WORK) || exe.file_name() != Some(HELPER.as_ref()) {
        return Err("请在主程序中执行更新。".into());
    }
    let _pins = pin_work(dir, false)?;
    let mut input = Vec::new();
    io::stdin().lock().take(65536).read_to_end(&mut input)?;
    let req: Request = serde_json::from_slice(&crate::private_data::open(&input)?)?;
    wait_for_exit(req.pid)?;
    let active = lock(work)?;
    if backup::hash_file(&exe)? != backup::hash_file(&dir.join(EXE))? {
        return Err("原程序已变化，已取消更新。".into());
    }
    let platform = req.profile.join(PLATFORM);
    let _guard = catalog::profile_directory(&platform)?;
    let result = change(&req, dir, &platform);
    if let Err(e) = &result {
        let reason = if work.join(PENDING).exists() {
            format!("更新尚未完成，重新启动时将尝试恢复。{e}")
        } else {
            format!("主程序更新未完成，已保留原版本。{e}")
        };
        let _ = fs::write(work.join("last-error"), &reason);
        if !work.join(PENDING).exists() {
            drop(active);
            launch(dir, None)?;
        } else {
            lesportal_ui::show_startup_error(&reason);
        }
    } else if matches!(result, Ok(Completion::Restart)) {
        drop(active);
        launch(dir, None)?;
    }
    result.map(|_| ())
}

enum Completion {
    Running,
    Restart,
}

fn change(req: &Request, dir: &Path, platform: &Path) -> Result<Completion> {
    let work = dir.join(WORK);
    let ready = work.join("ready");
    let mut db_lock = Some(catalog::update_lock(platform)?);
    if req.recover {
        restore(dir, platform)?;
        fs::write(
            work.join("last-error"),
            "上次更新中断，已恢复原程序和平台数据库。",
        )?;
        return Ok(Completion::Restart);
    }
    if platform.join(PROFILE_PENDING).try_exists()? || work.join(PENDING).try_exists()? {
        return Err("有未完成的更新，请先恢复原程序和资料库。".into());
    }
    let stage = tempfile::tempdir_in(&work)?;
    let previous = work.join(PREVIOUS);
    let target = if req.rollback {
        backup::prepare_restore(dir, platform, &previous, stage.path(), true)?
    } else {
        let _ready = catalog::profile_directory(&ready)?;
        let release = Release::local(&ready)?;
        if !release.newer() {
            return Err("更新目录中没有更高版本。".into());
        }
        let package = ready.join(&release.asset.filename);
        let file = release.verify(&package)?;
        catalog::extract_host(file, stage.path())?;
        release.version
    };

    let point = if req.rollback {
        work.join("undo")
    } else {
        previous.clone()
    };
    let snapshot = tempfile::tempdir_in(&work)?;
    backup::snapshot(dir, platform, snapshot.path(), &target)?;
    let retired = tempfile::tempdir_in(&work)?;
    let mut old = retired.path().join("old");
    if point.try_exists()? {
        // A copy from another computer can contain an unreadable DPAPI
        // envelope. Preserve that slot outside the active recovery namespace
        // without trusting it for restoration or deleting its contents.
        if backup::check_slot(&point).is_err() {
            backup::check_layout(&point)?;
            old = work.join(format!("unavailable-{}", Uuid::new_v4()));
        }
        fs::rename(&point, &old)?;
    }
    if let Err(error) = fs::rename(snapshot.path(), &point) {
        if old.exists() && fs::rename(&old, &point).is_err() {
            let _ = retired.keep();
        }
        return Err(error.into());
    }
    let j = Journal {
        id: Uuid::new_v4().to_string(),
        profile: req.profile.clone(),
        target,
        undo: req.rollback,
        identity: backup::identity(dir, platform)?,
    };
    backup::save(&work.join(PENDING), &j)?;
    if let Err(e) = backup::save(&platform.join(PROFILE_PENDING), &j.id) {
        let _ = fs::remove_file(work.join(PENDING));
        return Err(e);
    }
    let mut apply = || -> Result<()> {
        if req.rollback {
            backup::restore_database(platform, &previous, true)?;
        }
        backup::install(dir, stage.path())?;
        drop(db_lock.take());
        let mut child = launch(dir, Some(&j.id))?;
        let deadline = Instant::now() + Duration::from_secs(120);
        while platform.join(PROFILE_PENDING).try_exists()? {
            if child.try_wait()?.is_some() {
                if !platform.join(PROFILE_PENDING).try_exists()? {
                    break;
                }
                return Err("新版未能正常启动。".into());
            }
            if Instant::now() >= deadline {
                return Err("新版本未在规定时间内报告就绪。".into());
            }
            thread::sleep(Duration::from_millis(200));
        }
        Ok(())
    };
    if let Err(e) = apply() {
        let _lock = match db_lock {
            Some(lock) => lock,
            None => catalog::update_lock(platform)?,
        };
        restore(dir, platform)?;
        return Err(e);
    }
    if req.rollback {
        let _ = fs::remove_dir_all(&point);
    }
    let _ = fs::remove_dir_all(&ready);
    Ok(Completion::Running)
}

fn restore(dir: &Path, platform: &Path) -> Result<()> {
    let work = dir.join(WORK);
    let journal: Journal = backup::read(&work.join(PENDING))?;
    if journal.identity != backup::identity(dir, platform)?
        || backup::read::<String>(&platform.join(PROFILE_PENDING))? != journal.id
    {
        return Err("数据目录与更新记录不符。".into());
    }
    let source = if journal.undo {
        work.join("undo")
    } else {
        work.join(PREVIOUS)
    };
    let stage = tempfile::tempdir_in(&work)?;
    backup::prepare_restore(dir, platform, &source, stage.path(), false)?;
    backup::restore_database(platform, &source, false)?;
    backup::install(dir, stage.path())?;
    fs::remove_file(platform.join(PROFILE_PENDING))?;
    fs::remove_file(work.join(PENDING))?;
    if journal.undo {
        let _ = fs::remove_dir_all(&source);
    }
    Ok(())
}
