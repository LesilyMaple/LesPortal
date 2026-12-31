//! Cargo workspace wrapper. Keep rustc-private DLLs out of the application,
//! the SDK and third-party dependencies. Only the child loads the pinned sysroot.
mod identity;
pub mod runtime;
mod trust;
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
};

fn fail(s: impl ToString) -> io::Error {
    io::Error::other(s.to_string())
}

fn digest(path: &Path) -> io::Result<String> {
    trust::digest(&fs::read(path)?)
}

fn installation() -> io::Result<PathBuf> {
    let exe = env::current_exe()?;
    let folder = exe.parent().unwrap();
    let root = folder.parent().ok_or_else(|| fail("找不到工作区"))?;
    let compiler = folder.join("lesportal-ui-compiler.exe");
    let reviewed = trust::policy()?;
    trust::verify_driver(folder, &reviewed)?;
    if reviewed.publisher.len() != 144
        || fs::read_to_string(root.join("crates/ui-lint/ui.policy"))?
            .lines()
            .ne(include_str!("../ui.policy").lines())
    {
        return Err(fail("UI019 · 规则审批已变更，请重新运行 Prepare.ps1"));
    }
    runtime::validate().map_err(|err| fail(format!("[UI018] {err}")))?;
    for (file, source) in [
        ("launcher.rs", include_str!("launcher.rs")),
        ("compiler.rs", include_str!("compiler.rs")),
        ("semantic.rs", include_str!("semantic.rs")),
        ("layout.rs", include_str!("layout.rs")),
        ("placement.rs", include_str!("placement.rs")),
        ("roles.rs", include_str!("roles.rs")),
        ("identity.rs", include_str!("identity.rs")),
        ("stamp.rs", include_str!("stamp.rs")),
        ("drawing.rs", include_str!("drawing.rs")),
        ("runtime.rs", include_str!("runtime.rs")),
        ("trust.rs", include_str!("trust.rs")),
        ("Trust.ps1", include_str!("Trust.ps1")),
        ("ownership.rs", include_str!("ownership.rs")),
        ("Prepare.ps1", include_str!("Prepare.ps1")),
    ] {
        if fs::read_to_string(root.join("crates/ui-lint/driver").join(file))?.replace("\r\n", "\n")
            != source.replace("\r\n", "\n")
        {
            return Err(fail(format!(
                "语义检查器与 {file} 不一致，请运行 crates/ui-lint/driver/Prepare.ps1"
            )));
        }
    }
    if digest(&compiler)? != env!("UI_COMPILER_SHA256") {
        return Err(fail("语义检查器摘要不符，请重新准备工具"));
    }
    Ok(compiler)
}

fn value<'a>(args: &'a [String], opt: &str) -> Option<&'a str> {
    args.iter().enumerate().find_map(|(i, a)| {
        if a == opt {
            args.get(i + 1).map(String::as_str)
        } else {
            a.strip_prefix(opt)?.strip_prefix('=')
        }
    })
}

// OUT_DIR survives incremental builds. Check the actual files that rustc can
// include, even when Cargo has reused a previous build script invocation.
fn verify_generated(args: &[String]) -> io::Result<()> {
    use std::os::windows::fs::MetadataExt;

    let package = env::var("CARGO_PKG_NAME").map_err(fail)?;
    let names: &[&str] = match package.as_str() {
        "lesportal-ui" => &["strings.rs", "theme_tokens.rs", "runtime.rs"],
        "lesportal-sdk" => &["template_files.rs"],
        "lesportal-ui-lint" => &["policy.rs"],
        _ => &[],
    };
    let Some(out) = env::var_os("OUT_DIR").map(PathBuf::from) else {
        // Cargo first compiles the generator itself, before OUT_DIR exists.
        if names.is_empty()
            || (value(args, "--crate-name") == Some("build_script_build")
                && args.iter().any(|arg| Path::new(arg).ends_with("build.rs")))
        {
            return Ok(());
        }
        return Err(fail(format!("{package} 缺少生成文件目录 OUT_DIR")));
    };
    for folder in out.ancestors().skip(1) {
        if !folder.as_os_str().is_empty()
            && fs::symlink_metadata(folder)?.file_attributes() & 0x400 != 0
        {
            return Err(fail(format!(
                "生成目录不接受重解析点 · {}",
                folder.display()
            )));
        }
    }
    let mut pending = vec![out.clone()];
    let mut fingerprints = Vec::new();
    while let Some(path) = pending.pop() {
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_attributes() & 0x400 != 0 || !(meta.is_dir() || meta.is_file()) {
            return Err(fail(format!(
                "生成目录不接受链接或特殊路径 · {}",
                path.display()
            )));
        }
        if meta.is_dir() {
            for entry in fs::read_dir(path)? {
                pending.push(entry?.path());
            }
        } else {
            let name = path
                .strip_prefix(&out)
                .ok()
                .and_then(Path::to_str)
                .filter(|name| names.contains(name))
                .ok_or_else(|| fail(format!("未登记的 Rust 生成文件 · {}", path.display())))?;
            fingerprints.push(format!("{name}:{}", digest(&path)?));
        }
    }
    fingerprints.sort();
    if fingerprints.len() != names.len()
        || (!names.is_empty()
            && env::var("LESPORTAL_UI_GENERATED").as_deref() != Ok(fingerprints.join(",").as_str()))
    {
        return Err(fail(format!(
            "{package} 生成文件缺失或指纹不符，请重新构建 · {}",
            out.display()
        )));
    }
    Ok(())
}

// GPUI loads RT_GROUP_ICON #1 from the executable. Compile only this fixed
// data resource, alongside the build stamp, before hashing the linked Host.
fn host_icon(dir: &Path, binary: &Path) -> io::Result<PathBuf> {
    let sdk = env::var_os("WindowsSdkVerBinPath")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| fail("请在已加载 x64 MSVC 和 Windows SDK 的环境中构建主程序"))?;
    let binary = std::path::absolute(binary)?;
    let script = binary.with_extension("icon.rc");
    let resource = binary.with_extension("icon.res");
    fs::write(&script, "1 ICON \"lesportal.ico\"\n")?;
    let status = Command::new(sdk.join("x64/rc.exe"))
        .current_dir(dir.join("resources"))
        .args(["/nologo", "/x", "/fo"])
        .arg(&resource)
        .arg(&script)
        .status()?;
    if !status.success() {
        return Err(fail("无法编译主程序图标 lesportal.ico"));
    }
    Ok(resource)
}

struct Linked {
    binary: PathBuf,
    arguments: String,
    inputs: String,
    package: String,
    bin: String,
}

impl Linked {
    fn prepare(
        args: &[String],
        compiler: &Path,
        dlls: &std::ffi::OsStr,
        child: &mut Vec<String>,
    ) -> io::Result<Option<Self>> {
        if value(args, "--crate-type") != Some("bin")
            || !value(args, "--emit").is_some_and(|v| v.split(',').any(|s| s == "link"))
        {
            return Ok(None);
        }
        let Ok(inputs) = env::var("LESPORTAL_UI_INPUTS") else {
            return Ok(None);
        };
        let package = env::var("CARGO_PKG_NAME").map_err(fail)?;
        let bin = env::var("CARGO_BIN_NAME").map_err(fail)?;
        if ![&package, &bin].iter().all(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        }) || inputs.len() != 64
            || !inputs.bytes().all(|c| c.is_ascii_hexdigit())
        {
            return Err(fail("无效的编译回执字段"));
        }
        let out = Path::new(value(args, "--out-dir").ok_or_else(|| fail("缺少 Cargo 产物目录"))?);
        let name = value(args, "--crate-name").ok_or_else(|| fail("缺少 crate 名称"))?;
        // A package environment alone is not evidence of the compiler input.
        // In particular an unrelated binary must never be signed as a tool
        // which the next packaging step will execute.
        let dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").ok_or_else(|| fail("UI020"))?)
            .canonicalize()?;
        let mut sources = args
            .iter()
            .skip(1)
            .filter(|arg| !arg.starts_with('-') && arg.ends_with(".rs"));
        let source = Path::new(sources.next().ok_or_else(|| fail("UI020 · 缺少编译入口"))?)
            .canonicalize()?;
        if sources.next().is_some()
            || !source.starts_with(&dir)
            || name != bin.replace('-', "_")
            || (matches!(
                package.as_str(),
                "lesportal-sdk" | "lesportal-ui-lint" | "lesportal-host"
            ) && bin == package
                && source != dir.join("src/main.rs"))
        {
            return Err(fail("[UI020] 二进制名称或源码入口与 Cargo 包不一致"));
        }
        let suffix = args
            .iter()
            .find_map(|a| a.trim_start_matches("-C").strip_prefix("extra-filename="))
            .unwrap_or("");
        let binary = out.join(format!("{name}{suffix}.exe"));
        // The record is a fixed data-only source, type-checked by the same
        // driver. Never insert workspace strings into generated Rust syntax.
        let object = binary.with_extension("lpui.obj");
        let source = env::current_exe()?
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("crates/ui-lint/driver/stamp.rs");
        let status = Command::new(compiler)
            .env("PATH", dlls)
            .arg(&args[0])
            .args([
                "--emit=obj",
                "--crate-type=lib",
                "--crate-name=lesportal_ui_stamp",
                "--edition=2024",
            ])
            .arg(source)
            .arg("-o")
            .arg(&object)
            .status()?;
        if !status.success() {
            return Err(fail("无法编译 UI 构建标记"));
        }
        child.push(format!("-Clink-arg={}", object.display()));
        child.push("-Clink-arg=/INCLUDE:LESPORTAL_UI_BUILD".into());
        if package == "lesportal-host" && bin == package {
            let icon = host_icon(&dir, &binary)?;
            child.push(format!("-Clink-arg={}", icon.display()));
        }
        // Only commit a hash of the original compiler invocation. Arguments
        // can contain private filesystem paths or build-machine identifiers.
        let arguments = trust::digest(args.join("\0").as_bytes())?;
        Ok(Some(Self {
            arguments,
            binary,
            inputs,
            package,
            bin,
        }))
    }

    fn receipt(self) -> io::Result<()> {
        let Self {
            binary,
            inputs,
            package,
            bin,
            arguments,
        } = self;
        if !identity::matches(&mut fs::File::open(&binary)?, &package, &bin, &inputs)? {
            return Err(fail("产物内的 UI 构建标记不匹配"));
        }
        let out = binary.parent().unwrap();
        let hash = digest(&binary).map_err(|e| fail(format!("{} · {e}", binary.display())))?;
        // Cargo 1.100 links into <profile>/build/<package>/<hash>/out.
        // Receipts belong beside the final executable copied to <profile>.
        let profile = out
            .ancestors()
            .nth(4)
            .ok_or_else(|| fail("缺少 Cargo profile"))?;
        if !out.ends_with("out") || !out.ancestors().nth(3).unwrap().ends_with("build") {
            return Err(fail("无法识别 Cargo 产物目录"));
        }
        let dir = profile.join(".lesportal-ui");
        fs::create_dir_all(&dir)?;
        runtime::validate().map_err(|err| fail(format!("[UI018] {err}")))?;
        let approved = trust::policy()?;
        let driver = trust::verify_driver(
            env::current_exe()?.parent().ok_or_else(|| fail("UI019"))?,
            &approved,
        )?;
        let policy = approved.digest;
        let compiler = env!("UI_COMPILER_SHA256");
        let builder = trust::Builder::open()?;
        let key = builder.public()?;
        let message = trust::payload([
            &package, &bin, &hash, &inputs, &policy, compiler, &driver, &arguments, &key,
        ])?;
        let signature = builder.sign(&message)?;
        trust::verify(&key, &message, &signature)?;
        let record = format!(
            r#"{{"format":4,"package":"{package}","bin":"{bin}","sha256":"{hash}","inputs":"{inputs}","policy":"{policy}","compiler":"{compiler}","driver":"{driver}","arguments":"{arguments}","key":"{key}","signature":"{signature}","runtime":"UI018=pass"}}"#
        );
        fs::write(dir.join(format!("{hash}.json")), record)
    }
}
// Cargo falls back to a single UTF-8 response file on Windows when the
// dependency search paths exceed CreateProcess's command-line limit. Expand
// it once, before checking any flags. Never forward the path to rustc.
fn cargo_args() -> io::Result<Vec<String>> {
    use std::os::windows::fs::MetadataExt;
    let mut args: Vec<_> = env::args().skip(1).collect();
    if let [_, file] = args.as_slice()
        && let Some(path) = file.strip_prefix('@')
    {
        let path = Path::new(path);
        let meta = fs::symlink_metadata(path)?;
        if !path.is_absolute()
            || path.parent() != Some(env::temp_dir().as_path())
            || !path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("cargo-argfile."))
            || !meta.is_file()
            || meta.file_attributes() & 0x400 != 0
        {
            return Err(fail("[UI019] 无效的 Cargo 参数文件"));
        }
        let data = fs::read_to_string(path)?;
        if !data.ends_with('\n') || data.contains(['\0', '\r']) {
            return Err(fail("[UI019] 无效的 Cargo 参数编码"));
        }
        args.pop();
        args.extend(data.split_terminator('\n').map(str::to_owned));
        if value(&args, "--emit").is_none() || args.iter().any(|arg| arg.starts_with('@')) {
            return Err(fail("[UI019] 只接受单层 Cargo 编译参数"));
        }
    }
    Ok(args)
}

fn run() -> io::Result<ExitCode> {
    let args = cargo_args()?;
    if args.first().is_some_and(|a| a == "--verify-installation") {
        installation()?;
        println!("lesportal-ui-driver-v1");
        return Ok(ExitCode::SUCCESS);
    }
    let Some(rustc) = args.first() else {
        return Err(fail("缺少 rustc 路径"));
    };
    if value(&args, "--emit").is_none()
        && args
            .iter()
            .any(|a| a.starts_with("--print") || a == "-vV" || a == "-V")
    {
        return Ok(
            if Command::new(rustc).args(&args[1..]).status()?.success() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            },
        );
    }
    let compiler = installation()?;
    if args.iter().any(|a| {
        a.starts_with('@')
            || a.starts_with("--sysroot")
            || a.starts_with("-Z")
            || a.contains("lesportal_ui_compiler")
            || matches!(
                a.trim_start_matches("-C").split('=').next(),
                Some("linker" | "link-args" | "linker-plugin-lto" | "extra-plugins")
            )
            || a.trim_start_matches("-C").starts_with("link-arg=")
                && a.trim_start_matches("-C") != "link-arg=/PDBALTPATH:%_PDB%"
    }) {
        return Err(fail("[UI019] 请移除覆盖工具链、检查器或链接输入的编译参数"));
    }
    verify_generated(&args).map_err(|e| fail(format!("[UI014] {e}")))?;
    let sysroot = Path::new(env!("UI_SYSROOT"));
    let path = env::join_paths(
        [
            sysroot.join("bin"),
            sysroot.join("lib/rustlib/x86_64-pc-windows-msvc/lib"),
        ]
        .into_iter()
        .chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
    )
    .map_err(fail)?;
    let mut child = args.clone();
    // An env! guard would invalidate Cargo's cache on every invocation,
    // because Cargo cannot see variables set inside this child process.
    let package = env::var("CARGO_PKG_NAME").map_err(fail)?;
    // A standalone project cannot inherit drawing privileges by renaming a package.
    let site = match package.as_str() {
        "lesportal-host" => Some("crates/host"),
        "lesportal-sdk" => Some("crates/sdk"),
        "lesportal-catalog-signer" => Some("crates/catalog-signer"),
        "lesportal-clipboard" => Some("plugins/clipboard"),
        "lesportal-screenshot" => Some("plugins/screenshot"),
        "lesportal-quick-preview" => Some("plugins/quick-preview"),
        "lesportal-file-unlocker" => Some("plugins/file-unlocker"),
        _ => None,
    };
    if let Some(relative) = site {
        let dir = env::var_os("CARGO_MANIFEST_DIR").ok_or_else(|| fail("缺少包路径"))?;
        let root = compiler
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| fail("缺少工作区"))?;
        if Path::new(&dir).canonicalize()? != root.join(relative).canonicalize()? {
            return Err(fail("[UI016] 绘制权限只对已登记的源包生效"));
        }
    }
    // Only the actual workspace implementations may own trusted crate names.
    for (name, directory) in [("lesportal-ui", "ui"), ("lesportal-ui-lint", "ui-lint")] {
        if package == name || value(&args, "--crate-name") == Some(&name.replace('-', "_")) {
            let dir = env::var_os("CARGO_MANIFEST_DIR").ok_or_else(|| fail("缺少包路径"))?;
            let root = compiler
                .parent()
                .and_then(Path::parent)
                .ok_or_else(|| fail("缺少工作区"))?;
            if package != name
                || Path::new(&dir).canonicalize()?
                    != root.join("crates").join(directory).canonicalize()?
            {
                return Err(fail("[UI013] 共享库和检查器名称仅限工作区原始包使用"));
            }
        }
    }
    if package == "lesportal-ui-lint" && value(&args, "--crate-name") == Some("build_script_build")
    {
        child.extend([
            "--check-cfg=cfg(lesportal_ui_compiler)".into(),
            "--cfg=lesportal_ui_compiler".into(),
        ]);
    }
    if env::var_os("CARGO_BIN_NAME").is_some()
        && !matches!(
            package.as_str(),
            "lesportal-ui-lint" | "lesportal-catalog-signer"
        )
        && env::var_os("LESPORTAL_UI_INPUTS").is_none()
    {
        return Err(fail("缺少构建检查输入，须接入 lesportal-ui-lint"));
    }
    let linked = Linked::prepare(&args, &compiler, &path, &mut child)?;
    // Send exactly the checked arguments plus our own link inputs. A second
    // file read here could validate one set of inputs and compile another.
    let mut process = Command::new(&compiler)
        .env("PATH", &path)
        .arg("--lesportal-stdin-args")
        .stdin(Stdio::piped())
        .spawn()?;
    let written = process
        .stdin
        .take()
        .unwrap()
        .write_all(child.join("\0").as_bytes());
    let status = process.wait()?;
    written?;
    if !status.success() {
        return Ok(ExitCode::FAILURE);
    }
    verify_generated(&args).map_err(|e| fail(format!("[UI014] {e}")))?;
    if let Some(target) = linked {
        target.receipt()?;
    }
    Ok(ExitCode::SUCCESS)
}
fn main() -> ExitCode {
    run().unwrap_or_else(|e| {
        eprintln!("error[UI015] {e}");
        ExitCode::FAILURE
    })
}
