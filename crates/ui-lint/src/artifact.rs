//! Recompute release receipt inputs from source, without executing Cargo.
use crate::{
    children, fail, manifest,
    packages::{self, Kind},
    rerun,
    sources::{Files, checked, metadata},
};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io,
    path::{Path, PathBuf},
};

fn workspace(root: &Path) -> io::Result<(Kind, Files)> {
    let Some((base, kind)) = packages::locate(root)? else {
        return Err(fail("找不到 UI 工作区"));
    };
    if root != base {
        return Err(fail("应从 UI 工作区根目录核对构建回执"));
    }
    Ok((kind, packages::members(root, kind, &manifest(root)?)?))
}

/// Resolve an untrusted receipt name strictly against the declared members.
pub fn package_dir(root: &Path, name: &str) -> Result<PathBuf, String> {
    fn resolve(root: &Path, name: &str) -> io::Result<PathBuf> {
        let mut found = None;
        for member in workspace(&checked(root)?)?.1 {
            let config = manifest(&member)?;
            let package = config
                .get("package")
                .and_then(|p| p.get("name"))
                .and_then(toml::Value::as_str);
            if package == Some(name) && found.replace(member).is_some() {
                return Err(fail(format!("工作区包名重复 · {name}")));
            }
        }
        found.ok_or_else(|| fail(format!("构建回执中的包未登记 · {name}")))
    }
    resolve(root, name).map_err(|e| e.to_string())
}

fn scope(root: &Path, dir: &Path, kind: Kind, members: Files) -> io::Result<Files> {
    if !members.contains(dir) {
        return Err(fail(format!("构建包未登记 · {}", dir.display())));
    }
    // Host and template builds inspect the entire workspace together. This
    // includes cross-package source imports and embedded example manifests.
    if kind == Kind::Template || dir == root.join("crates/host") {
        return Ok(members);
    }
    let mut pending = Files::from([dir.to_owned(), root.join("crates/ui-lint")]);
    let mut selected = Files::new();
    while let Some(package) = pending.pop_first() {
        if !members.contains(&package) {
            return Err(fail(format!("构建依赖未登记 · {}", package.display())));
        }
        if !selected.insert(package.clone()) {
            continue;
        }
        if package == root.join("crates/sdk") {
            // These are embedded as data by generated::templates and hence
            // absent from Cargo's dependency graph.
            pending.extend([root.join("crates/ui"), root.join("examples/process-plugin")]);
            let sdk = root.join("sdk");
            pending.extend(members.iter().filter(|m| m.starts_with(&sdk)).cloned());
        }
        pending.extend(packages::local_dependencies(
            &package,
            &manifest(&package)?,
        )?);
    }
    Ok(selected)
}

/// Length-frame both the relative path and the exact bytes, including binary
/// resources. A checkout can move without invalidating its receipts.
fn frame(hash: &mut Sha256, root: &Path, path: &Path, len: u64) -> io::Result<()> {
    let name = path
        .strip_prefix(root)
        .ok()
        .and_then(Path::to_str)
        .filter(|s| !s.contains(['\r', '\n']))
        .ok_or_else(|| fail(format!("构建输入路径无效 · {}", path.display())))?
        .replace(std::path::MAIN_SEPARATOR, "/");
    hash.update((name.len() as u64).to_le_bytes());
    hash.update(name.as_bytes());
    hash.update(len.to_le_bytes());
    Ok(())
}

fn fingerprint(root: &Path, dir: &Path, watch: bool) -> io::Result<String> {
    let (kind, members) = workspace(root)?;
    let mut pending = scope(root, dir, kind, members)?;
    if dir == root.join("crates/catalog-signer") {
        pending.insert(checked(&root.join("crates/host/src/private_data.rs"))?);
    }
    for name in [
        "Cargo.toml",
        "Cargo.lock",
        ".cargo/config.toml",
        "rust-toolchain.toml",
    ] {
        let path = root.join(name);
        if kind == Kind::Template && name == "Cargo.lock" && !path.try_exists()? {
            continue;
        }
        pending.insert(checked(&path)?);
    }
    let mut hash = Sha256::new();
    hash.update(b"lesportal-ui-inputs-v1\0");
    frame(&mut hash, root, dir, 0)?;
    for input in pending {
        // Cargo watches directories recursively, including additions/removals.
        if watch {
            rerun(&input)?;
        }
        let mut paths = vec![input.clone()];
        while let Some(path) = paths.pop() {
            let info = metadata(&path)?;
            if info.is_dir() {
                for child in children(&path)? {
                    // Only package-root target is build output. Nested folders
                    // such as wheel/target contain actual source.
                    if path == input && (child.ends_with("target") || child.ends_with(".git")) {
                        continue;
                    }
                    paths.push(child);
                }
            } else {
                frame(&mut hash, root, &path, info.len())?;
                let mut file = File::open(&path)?;
                if io::copy(&mut file, &mut hash)? != info.len() {
                    return Err(fail(format!("读取时构建输入发生变化 · {}", path.display())));
                }
            }
        }
    }
    Ok(format!("{:x}", hash.finalize()))
}

pub fn inputs(root: &Path, dir: &Path, watch: bool) -> Result<String, String> {
    let compute = || fingerprint(&checked(root)?, &checked(dir)?, watch);
    compute().map_err(|e| e.to_string())
}
