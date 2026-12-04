use super::{Result, RunError, io_error, wsl_distributions};
use crate::model::{Interpreter, Passing, Profile, Script, Source};
use std::os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, process::CommandExt};
use std::{
    env,
    ffi::{OsStr, OsString},
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
};
use uuid::Uuid;
use windows_sys::Win32::Globalization::{GetOEMCP, WC_NO_BEST_FIT_CHARS, WideCharToMultiByte};
use windows_sys::Win32::{
    Storage::FileSystem::FILE_SHARE_READ, System::SystemInformation::GetSystemDirectoryW,
};

pub(super) struct Spec {
    pub exe: PathBuf,
    pub args: Vec<OsString>,
    pub cmd_tail: Option<String>,
    pub vars: Vec<(OsString, OsString)>,
    pub cwd: PathBuf,
    pub temp: Option<ScriptFile>,
}

pub(super) struct ScriptFile(PathBuf, Option<fs::File>);
impl Drop for ScriptFile {
    fn drop(&mut self) {
        drop(self.1.take());
        let _ = fs::remove_file(&self.0);
    }
}

impl Spec {
    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.exe);
        command.current_dir(&self.cwd).args(&self.args);
        for (key, _) in env::vars_os().filter(|(k, _)| internal(k)) {
            command.env_remove(key);
        }
        command.envs(self.vars.iter().map(|(k, v)| (k, v)));
        if let Some(tail) = &self.cmd_tail {
            command.raw_arg(tail);
        }
        command
    }
}

pub(super) fn internal(k: &OsStr) -> bool {
    k.to_string_lossy()
        .to_ascii_uppercase()
        .starts_with("LESPORTAL_")
}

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

fn path_exe(name: &str) -> Option<PathBuf> {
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

pub(super) fn home() -> Result<PathBuf> {
    env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| RunError::message("HOME_DIRECTORY", "无法定位当前用户主目录。"))
}

pub fn pin_interpreter(s: &mut Script) {
    if s.source == Source::Program {
        s.interpreter_path = None;
        return;
    }
    if s.interpreter_path.is_none() {
        s.interpreter_path = Some(
            availability(s.interpreter, s.profile.as_ref())
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
        );
    }
}

pub fn selected_interpreter(s: &Script) -> std::result::Result<PathBuf, String> {
    match s.interpreter_path.as_deref() {
        None => Err("此动作尚未绑定解释器，请在编辑器保存并核对解释器。".into()),
        Some("") => Err("保存时没有找到解释器，请在编辑器中重新定位。".into()),
        Some(p) if Path::new(p).is_absolute() && Path::new(p).is_file() => Ok(p.into()),
        Some(p) => Err(format!("已保存的解释器不可用：{p}。请在编辑器中重新定位。")),
    }
}

fn encode_cmd(body: &str) -> Result<Vec<u8>> {
    let text = body.replace("\r\n", "\n").replace('\n', "\r\n");
    let cp = unsafe { GetOEMCP() };
    if cp == 65001 {
        return Ok(text.into_bytes());
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let mut bytes = vec![0; wide.len() * 4];
    let mut substituted = 0;
    let count = unsafe {
        WideCharToMultiByte(
            cp,
            WC_NO_BEST_FIT_CHARS,
            wide.as_ptr(),
            wide.len() as i32,
            bytes.as_mut_ptr(),
            bytes.len() as i32,
            std::ptr::null(),
            &mut substituted,
        )
    };
    if count == 0 || substituted != 0 {
        return Err(RunError::message(
            "CMD_ENCODING",
            format!("系统批处理代码页 {cp} 无法表示部分字符。请使用 PowerShell 或调整正文。"),
        ));
    }
    bytes.truncate(count as usize);
    Ok(bytes)
}

pub(crate) fn inline_file_bytes(s: &Script) -> Result<Vec<u8>> {
    Ok(match s.interpreter {
        Interpreter::WindowsPowerShell => [b"\xef\xbb\xbf".as_slice(), s.body.as_bytes()].concat(),
        Interpreter::Cmd => encode_cmd(&s.body)?,
        Interpreter::GitBash | Interpreter::Wsl => s.body.replace("\r\n", "\n").into_bytes(),
        _ => s.body.as_bytes().to_owned(),
    })
}

fn script_file(s: &Script, temp: &Path) -> Result<ScriptFile> {
    let ext = match s.interpreter {
        Interpreter::Cmd => "cmd",
        Interpreter::WindowsPowerShell | Interpreter::PowerShell7 => "ps1",
        Interpreter::Python => "py",
        Interpreter::Node => "js",
        Interpreter::GitBash | Interpreter::Wsl => "sh",
        Interpreter::Custom => s
            .profile
            .as_ref()
            .unwrap()
            .extension
            .trim_start_matches('.'),
    };
    let bytes = inline_file_bytes(s)?;
    fs::create_dir_all(temp).map_err(io_error("TEMP_DIRECTORY"))?;
    let path = temp.join(format!("lesportal-{}.{}", Uuid::new_v4(), ext));
    let mut file = fs::File::create_new(&path).map_err(io_error("TEMP_CREATE"))?;
    let mut owner = ScriptFile(path, None);
    file.write_all(&bytes).map_err(io_error("TEMP_WRITE"))?;
    drop(file);
    owner.1 = Some(
        fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&owner.0)
            .map_err(io_error("TEMP_LOCK"))?,
    );
    Ok(owner)
}

fn file_text(file: &Path) -> Result<String> {
    // Even the densest UTF-8 text that can fit in one Win32 command line
    // takes fewer than 128 KiB. Do not load an arbitrary binary into memory.
    const MAX_BYTES: u64 = 128 * 1024;
    let mut bytes = vec![];
    fs::File::open(file)
        .and_then(|f| f.take(MAX_BYTES + 1).read_to_end(&mut bytes))
        .map_err(io_error("SCRIPT_READ"))?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(RunError::message(
            "COMMAND_LENGTH",
            "文件过大，无法作为单个命令参数传递，请选择「脚本文件路径」。",
        ));
    }
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        let le = bytes[0] == 0xff;
        let units: Vec<_> = bytes[2..]
            .chunks_exact(2)
            .map(|b| {
                if le {
                    u16::from_le_bytes([b[0], b[1]])
                } else {
                    u16::from_be_bytes([b[0], b[1]])
                }
            })
            .collect();
        if bytes.len() % 2 == 0
            && let Ok(s) = String::from_utf16(&units)
        {
            return Ok(s);
        }
    } else if let Ok(s) = std::str::from_utf8(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
    {
        return Ok(s.to_owned());
    }
    Err(RunError::message(
        "SCRIPT_ENCODING",
        "以正文参数传递的文件须为 UTF-8 或带 BOM 的 UTF-16 文本。",
    ))
}

fn inline_powershell(s: &Script, spec: &mut Spec) -> Result<()> {
    spec.args
        .extend(["-NoLogo", "-NoProfile", "-Command"].map(OsString::from));
    if s.arguments.is_empty() && s.body.encode_utf16().count() < 12000 {
        spec.args.push(s.body.clone().into());
        return Ok(());
    }
    // Transport positional arguments as data. Chunking also accommodates an
    // inline document larger than the Windows command-line limit without
    // changing execution policy or converting a referenced file into code.
    let prefix = format!("LES_PS_{}_", Uuid::new_v4().simple());
    let payload =
        serde_json::to_string(&serde_json::json!({"body":s.body,"arguments":s.arguments}))
            .map_err(|e| RunError::message("POWERSHELL_INPUT", e.to_string()))?;
    let mut chunk = String::new();
    let mut units = 0;
    for c in payload.chars() {
        if units + c.len_utf16() > 12000 {
            spec.vars.push((
                format!("{prefix}{}", spec.vars.len()).into(),
                OsString::from(std::mem::take(&mut chunk)),
            ));
            units = 0;
        }
        chunk.push(c);
        units += c.len_utf16();
    }
    spec.vars
        .push((format!("{prefix}{}", spec.vars.len()).into(), chunk.into()));
    let command = format!(
        r#"$text = for ($i=0; $i -lt {count}; $i++) {{
        $key = '{prefix}' + $i
        [Environment]::GetEnvironmentVariable($key)
        [Environment]::SetEnvironmentVariable($key, $null)
    }}
    $document = ConvertFrom-Json -InputObject ($text -join '')
    $parameters = [string[]]$document.arguments
    & ([ScriptBlock]::Create($document.body)) @parameters"#,
        count = spec.vars.len()
    );
    spec.args.push(command.into());
    Ok(())
}

pub(super) fn prepare(s: &Script, temp: &Path, home: &Path) -> Result<Spec> {
    s.validate()
        .map_err(|m| RunError::message("INVALID_SCRIPT", m))?;
    let supplied_dir = s.working_directory.trim();
    let linux = s.source != Source::Program && s.interpreter == Interpreter::Wsl;
    let linux_file = linux && s.source == Source::File && s.path.starts_with('/');
    let mut cwd = if supplied_dir.is_empty() || (linux && supplied_dir.starts_with('/')) {
        home.to_owned()
    } else {
        home.join(supplied_dir)
    };
    let mut target = if linux_file {
        PathBuf::from(&s.path)
    } else {
        cwd.join(s.path.trim())
    };
    if s.source == Source::Program
        && !target.is_file()
        && let Some(found) = path_exe(s.path.trim())
    {
        target = found;
    }
    if s.source != Source::Inline && !linux_file {
        let meta = fs::metadata(&target).map_err(io_error("TARGET_FILE"))?;
        if !meta.is_file() {
            return Err(RunError::message("TARGET_FILE", "目标路径不是文件。"));
        }
        if supplied_dir.is_empty()
            && let Some(parent) = target.parent()
        {
            cwd = parent.to_owned();
        }
    }
    if !fs::metadata(&cwd)
        .map_err(io_error("WORKING_DIRECTORY"))?
        .is_dir()
    {
        return Err(RunError::message(
            "WORKING_DIRECTORY",
            "工作目录不是文件夹。",
        ));
    }
    let exe = if s.source == Source::Program {
        if !target
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe") || e.eq_ignore_ascii_case("com"))
        {
            return Err(RunError::message(
                "PROGRAM_FORMAT",
                "请选择 .exe 或 .com 可执行程序，批处理文件应选择「脚本文件」。",
            ));
        }
        target.clone()
    } else {
        selected_interpreter(s).map_err(|m| RunError::message("INTERPRETER_MISSING", m))?
    };
    let mut spec = Spec {
        exe,
        args: vec![],
        cmd_tail: None,
        vars: vec![],
        cwd,
        temp: None,
    };
    if s.source == Source::Program {
        spec.args.extend(s.arguments.iter().map(OsString::from));
        return Ok(spec);
    }
    if s.source == Source::Inline
        && matches!(
            s.interpreter,
            Interpreter::WindowsPowerShell | Interpreter::PowerShell7
        )
    {
        inline_powershell(s, &mut spec)?;
        return Ok(spec);
    }
    let custom = s
        .profile
        .as_ref()
        .filter(|_| s.interpreter == Interpreter::Custom);
    let as_text = custom.is_some_and(|p| p.passing == Passing::Text);
    if s.source == Source::Inline && !as_text {
        let file = script_file(s, temp)?;
        target = file.0.clone();
        spec.temp = Some(file);
    }
    match s.interpreter {
        Interpreter::Cmd => {
            if !target
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
            {
                return Err(RunError::message(
                    "CMD_EXTENSION",
                    "CMD 的脚本文件须为 .cmd 或 .bat。",
                ));
            }
            // cmd expands each environment reference once with delayed expansion disabled.
            // The file and each argument stay inside their own quoted token.
            let prefix = format!("LES_SCRIPT_{}", Uuid::new_v4().simple());
            let mut parts = vec![];
            for (i, value) in std::iter::once(target.as_os_str().to_owned())
                .chain(s.arguments.iter().map(OsString::from))
                .enumerate()
            {
                let key = format!("{prefix}_{i}");
                parts.push(format!("\u{22}%{key}%\u{22}"));
                spec.vars.push((key.into(), value));
            }
            spec.args
                .extend(["/d", "/v:off", "/s", "/c"].map(OsString::from));
            spec.cmd_tail = Some(format!("\u{22}{}\u{22}", parts.join(" ")));
            return Ok(spec);
        }
        Interpreter::WindowsPowerShell | Interpreter::PowerShell7 => spec
            .args
            .extend(["-NoLogo", "-NoProfile", "-File"].map(OsString::from)),
        Interpreter::Wsl => {
            let names =
                wsl_distributions().map_err(|m| RunError::message("WSL_DISTRIBUTIONS", m))?;
            if names.is_empty() {
                return Err(RunError::message(
                    "WSL_DISTRIBUTION_MISSING",
                    "当前 Windows 用户尚未注册 WSL 发行版。",
                ));
            }
            if !s.distribution.trim().is_empty() {
                if !names
                    .iter()
                    .any(|n| n.eq_ignore_ascii_case(s.distribution.trim()))
                {
                    return Err(RunError::message(
                        "WSL_DISTRIBUTION_MISSING",
                        format!(
                            "当前 Windows 用户没有发行版「{}」。请在编辑器中重新选择。",
                            s.distribution.trim()
                        ),
                    ));
                }
                spec.args.extend([
                    "--distribution".into(),
                    OsString::from(s.distribution.trim()),
                ]);
            }
            let wsl_dir = if supplied_dir.starts_with('/') {
                supplied_dir.into()
            } else if linux_file && supplied_dir.is_empty() {
                s.path
                    .rsplit_once('/')
                    .map(|(p, _)| if p.is_empty() { "/" } else { p })
                    .unwrap_or("/")
                    .into()
            } else {
                spec.cwd.as_os_str().to_owned()
            };
            spec.args.extend(["--cd".into(),wsl_dir,"--exec".into(),"/bin/sh".into(),"-c".into(),
                r#"p=$1; shift; case "$p" in /*) ;; *) p=$(wslpath -u "$p") || exit $? ;; esac; exec /bin/bash "$p" "$@""#.into(),"lesportal".into()]);
        }
        Interpreter::Custom => spec
            .args
            .extend(custom.unwrap().arguments.iter().map(OsString::from)),
        _ => {}
    }
    let script_arg = if as_text {
        if s.source == Source::Inline {
            s.body.clone()
        } else {
            file_text(&target)?
        }
        .into()
    } else if s.interpreter == Interpreter::GitBash {
        target.to_string_lossy().replace('\\', "/").into()
    } else {
        target.into_os_string()
    };
    spec.args.push(script_arg);
    spec.args.extend(s.arguments.iter().map(OsString::from));
    Ok(spec)
}
