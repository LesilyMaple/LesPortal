//! Discover local interpreters without executing scripts.
pub use crate::distributions::wsl_distributions;
use crate::model::{Interpreter, Profile, Script, Source};
use std::{
    env,
    ffi::OsString,
    fs,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

fn system() -> PathBuf {
    let mut buffer = [0u16; 32768];
    let n = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) };
    if n == 0 || n as usize >= buffer.len() {
        return PathBuf::from(r"C:\Windows\System32");
    }
    PathBuf::from(OsString::from_wide(&buffer[..n as usize]))
}

fn find_exe(name: &str, accept: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let path = Path::new(name);
    if path.is_absolute() {
        return (path.is_file() && accept(path)).then(|| path.to_owned());
    }
    if path.components().count() != 1 {
        return None;
    }
    let file = if path.extension().is_none() {
        path.with_extension("exe")
    } else {
        path.to_owned()
    };
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|d| d.is_absolute())
        .map(|d| d.join(&file))
        .find(|p| p.is_file() && accept(p))
}

/// Resolve file targets and relative working directories exactly as the script runner does.
pub fn resolve_locations(s: &Script, home: &Path) -> (PathBuf, PathBuf, bool) {
    let supplied_dir = s.working_directory.trim();
    let linux = s.source != Source::Program && s.interpreter == Interpreter::Wsl;
    let linux_file = linux && s.source == Source::File && s.path.starts_with('/');
    let cwd = if supplied_dir.is_empty() || (linux && supplied_dir.starts_with('/')) {
        home.to_owned()
    } else {
        home.join(supplied_dir)
    };
    let target = if linux_file {
        PathBuf::from(&s.path)
    } else {
        cwd.join(s.path.trim())
    };
    (cwd, target, linux_file)
}

pub fn path_exe(name: &str) -> Option<PathBuf> {
    find_exe(name, |_| true)
}

fn python() -> Option<PathBuf> {
    let apps = env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join(r"Microsoft\WindowsApps"));
    // Ignore the generic Store installer aliases. An explicit executable in a
    // registered Python package directory or custom profile remains usable.
    let actual = |p: &Path| {
        !apps.as_ref().is_some_and(|a| {
            p.parent()
                .is_some_and(|d| d.as_os_str().eq_ignore_ascii_case(a.as_os_str()))
                && fs::metadata(p).is_ok_and(|m| m.len() == 0)
        })
    };
    find_exe("py.exe", actual).or_else(|| find_exe("python.exe", actual))
}

pub fn availability(
    interpreter: Interpreter,
    profile: Option<&Profile>,
) -> std::result::Result<PathBuf, String> {
    let candidate = match interpreter {
        Interpreter::Cmd => Some(system().join("cmd.exe")),
        Interpreter::WindowsPowerShell => {
            Some(system().join(r"WindowsPowerShell\v1.0\powershell.exe"))
        }
        Interpreter::Wsl => Some(system().join("wsl.exe")),
        Interpreter::PowerShell7 => env::var_os("ProgramFiles")
            .map(|p| PathBuf::from(p).join(r"PowerShell\7\pwsh.exe"))
            .filter(|p| p.is_file())
            .or_else(|| path_exe("pwsh.exe")),
        Interpreter::Python => python(),
        Interpreter::Node => path_exe("node.exe"),
        Interpreter::GitBash => env::var_os("ProgramFiles")
            .map(|p| PathBuf::from(p).join(r"Git\bin\bash.exe"))
            .filter(|p| p.is_file())
            .or_else(|| {
                path_exe("git.exe")
                    .and_then(|g| g.parent()?.parent().map(|p| p.join(r"bin\bash.exe")))
            }),
        Interpreter::Custom => profile.and_then(|p| path_exe(p.executable.trim())),
    };
    let exe = candidate
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")))
        .ok_or_else(|| {
            format!(
                "找不到 {} 的可执行程序。请检查安装位置或配置自定义解释器。",
                interpreter.label()
            )
        })?;
    if interpreter == Interpreter::Wsl && wsl_distributions()?.is_empty() {
        return Err("找到 wsl.exe，当前 Windows 用户尚未注册 Linux 发行版。".into());
    }
    Ok(exe)
}

pub fn selected_interpreter(s: &Script) -> std::result::Result<PathBuf, String> {
    match s.interpreter_path.as_deref() {
        None => Err("此动作尚未绑定解释器，请在编辑器保存并核对解释器。".into()),
        Some("") => Err("保存时没有找到解释器，请在编辑器中重新定位。".into()),
        Some(p) if Path::new(p).is_absolute() && Path::new(p).is_file() => Ok(p.into()),
        Some(p) => Err(format!("已保存的解释器不可用：{p}。请在编辑器中重新定位。")),
    }
}
