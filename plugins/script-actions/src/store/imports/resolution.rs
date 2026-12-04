use super::*;
use crate::model::{Passing, Profile};
use std::os::windows::ffi::OsStrExt;
use std::{
    env,
    ffi::OsStr,
    path::{Component, Prefix},
};
use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;

pub(in crate::store) fn validate_definition(
    script: &Script,
    allow_pending: bool,
) -> io::Result<()> {
    (if allow_pending {
        script.validate_portable()
    } else {
        script.validate()
    })
    .map_err(io::Error::other)
}

pub(super) fn portable(script: &Script) -> Script {
    let mut s = script.clone();
    s.interpreter_path = None;
    if s.source != Source::Inline {
        s.body.clear();
    }
    if s.source == Source::Inline {
        s.path.clear();
    }
    if s.interpreter != Interpreter::Custom || s.source == Source::Program {
        s.profile = None;
    }
    if s.interpreter != Interpreter::Wsl || s.source == Source::Program {
        s.distribution.clear();
    }
    if s.source == Source::Program {
        s.interpreter = Interpreter::WindowsPowerShell;
    }
    s
}

pub(in crate::store) fn choose_profile(profile: &mut Profile, known: &mut Vec<Profile>) {
    let base = profile.name.trim().to_owned();
    let mut suffix = 1;
    loop {
        match known
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(&profile.name))
        {
            Some(p)
                if p.executable == profile.executable
                    && p.arguments == profile.arguments
                    && p.extension == profile.extension
                    && p.passing == profile.passing =>
            {
                profile.name.clone_from(&p.name);
                return;
            }
            Some(_) => {
                suffix += 1;
                profile.name = format!("{base}（导入 {suffix}）");
            }
            None => {
                known.push(profile.clone());
                return;
            }
        }
    }
}

pub(super) fn propose(
    c: &Candidate,
    existing: Option<&Entry>,
    origin: Option<&ImportOrigin>,
    profiles: &mut Vec<Profile>,
) -> (Script, bool) {
    let mut s = portable(&c.script);
    let ext = c
        .attachment
        .as_ref()
        .and_then(|a| Path::new(&a.filename).extension())
        .and_then(OsStr::to_str)
        .unwrap_or("");
    let mut shell = c.shell_unset;
    if s.source != Source::Program && s.interpreter == Interpreter::Custom {
        if s.profile.is_none() {
            let mut matches = profiles.iter().filter(|p| {
                !ext.is_empty()
                    && p.extension
                        .trim_start_matches('.')
                        .eq_ignore_ascii_case(ext)
            });
            if let Some(profile) = matches.next()
                && matches.next().is_none()
            {
                s.profile = Some(profile.clone());
            }
        }
        if let Some(profile) = &mut s.profile {
            choose_profile(profile, profiles);
        }
    }
    if let Some(existing) = existing {
        let local = &existing.script;
        if shell
            && origin.is_some_and(|o| !o.shell_unset)
            && matches!(local.interpreter, Interpreter::Wsl | Interpreter::GitBash)
        {
            shell = false;
            s.interpreter = local.interpreter;
            s.distribution.clone_from(&local.distribution);
        }
        if local.interpreter == s.interpreter
            && (s.interpreter != Interpreter::Custom || local.profile == s.profile)
        {
            s.interpreter_path.clone_from(&local.interpreter_path);
        }
        if let Some(origin) = origin {
            if s.name == origin.name {
                s.name.clone_from(&local.name);
            }
            if s.working_directory == origin.working_directory {
                s.working_directory.clone_from(&local.working_directory);
            }
            if c.attachment.is_none()
                && origin.managed.is_none()
                && s.source == local.source
                && s.path == origin.path
            {
                s.path.clone_from(&local.path);
            }
        }
    }
    (s, shell)
}

// An archive may name a remote share or a device. Inspect syntax and the drive type
// before any metadata/content read; probing an unselected share can start network I/O.
fn drive_kind(letter: u8) -> u32 {
    let root = format!("{}:\\", letter as char);
    let root: Vec<_> = OsStr::new(&root).encode_wide().chain([0]).collect();
    unsafe { GetDriveTypeW(root.as_ptr()) }
}

pub(in crate::store) fn needs_explicit_probe(path: &Path) -> bool {
    matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::UNC(..)) || matches!(p.kind(), Prefix::Disk(letter) if path.has_root() && drive_kind(letter) == 4))
}

fn probe_allowed(path: &Path, approvals: &[String]) -> bool {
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

pub(super) fn may_read_local(path: &Path) -> bool {
    probe_allowed(path, &[])
}

fn home() -> Option<PathBuf> {
    env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

pub(super) fn file_location(s: &Script) -> Option<PathBuf> {
    if s.interpreter == Interpreter::Wsl && s.source == Source::File && s.path.starts_with('/') {
        return None;
    }
    let path = Path::new(s.path.trim());
    if path.is_absolute() {
        return Some(path.to_owned());
    }
    let dir = Path::new(s.working_directory.trim());
    Some(
        if dir.is_absolute() {
            dir.to_owned()
        } else {
            home()?.join(dir)
        }
        .join(path),
    )
}

fn local_program(name: &str) -> Option<PathBuf> {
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

pub(in crate::store) fn requirements(
    s: &mut Script,
    managed: bool,
    shell_unset: bool,
    target_unset: bool,
    approved: &[String],
) -> Vec<String> {
    let mut problems = Vec::new();
    let cwd = Path::new(s.working_directory.trim());
    let linux = s.source != Source::Program && s.interpreter == Interpreter::Wsl;
    if !cwd.as_os_str().is_empty() && !(linux && s.working_directory.starts_with('/')) {
        let abs = if cwd.is_absolute() {
            Some(cwd.to_owned())
        } else {
            home().map(|h| h.join(cwd))
        };
        if !abs.is_some_and(|p| probe_allowed(&p, approved) && p.is_dir()) {
            problems.push("请重新定位工作目录".into());
        }
    }
    if target_unset {
        problems.push("请重新定位包中引用的脚本文件".into());
    } else if s.source != Source::Inline && !managed && !(linux && s.path.starts_with('/')) {
        let target = file_location(s);
        let present = target
            .as_ref()
            .is_some_and(|p| probe_allowed(p, approved) && p.is_file())
            || (s.source == Source::Program && local_program(s.path.trim()).is_some());
        if !present {
            problems.push(
                if s.source == Source::Program {
                    "请定位可执行程序"
                } else {
                    "请定位脚本文件"
                }
                .into(),
            );
        }
    }
    if s.source == Source::Program {
        s.interpreter_path = None;
        return problems;
    }
    if s.interpreter == Interpreter::Custom && s.profile.is_none() {
        problems.push("请配置自定义解释器及脚本传入方式".into());
    }
    if shell_unset {
        problems.push("请选择 Git Bash 或 WSL 运行环境".into());
    }
    let explicit = s.interpreter_path.as_deref().filter(|p| !p.is_empty());
    let found = if let Some(explicit) = explicit {
        let p = Path::new(explicit);
        (probe_allowed(p, approved) && p.is_file()).then(|| p.to_path_buf())
    } else if s.interpreter == Interpreter::Custom {
        s.profile
            .as_ref()
            .and_then(|profile| {
                let p = Path::new(profile.executable.trim());
                if p.is_absolute() {
                    (probe_allowed(p, approved) && p.is_file()).then(|| p.to_owned())
                } else {
                    local_program(&profile.executable)
                }
            })
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")))
    } else {
        crate::runner::availability(s.interpreter, None).ok()
    };
    if let Some(path) = found {
        s.interpreter_path = Some(path.to_string_lossy().into_owned());
    } else {
        if s.interpreter_path.is_none() {
            s.interpreter_path = Some(String::new());
        }
        problems.push("请配置本机解释器".into());
    }
    if s.interpreter == Interpreter::Wsl {
        let names = crate::runner::wsl_distributions().unwrap_or_default();
        if names.is_empty()
            || (!s.distribution.trim().is_empty()
                && !names
                    .iter()
                    .any(|n| n.eq_ignore_ascii_case(s.distribution.trim())))
        {
            problems.push("请选择本机已安装的 WSL 发行版".into());
        }
    }
    problems
}

pub(super) fn apply_repairs(
    s: &mut Script,
    c: &Candidate,
    d: &ImportDecision,
    shell_unset: bool,
) -> io::Result<bool> {
    if let Some(path) = &d.target_path {
        if c.attachment.is_some() || s.source == Source::Inline {
            return Err(io::Error::other("此动作没有待重新定位的目标文件。"));
        }
        s.path = path.trim().to_owned();
    }
    if let Some(dir) = &d.working_directory {
        s.working_directory = dir.trim().to_owned();
    }
    let mut shell = shell_unset;
    if let Some(engine) = d.interpreter {
        if s.source == Source::Program {
            return Err(io::Error::other("可执行程序不需要脚本解释器。"));
        }
        if shell && !matches!(engine, Interpreter::Wsl | Interpreter::GitBash) {
            return Err(io::Error::other("请为 .sh 选择 Git Bash 或 WSL。"));
        }
        if s.interpreter != engine {
            s.interpreter_path = None;
        }
        s.interpreter = engine;
        shell = false;
        if engine != Interpreter::Custom {
            s.profile = None;
        }
    }
    if let Some(exe) = &d.interpreter_path {
        s.interpreter_path = Some(exe.trim().to_string());
        if s.interpreter == Interpreter::Custom {
            if let Some(p) = s.profile.as_mut() {
                p.executable = exe.trim().to_owned();
            } else {
                let label = Path::new(exe)
                    .file_stem()
                    .and_then(OsStr::to_str)
                    .unwrap_or("自定义环境");
                let extension = c
                    .attachment
                    .as_ref()
                    .and_then(|a| Path::new(&a.filename).extension())
                    .and_then(OsStr::to_str)
                    .unwrap_or("script");
                s.profile = Some(Profile {
                    name: label.into(),
                    executable: exe.trim().into(),
                    passing: Passing::File,
                    extension: extension.into(),
                    arguments: Vec::new(),
                });
            }
        }
    }
    if let Some(distro) = &d.distribution {
        s.distribution = distro.trim().to_owned();
    }
    Ok(shell)
}
