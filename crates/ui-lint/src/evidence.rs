//! Tie a release executable to the workspace, package and policy it was compiled with.
//! Verification reads files only. Receipts complement the signed release pipeline.
use crate::{artifact, fail, packages, rerun, sources::checked, verify_engine};
#[path = "../driver/identity.rs"]
mod identity;
#[path = "../driver/trust.rs"]
mod trust;

pub(super) fn verify_policy(root: &Path) -> io::Result<()> {
    crate::runtime::validate().map_err(|e| fail(format!("error[UI018] {e}")))?;
    trust::policy()?;
    let policy = checked(&root.join("crates/ui-lint/ui.policy"))?;
    if fs::read_to_string(policy)?
        .lines()
        .ne(include_str!("../ui.policy").lines())
    {
        return Err(fail("error[UI019] 工作区与检查器的审批记录不一致"));
    }
    Ok(())
}

fn signed(receipt: &serde_json::Value, publisher_only: bool) -> io::Result<()> {
    let invalid = || fail("error[UI020] 需要已签名的构建证明，请使用当前可信环境重新构建");
    let field = |name: &str| receipt[name].as_str().ok_or_else(invalid);
    let key = field("key")?;
    let signature = field("signature")?;
    let endorsement = receipt.get("publisherSignature");
    let reviewed = trust::policy()?;
    if receipt["format"].as_u64() != Some(4)
        || receipt["runtime"] != "UI018=pass"
        || receipt["policy"] != reviewed.digest
        // Only the twelve original v4 fields and an optional endorsement are defined.
        || receipt.as_object().ok_or_else(invalid)?.len() != 12 + usize::from(endorsement.is_some())
    {
        return Err(invalid());
    }
    let data = trust::payload([
        field("package")?,
        field("bin")?,
        field("sha256")?,
        field("inputs")?,
        field("policy")?,
        field("compiler")?,
        field("driver")?,
        field("arguments")?,
        key,
    ])?;
    if let Some(endorsement) = endorsement {
        if key == reviewed.publisher {
            return Err(invalid());
        }
        // Match Trust.ps1. Bind both the exact build claim and its original signature.
        let claim = format!("LesPortal.BuildEndorsement/1\n{data}{signature}\n");
        trust::verify(
            reviewed.publisher,
            &claim,
            endorsement.as_str().ok_or_else(invalid)?,
        )?;
    } else if key != reviewed.publisher
        && (publisher_only || key != trust::Builder::open()?.public()?)
    {
        return Err(invalid());
    }
    trust::verify(key, &data, signature)
}
use sha2::{Digest, Sha256};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

pub(super) fn record(dir: &Path) -> io::Result<()> {
    let dir = checked(dir)?;
    let (root, _) = packages::locate(&dir)?.ok_or_else(|| fail("UI015 · 缺少受控工作区"))?;
    let wrapper = root.join(".cargo/lesportal-ui-driver.exe");
    rerun(&checked(&root.join(".cargo/lesportal-ui-tools.txt"))?)?;
    trust::verify_driver(&root.join(".cargo"), &trust::policy()?)?;
    for file in [&wrapper, &root.join(".cargo/lesportal-ui-compiler.exe")] {
        rerun(&checked(file)?)?;
    }
    println!("cargo:rerun-if-env-changed=RUSTC_WORKSPACE_WRAPPER");
    let active = env::var_os("RUSTC_WORKSPACE_WRAPPER").map(PathBuf::from);
    if active.and_then(|path| path.canonicalize().ok()) != Some(wrapper.canonicalize()?) {
        return Err(fail(
            "UI015 · 需要项目根目录的 rustc-workspace-wrapper，请清除编译器覆盖并执行 crates/ui-lint/driver/Prepare.ps1",
        ));
    }
    // Cargo can also inject compiler inputs from a parent config or the
    // environment, outside the manifest and reviewed dependency graph.
    println!("cargo:rerun-if-env-changed=CARGO_ENCODED_RUSTFLAGS");
    let flags = env::var("CARGO_ENCODED_RUSTFLAGS").map_err(io::Error::other)?;
    if flags.split('\x1f').any(|arg| {
        arg.starts_with('@')
            || arg.starts_with("-Z")
            || matches!(
                arg.split('=').next(),
                Some(
                    "--extern"
                        | "--sysroot"
                        | "--emit"
                        | "--crate-name"
                        | "--crate-type"
                        | "--out-dir"
                )
            )
            || arg.contains("lesportal_ui_compiler")
    }) {
        return Err(fail(
            "UI015 · 请清除覆盖依赖、检查器或编译产物的 Rust 编译参数",
        ));
    }
    let inputs = artifact::inputs(&root, &dir, true).map_err(fail)?;
    println!("cargo:rustc-env=LESPORTAL_UI_INPUTS={inputs}");
    Ok(())
}

/// Offline counterpart of scripts/package_sdk.py. Read the running SDK,
/// its policy and its embedded template, without requiring a checkout.
pub fn verify_kit(
    files: &[(&str, &[u8])],
    inputs: &str,
    rules: &str,
    foundation: &str,
) -> io::Result<()> {
    let exe = env::current_exe()?;
    let mut hash = Sha256::new();
    io::copy(&mut fs::File::open(&exe)?, &mut hash)?;
    let hash = format!("{:x}", hash.finalize());
    let path = exe
        .with_file_name(".lesportal-ui")
        .join(format!("{hash}.json"));
    if fs::metadata(&path)?.len() > 4096 {
        return Err(fail("error[UI020] SDK 构建证明过大"));
    }
    let proof: serde_json::Value = serde_json::from_slice(&fs::read(path)?)?;
    signed(&proof, true)?;
    if proof["package"] != "lesportal-sdk"
        || proof["bin"] != "lesportal-sdk"
        || proof["sha256"] != hash
        || proof["inputs"] != inputs
    {
        return Err(fail("error[UI020] SDK 构建证明与当前程序不符"));
    }
    let mut hash = Sha256::new();
    for &(name, text) in crate::rules::BUILT {
        for field in [name, text] {
            hash.update(field.as_bytes());
            hash.update([0]);
        }
    }
    if rules != format!("{:x}", hash.finalize())
        || foundation != crate::foundation::embedded(files)?
        || !identity::matches(
            &mut fs::File::open(env::current_exe()?)?,
            "lesportal-sdk",
            "lesportal-sdk",
            inputs,
        )?
    {
        return Err(fail(
            "error[UI015] SDK 程序、规则、共享库和编译回执不匹配，请重新解压完整开发包",
        ));
    }
    Ok(())
}

fn expected_inputs(root: &Path, name: &str) -> io::Result<(PathBuf, String)> {
    let dir = artifact::package_dir(root, name).map_err(fail)?;
    let inputs = if dir == root.join("crates/ui-lint") {
        trust::policy()?.digest
    } else {
        artifact::inputs(root, &dir, false).map_err(fail)?
    };
    Ok((dir, inputs))
}

/// Recompute the build input digest before trusting any executable from a remote build.
pub fn artifact_inputs(root: &Path, package: &str) -> io::Result<String> {
    let root = checked(root)?;
    verify_engine(&root)?;
    if !matches!(
        packages::locate(&root)?,
        Some((_, packages::Kind::Repository))
    ) {
        return Err(fail("UI019 · 请从正式工作区根目录核对构建输入"));
    }
    Ok(expected_inputs(&root, package)?.1)
}

pub fn verify_artifact(root: &Path, exe: &Path) -> io::Result<PathBuf> {
    let root = checked(root)?;
    verify_engine(&root)?;
    let exe = checked(exe)?;
    let mut hash = Sha256::new();
    let mut file = fs::File::open(&exe)?;
    io::copy(&mut file, &mut hash)?;
    let hash = format!("{:x}", hash.finalize());
    let path = exe
        .parent()
        .ok_or_else(|| fail("程序路径无效"))?
        .join(".lesportal-ui")
        .join(format!("{hash}.json"));
    let invalid = || {
        fail(format!(
            "error[UI015] 缺少匹配当前源码、规则和程序的编译回执，请重新构建 · {}",
            exe.display()
        ))
    };
    if !path.try_exists()? || fs::metadata(checked(&path)?)?.len() > 4096 {
        return Err(invalid());
    }
    let receipt: serde_json::Value =
        serde_json::from_slice(&fs::read(path)?).map_err(|_| invalid())?;
    signed(&receipt, false)?;
    let name = receipt["package"].as_str().ok_or_else(invalid)?;
    let bin = receipt["bin"].as_str().ok_or_else(invalid)?;
    let (dir, inputs) = expected_inputs(&root, name)?;
    if receipt["sha256"] != hash
        || receipt["inputs"] != inputs
        || !identity::matches(&mut file, name, bin, &inputs).unwrap_or(false)
    {
        return Err(invalid());
    }
    Ok(dir)
}

pub fn verify_plugin(package: &Path, exe: &Path) -> io::Result<()> {
    let package = checked(package)?;
    let (root, _) =
        packages::locate(&package)?.ok_or_else(|| fail("UI015 · 请从当前 SDK 模板构建并打包"))?;
    if verify_artifact(&root, exe)? != package {
        return Err(fail("UI015 · 编译回执与插件源码包不匹配"));
    }
    Ok(())
}
