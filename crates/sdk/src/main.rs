mod icons;
mod scaffold;
mod simulate;
mod ui_check;

use lesportal_protocol::{
    HOST_API, MAX_MANIFEST_BYTES, Manifest,
    package::{MAX_EXECUTABLE_BYTES, entry_path, package_path, validate_pe},
};
use std::{
    env,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::Path,
    process::ExitCode,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ, FILE_SHARE_WRITE, MoveFileW,
};

const USAGE: &str = "lesportal-sdk --version\nlesportal-sdk icons [关键词]\nlesportal-sdk new <minimal|action|ai|background|window> <pluginId> <新工程目录>\nlesportal-sdk ui-check <工程目录>\nlesportal-sdk verify-workspace <工作区根目录>\nlesportal-sdk verify-artifact <工作区根目录> <EXE>\nlesportal-sdk check <manifest.json>\nlesportal-sdk package <manifest.json> <编译后的 EXE> <新插件目录>\nlesportal-sdk simulate <插件目录> <公开动作 ID> <合成输入 JSON 文件> <日志父目录> [--interrupt-after-accept]";
pub(crate) fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}
fn source_file(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let attr = file.metadata()?;
    if !attr.is_file() || attr.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(invalid(format!("需要普通本地文件：{}", path.display())));
    }
    Ok(file)
}
fn limited(path: &Path, max: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    source_file(path)?
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > max {
        return Err(invalid(format!("文件超过 {max} 字节：{}", path.display())));
    }
    Ok(bytes)
}
fn checked(path: &Path) -> io::Result<(Manifest, Vec<u8>)> {
    let bytes = limited(path, MAX_MANIFEST_BYTES)?;
    let manifest = Manifest::parse(&bytes)?;
    entry_path(&manifest.entrypoint)?;
    icons::check(&manifest)?;
    Ok((manifest, bytes))
}
fn executable(path: &Path) -> io::Result<File> {
    let mut f = source_file(path)?;
    let length = f.metadata()?.len();
    if !(1..=MAX_EXECUTABLE_BYTES).contains(&length) {
        return Err(invalid("入口程序必须在 1 字节到 128 MiB 之间"));
    }
    validate_pe(&mut f)?;
    Ok(f)
}

fn resource_directory(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(invalid(format!(
            "资源目录必须是普通目录：{}",
            path.display()
        )));
    }
    Ok(file)
}

fn resources(manifest: &Manifest, source: &Path, output: Option<&Path>) -> io::Result<()> {
    if manifest.package_files.is_empty() {
        return Ok(());
    }
    let _root = resource_directory(source)?;
    for declared in &manifest.package_files {
        let path = package_path(&declared.path)?;
        let mut parent = source.to_owned();
        let mut guards = Vec::new();
        for part in path.parent().unwrap() {
            parent.push(part);
            guards.push(resource_directory(&parent)?);
        }
        let file = source_file(&source.join(&path))?;
        if let Some(stage) = output {
            let dest = stage.join(&path);
            fs::create_dir_all(dest.parent().unwrap())?;
            let mut out = File::create_new(dest)?;
            declared.verify_copy(file, &mut out)?;
            out.sync_all()?;
        } else {
            declared.verify_copy(file, io::sink())?;
        }
    }
    Ok(())
}

fn resource_root(manifest: &Path) -> &Path {
    manifest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}
fn new_directory(
    destination: &Path,
    build: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .canonicalize()?;
    let name = destination
        .file_name()
        .ok_or_else(|| invalid("输出需指定新目录名"))?;
    let destination = parent.join(name);
    if destination.try_exists()? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("输出已存在：{}", destination.display()),
        ));
    }
    let work = tempfile::Builder::new()
        .prefix(".lesportal-sdk-")
        .tempdir_in(parent)?;
    build(work.path())?;
    let wide = |p: &Path| {
        p.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>()
    };
    // MoveFileW publishes the complete tree on the same volume and never replaces an existing destination.
    if unsafe { MoveFileW(wide(work.path()).as_ptr(), wide(&destination).as_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
fn write(root: &Path, name: &Path, data: &[u8]) -> io::Result<()> {
    let p = root.join(name);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(p, data)
}
fn package(manifest: &Path, exe: &Path, out: &Path, dev_version: Option<&str>) -> io::Result<()> {
    let (mut m, mut bytes) = checked(manifest)?;
    if let Some(version) = dev_version {
        // Preserve optional fields, extensions and the resource root of the original manifest.
        let mut document = lesportal_protocol::parse_json(&bytes)?;
        document["version"] = version.into();
        bytes = serde_json::to_vec_pretty(&document).map_err(io::Error::other)?;
        m = Manifest::parse(&bytes)?;
    }
    let entry = entry_path(&m.entrypoint)?;
    let mut program = executable(exe)?;
    ui_check::nearby(manifest, Some(exe), &m.plugin_id)?;
    new_directory(out, |stage| {
        write(stage, Path::new("manifest.json"), &bytes)?;
        let dest = stage.join(entry);
        fs::create_dir_all(dest.parent().unwrap())?;
        let mut writer = File::create_new(dest)?;
        io::copy(&mut program, &mut writer)?;
        writer.sync_all()?;
        resources(&m, resource_root(manifest), Some(stage))
    })?;
    println!(
        "正式插件目录 {} · {} v{} · 清单与公开动作契约通过 · 模拟场景未作为打包门禁执行",
        out.display(),
        m.plugin_id,
        m.version
    );
    Ok(())
}
fn string(value: &OsString) -> io::Result<&str> {
    value
        .to_str()
        .ok_or_else(|| invalid("命令参数需要有效 Unicode"))
}
fn run() -> io::Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [cmd] if cmd == "help" || cmd == "--help" => {
            println!("{USAGE}");
            Ok(())
        }
        [cmd] if cmd == "--version" => {
            let version = env!("CARGO_PKG_VERSION");
            println!("lesportal-sdk {version} (HOST_API {HOST_API})");
            Ok(())
        }
        [cmd] if cmd == "icons" => icons::list(""),
        [cmd, query] if cmd == "icons" => icons::list(string(query)?),
        [cmd, kind, id, dest] if cmd == "new" => {
            scaffold::create(string(kind)?, string(id)?, Path::new(dest))
        }
        [cmd, root] if cmd == "ui-check" => ui_check::project(Path::new(root)),
        [cmd, root, exe] if cmd == "verify-artifact" => {
            let package = lesportal_ui_lint::verify_artifact(Path::new(root), Path::new(exe))?;
            lesportal_ui_lint::foundation::verify_sdk(&package, scaffold::FILES)
        }
        [cmd, inputs, rules, ui] if cmd == "verify-kit" => lesportal_ui_lint::verify_kit(
            scaffold::FILES,
            string(inputs)?,
            string(rules)?,
            string(ui)?,
        ),
        [cmd, root] if cmd == "verify-workspace" => {
            lesportal_ui_lint::verify_engine(Path::new(root))?;
            println!("lesportal-ui-lint-current-v1");
            Ok(())
        }
        [cmd, path] if cmd == "check" => {
            let path = Path::new(path);
            let (m, _) = checked(path)?;
            ui_check::nearby(path, None, &m.plugin_id)?;
            resources(&m, resource_root(path), None)?;
            println!(
                "{} v{} · 清单及 {} 个公开动作契约通过",
                m.plugin_id,
                m.version,
                m.actions
                    .iter()
                    .filter(|a| a.visibility == "public")
                    .count()
            );
            Ok(())
        }
        [cmd, manifest, exe, out] if cmd == "package" => {
            package(Path::new(manifest), Path::new(exe), Path::new(out), None)
        }
        [cmd, manifest, exe, out, flag, version] if cmd == "package" && flag == "--dev-version" => {
            package(
                Path::new(manifest),
                Path::new(exe),
                Path::new(out),
                Some(string(version)?),
            )
        }
        [cmd, pkg, action, input, logs, rest @ ..]
            if cmd == "simulate"
                && (rest.is_empty()
                    || (rest.len() == 1 && rest[0] == "--interrupt-after-accept")) =>
        {
            simulate::run(
                Path::new(pkg),
                string(action)?,
                Path::new(input),
                Path::new(logs),
                !rest.is_empty(),
            )
        }
        _ => Err(invalid(USAGE)),
    }
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("SDK 错误 · {e}");
            ExitCode::FAILURE
        }
    }
}
