//! Build-time UI policy shared by Cargo, the release toolchain and standalone SDK.
//! Discover sources without executing build scripts, Cargo or procedural macros.
mod approval;
mod artifact;
mod evidence;
#[path = "../driver/runtime.rs"]
pub mod runtime;
pub use evidence::{artifact_inputs, verify_artifact, verify_kit, verify_plugin};
pub mod foundation;
pub mod generated;
mod packages;
mod rules;
mod sources;

pub use packages::manifest;
pub fn verify_engine(root: &Path) -> std::io::Result<()> {
    let root = sources::checked(root)?;
    rules::verify_engine(&root)?;
    let (workspace, kind) =
        packages::locate(&root)?.ok_or_else(|| fail("error[UI019] 缺少审批工作区"))?;
    if workspace != root {
        return Err(fail("error[UI019] 请从工作区根目录检查"));
    }
    approval::verify(&root, kind)
}

use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

#[derive(Default)]
struct Report {
    errors: Vec<String>,
}

fn fail(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}

fn portable(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn children(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut paths = fs::read_dir(dir)
        .map_err(|e| fail(format!("{} · {e}", dir.display())))?
        .map(|e| e.map(|e| e.path()))
        .collect::<io::Result<Vec<_>>>()?;
    paths.sort();
    Ok(paths)
}

impl Report {
    fn finish(mut self) -> io::Result<()> {
        self.errors.sort();
        if self.errors.is_empty() {
            Ok(())
        } else {
            Err(fail(self.errors.join("\n")))
        }
    }
}

/// An ordinary Rust package is checked even without a LesPortal workspace.
pub fn check_package(dir: &Path) -> io::Result<()> {
    inspect_package(dir, false)
}

fn inspect_package(dir: &Path, watch: bool) -> io::Result<()> {
    runtime::validate().map_err(|e| fail(format!("error[UI018] {e}")))?;
    let dir = sources::checked(dir)?;
    match packages::locate(&dir)? {
        Some((root, packages::Kind::Repository)) if watch && dir == root.join("crates/host") => {
            inspect_workspace(&root, true)
        }
        Some((root, kind)) => {
            if kind == packages::Kind::Repository {
                rules::verify_engine(&root)?;
            } else {
                rules::verify_engine(&root).map_err(|e| {
                    fail(format!(
                        "请从新版 SDK 模板同步 crates/ui-lint 和构建接入配置，保留业务源码 · {e}"
                    ))
                })?;
            }
            packages::inspect(&root, kind, Some(&dir), watch)?;
            if kind == packages::Kind::Template {
                foundation::check(&root, watch, None)?;
            }
            approval::verify(&root, kind)
        }
        None => packages::standalone(&dir, watch),
    }
}

pub fn check_workspace(root: &Path) -> io::Result<()> {
    inspect_workspace(root, false)
}

fn inspect_workspace(root: &Path, watch: bool) -> io::Result<()> {
    let root = sources::checked(root)?;
    crate::rules::verify_engine(&root)?;
    packages::inspect(&root, packages::Kind::Repository, None, watch)?;
    approval::verify(&root, packages::Kind::Repository)
}

fn rerun(path: &Path) -> io::Result<()> {
    let name = path
        .to_str()
        .filter(|s| !s.contains(['\r', '\n']))
        .ok_or_else(|| fail(format!("无法监控源码路径 · {}", path.display())))?;
    println!("cargo:rerun-if-changed={name}");
    Ok(())
}

pub fn build() -> io::Result<()> {
    let dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").ok_or_else(|| fail("缺少 Cargo 包路径"))?);
    inspect_package(&dir, true)?;
    evidence::record(&dir)
}
