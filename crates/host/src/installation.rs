pub(crate) mod login;
mod profile;
mod recovery;
mod switch;

pub(crate) use profile::{atomic_write, ordinary as check_profile_file, read as read_profile_file};
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};
pub(crate) use switch::{
    ProfileChange, cancel_switch, finish_switch, prepare_switch, queue_switch,
};
#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Edition {
    Portable,
    DebugPortable,
}

pub(crate) struct Installation {
    pub directory: PathBuf,
    pub profile: PathBuf,
    movable: bool,
    remember: bool,
}

static CURRENT: OnceLock<Installation> = OnceLock::new();
struct Runtime {
    directory: PathBuf,
    fast: bool,
    temporary: bool,
    _pins: Vec<File>,
}
static RUNTIME: OnceLock<Runtime> = OnceLock::new();
static TRACE_IMPORT: AtomicBool = AtomicBool::new(false);

// Keep process-local temp files and diagnostics out of the selected library.
// Pin each component before creating its children, including on first launch.
pub(crate) fn init_runtime() -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let name = exe.file_name().unwrap_or_default();
    let trace = name.eq_ignore_ascii_case("lesportal-import-trace.exe");
    if !trace && !(cfg!(feature = "public-release") && name.eq_ignore_ascii_case("LesPortal.exe")) {
        return Ok(());
    }
    let program = exe
        .parent()
        .ok_or_else(|| io::Error::other("找不到程序目录"))?;
    let mut pins = profile::pin(program)?;
    let app = program.join("App");
    let directory = app.join("Runtime");
    let tmp = directory.join("Temp");
    for path in [&app, &directory, &tmp] {
        if !profile::present(path)? {
            match fs::create_dir(path) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                result => result?,
            }
        }
        pins.push(profile::checked(crate::catalog::profile_directory(path))?);
    }
    let fast = trace || directory.join(".lesportal-fast").try_exists()?;
    // Preserve the original temporary root before redirecting process-local temp files.
    let temp = std::env::temp_dir();
    let temporary = program.ancestors().any(|p| profile::same(p, &temp))
        || std::env::var_os("LESPORTAL_M4_CASE_DIR").is_some();
    for key in ["TEMP", "TMP", "TMPDIR"] {
        // SAFETY: process-local on Windows, before starting any threads.
        unsafe { std::env::set_var(key, &tmp) };
    }
    RUNTIME.get_or_init(|| Runtime {
        directory,
        fast,
        temporary,
        _pins: pins,
    });
    TRACE_IMPORT.store(trace, Ordering::Release);
    Ok(())
}

pub(crate) fn log_directory(fallback: &Path) -> &Path {
    RUNTIME.get().map_or(fallback, |r| r.directory.as_path())
}

pub(crate) fn tracing_import() -> bool {
    TRACE_IMPORT.load(Ordering::Acquire)
}

pub(crate) fn is_fast() -> bool {
    RUNTIME.get().is_some_and(|runtime| runtime.fast)
}

fn identify(exe: &Path) -> io::Result<(Edition, bool)> {
    let name = exe
        .file_name()
        .ok_or_else(|| io::Error::other("找不到程序入口"))?;
    let public = cfg!(feature = "public-release") && !tracing_import();
    if public && !name.eq_ignore_ascii_case("LesPortal.exe") {
        return Err(io::Error::other("请从独立的可写目录运行 LesPortal.exe"));
    }
    let edition = if name.eq_ignore_ascii_case("lesportal-debug.exe") {
        Edition::DebugPortable
    } else {
        Edition::Portable
    };
    Ok((edition, public))
}

pub(crate) fn edition() -> io::Result<Edition> {
    identify(&std::env::current_exe()?).map(|(edition, _)| edition)
}

pub(crate) fn switchable() -> bool {
    CURRENT.get().is_some_and(|install| install.movable)
}

// Do not publish a location for a freshly chosen empty folder until the
// catalog transaction has succeeded and the profile directories are pinned.
pub(crate) fn profile_ready(root: &Path) -> io::Result<()> {
    if let Some(install) = CURRENT.get()
        && install.movable
        && profile::same(root, &install.profile)
    {
        crate::host_update::bind_profile(install)?;
        if install.remember {
            profile::persist(&install.directory, root)?;
        }
    }
    Ok(())
}

// Use one library for the lifetime of this process.
pub(crate) fn current() -> io::Result<&'static Installation> {
    if let Some(current) = CURRENT.get() {
        return Ok(current);
    }
    resolve(None)
}

// The primary instance owns startup recovery. Secondary invocations must
// activate the existing window before touching any profile files.
pub(crate) fn startup() -> io::Result<Option<&'static Installation>> {
    if !identify(&std::env::current_exe()?)?.1 {
        return current().map(Some);
    }
    let mut selected = None;
    loop {
        match resolve(selected.as_deref()) {
            Ok(install) => return Ok(Some(install)),
            Err(e) => {
                profile::diagnostic("profile_open", &e);
                if std::env::var_os("LESPORTAL_UPDATE_HEALTH").is_some() {
                    return Err(e);
                }
                match recovery::ask(&e)? {
                    recovery::Action::Cancel => return Ok(None),
                    recovery::Action::Retry => selected = None,
                    recovery::Action::Select(path) => selected = Some(path),
                }
            }
        }
    }
}

fn resolve(selected: Option<&Path>) -> io::Result<&'static Installation> {
    let exe = std::env::current_exe()?;
    let (edition, movable) = identify(&exe)?;
    let directory = exe
        .parent()
        .ok_or_else(|| io::Error::other("找不到程序目录"))?
        .to_owned();
    let (profile, remember) = match edition {
        Edition::DebugPortable => (directory.join("profile"), false),
        Edition::Portable if movable => profile::resolve(&directory, selected)?,
        Edition::Portable => (directory.clone(), false),
    };
    Ok(CURRENT.get_or_init(|| Installation {
        directory,
        profile,
        movable,
        remember,
    }))
}

pub(crate) fn appearance_file() -> io::Result<PathBuf> {
    Ok(current()?.profile.join("Data/Platform/appearance.json"))
}
