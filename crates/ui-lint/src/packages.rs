//! Cargo package discovery without evaluating project code or accessing a registry.
use super::{
    Report, fail, portable,
    sources::{self, Files, checked},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Component, Path, PathBuf},
};
use toml::Value;

#[path = "dependency_policy.rs"]
mod policy;
pub(super) use policy::nested_cargo_config;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Repository,
    Template,
}

pub fn manifest(dir: &Path) -> io::Result<Value> {
    let file = checked(&dir.join("Cargo.toml"))?;
    fs::read_to_string(&file)?
        .parse()
        .map_err(|e| fail(format!("{} · {e}", file.display())))
}

pub(super) fn locate(dir: &Path) -> io::Result<Option<(PathBuf, Kind)>> {
    for root in dir.ancestors() {
        if !root.join("Cargo.toml").try_exists()? {
            continue;
        }
        let config = manifest(root)?;
        let marker = config
            .get("workspace")
            .and_then(|w| w.get("metadata"))
            .and_then(|m| m.get("lesportal"))
            .and_then(|m| m.get("ui-check"));
        if marker.is_some_and(|v| v.as_integer() != Some(1)) {
            return Err(fail("不支持的 SDK workspace.metadata.lesportal.ui-check"));
        }
        if root.join("crates/host/Cargo.toml").is_file()
            && root.join("crates/sdk/Cargo.toml").is_file()
            && !dir.starts_with(root.join("target"))
        {
            return Ok(Some((root.into(), Kind::Repository)));
        }
        if marker.is_some()
            || (root.join("plugin").is_dir() && root.join("crates/protocol").is_dir())
        {
            return Ok(Some((root.into(), Kind::Template)));
        }
    }
    Ok(None)
}

pub(super) fn members(root: &Path, kind: Kind, config: &Value) -> io::Result<Files> {
    let workspace = config
        .get("workspace")
        .ok_or_else(|| fail("缺少 workspace"))?;
    let list = workspace
        .get("members")
        .and_then(Value::as_array)
        .ok_or_else(|| fail("缺少 workspace.members"))?;
    if config.get("package").is_some()
        || config.get("project").is_some()
        || workspace
            .get("exclude")
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty())
    {
        return Err(fail(
            "UI 工作区须使用虚拟工作区与显式成员清单，不得排除本地包",
        ));
    }
    let mut result = Files::new();
    for value in list {
        let path = value.as_str().ok_or_else(|| fail("工作区成员路径无效"))?;
        if path.is_empty()
            || path.contains(['*', '?', '[', ']', '\\'])
            || Path::new(path)
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
            || path
                .split('/')
                .any(|part| matches!(part, "" | "." | "target" | ".git"))
        {
            return Err(fail(format!("请显式登记工作区内的 Cargo 包目录 · {path}")));
        }
        let member = checked(&root.join(path))?;
        if member != root.join(path) || !result.insert(member) {
            return Err(fail(format!("重复或不规范的工作区成员 · {path}")));
        }
    }
    let required: &[&str] = match kind {
        Kind::Repository => &[
            "crates/host",
            "crates/sdk",
            "crates/ui-lint",
            "crates/ui",
            "crates/protocol",
            "sdk/runtime",
            "examples/process-plugin",
        ],
        Kind::Template => &["plugin", "crates/ui-lint", "crates/protocol"],
    };
    for name in required {
        if !result.contains(&root.join(name)) {
            return Err(fail(format!("缺少必要工作区成员 · {name}")));
        }
    }
    // An implicit mod can pick up files from a nested package without
    // any include! or #[path] for the source checker to resolve.
    for layer in ["crates/ui", "crates/ui-lint"] {
        let boundary = root.join(layer);
        if result.contains(&boundary)
            && result.iter().any(|dir| {
                *dir != boundary && (dir.starts_with(&boundary) || boundary.starts_with(dir))
            })
        {
            return Err(fail(format!("{layer} 不得与其他 Cargo 包嵌套")));
        }
    }
    Ok(result)
}

fn foundation(root: &Path, dir: &Path, kind: Kind, config: &Value) -> bool {
    let name = match portable(dir.strip_prefix(root).unwrap()).as_str() {
        "crates/ui" => "lesportal-ui",
        "crates/ui-lint" => "lesportal-ui-lint",
        "crates/protocol" => "lesportal-protocol",
        "crates/catalog-signer" if kind == Kind::Repository => "lesportal-catalog-signer",
        _ => return false,
    };
    config
        .get("package")
        .and_then(|p| p.get("name"))
        .and_then(Value::as_str)
        == Some(name)
}

fn wiring(root: &Path, dir: &Path, local_build: bool, config: &Value) -> io::Result<()> {
    let lint = root.join("crates/ui-lint");
    let dep = config
        .get("build-dependencies")
        .and_then(|d| d.get("lesportal-ui-lint"));
    let dep_path = dep.and_then(|d| d.get("path")).and_then(Value::as_str);
    let package = config
        .get("package")
        .ok_or_else(|| fail(format!("缺少 package · {}", dir.display())))?;
    let valid = if local_build {
        package.get("build").is_none() && dir.join("build.rs").is_file()
    } else {
        package
            .get("build")
            .and_then(Value::as_str)
            .is_some_and(|s| checked(&dir.join(s)).is_ok_and(|p| p == lint.join("build/check.rs")))
    };
    if !valid
        || !dep_path.is_some_and(|s| checked(&dir.join(s)).is_ok_and(|p| p == lint))
        || dep.is_some_and(|d| {
            d.get("optional").and_then(Value::as_bool) == Some(true)
                || d.get("package")
                    .is_some_and(|p| p.as_str() != Some("lesportal-ui-lint"))
        })
    {
        return Err(fail(format!(
            "{}/Cargo.toml · 请接入 lesportal-ui-lint 的构建检查",
            dir.display()
        )));
    }
    Ok(())
}

fn targets(dir: &Path, config: &Value, files: &Files, wired: bool) -> io::Result<()> {
    let invalid = |path: &str| {
        fail(format!(
            "{}/Cargo.toml · Cargo 目标须指向包内已扫描的 Rust 源码 · {path}",
            dir.display()
        ))
    };
    let package = config.get("package").ok_or_else(|| invalid("package"))?;
    let mut custom = false;
    let verify = |path: &str| {
        if files.contains(&checked(&dir.join(path))?) {
            Ok(())
        } else {
            Err(invalid(path))
        }
    };
    for key in ["lib", "bin", "example", "test", "bench"] {
        let Some(value) = config.get(key) else {
            continue;
        };
        let entries = if key == "lib" {
            std::slice::from_ref(value)
        } else {
            value.as_array().ok_or_else(|| invalid(key))?.as_slice()
        };
        for entry in entries {
            if let Some(path) = entry.get("path") {
                verify(path.as_str().ok_or_else(|| invalid(key))?)?;
                custom = true;
            }
        }
    }
    if !wired && let Some(path) = package.get("build").and_then(Value::as_str) {
        verify(path)?;
    }
    if !custom && !files.iter().any(|file| file.starts_with(dir.join("src"))) {
        return Err(invalid("src"));
    }
    Ok(())
}

// Inspect every target and inherited dependency without invoking Cargo. Reject
// source overrides before following a path or accepting a renamed crate.
pub(super) fn local_dependencies(dir: &Path, config: &Value) -> io::Result<Files> {
    let mut found = Files::new();
    let mut tables = vec![config];
    if let Some(ws) = config.get("workspace") {
        tables.push(ws);
    }
    if let Some(targets) = config.get("target").and_then(Value::as_table) {
        tables.extend(targets.values());
    }
    let mut deps = Vec::new();
    for table in tables {
        for key in [
            "dependencies",
            "build-dependencies",
            "dev-dependencies",
            "build_dependencies",
            "dev_dependencies",
        ] {
            if let Some(values) = table.get(key).and_then(Value::as_table) {
                for (name, dep) in values {
                    policy::dependency(dir, key, name, dep)?;
                    deps.push((name, dep));
                }
            }
        }
    }
    for (name, dep) in deps {
        if let Some(path) = dep.get("path") {
            let path = path.as_str().ok_or_else(|| fail("本地依赖路径无效"))?;
            found.insert(checked(&dir.join(path))?);
        } else if dep.get("workspace").and_then(Value::as_bool) == Some(true) {
            let workspace = config
                .get("package")
                .and_then(|p| p.get("workspace"))
                .and_then(Value::as_str);
            let origin = if let Some(path) = workspace {
                checked(&dir.join(path))?
            } else {
                dir.to_owned()
            };
            let mut resolved = false;
            for root in origin.ancestors() {
                if !root.join("Cargo.toml").try_exists()? {
                    continue;
                }
                let parent = manifest(root)?;
                let Some(ws) = parent.get("workspace") else {
                    continue;
                };
                if let Some(spec) = ws.get("dependencies").and_then(|d| d.get(name)) {
                    policy::dependency(root, "dependencies", name, spec)?;
                    if let Some(path) = spec.get("path").and_then(Value::as_str) {
                        found.insert(checked(&root.join(path))?);
                    }
                    resolved = true;
                }
                break;
            }
            if !resolved {
                return Err(fail(format!("未找到继承的工作区依赖 · {name}")));
            }
        }
    }
    Ok(found)
}

pub(super) fn inspect(
    root: &Path,
    kind: Kind,
    requested: Option<&Path>,
    watch: bool,
) -> io::Result<()> {
    if root
        .join("crates/ui-lint/src/exceptions.json")
        .try_exists()?
    {
        return Err(fail("UI 检查已取消逐文件豁免，请移除 exceptions.json"));
    }
    let config = manifest(root)?;
    let members = members(root, kind, &config)?;
    policy::workspace(root, kind, &config, watch)?;
    if let Some(dir) = requested
        && !members.contains(dir)
    {
        return Err(fail(format!(
            "包未登记到工作区 UI 检查 · {}",
            dir.display()
        )));
    }
    let all = kind == Kind::Template || requested.is_none();
    let inventory = sources::inventory(root, &members, watch && all)?;
    let mut graph = BTreeMap::new();
    let mut selected = local_dependencies(root, &config)?;
    let ui = root.join("crates/ui");
    for dir in &members {
        let config = manifest(dir)?;
        policy::package(Some(root), dir, &config)?;
        let sdk = kind == Kind::Repository && *dir == root.join("crates/sdk");
        let base = foundation(root, dir, kind, &config);
        let shared = *dir == ui;
        if shared && !base {
            return Err(fail("crates/ui 仅供 lesportal-ui 使用"));
        }
        if !base || shared {
            wiring(root, dir, sdk || shared, &config)?;
            targets(dir, &config, &inventory[dir], true)?;
        } else {
            targets(dir, &config, &inventory[dir], false)?;
        }
        // Protocol and signer have no UI build script but must not host page
        // styling. Only the checker itself is excluded from source inspection.
        let implementation = base && *dir == root.join("crates/ui-lint");
        if all || requested == Some(dir.as_path()) {
            selected.insert(dir.clone());
        }
        let dependencies = local_dependencies(dir, &config)?;
        if let Some(path) = dependencies.difference(&members).next() {
            return Err(fail(format!(
                "未登记的本地依赖 · {} → {}",
                dir.display(),
                path.display()
            )));
        }
        graph.insert(dir.clone(), (implementation, dependencies));
    }

    let mut report = Report::default();
    let mut visited = BTreeSet::new();
    while let Some(dir) = selected.pop_first() {
        if !visited.insert(dir.clone()) {
            continue;
        }
        let (implementation, deps) = graph
            .get(&dir)
            .ok_or_else(|| fail(format!("未登记的本地依赖 · {}", dir.display())))?;
        selected.extend(deps.iter().cloned());
        if *implementation {
            continue;
        }
        if watch && !all {
            super::rerun(&dir)?;
        }
        // A separate Cargo target must not import a different member's files
        // under its own module, macro and feature environment. The standalone
        // signer shares exactly one Host module, also checked as consumer code.
        let files = &inventory[&dir];
        let role = if dir == ui {
            sources::Role::Shared
        } else if dir == root.join("crates/sdk") {
            sources::Role::Sdk
        } else {
            sources::Role::Consumer
        };
        if kind == Kind::Repository && dir == root.join("crates/catalog-signer") {
            let mut signer = files.clone();
            signer.insert(checked(&root.join("crates/host/src/private_data.rs"))?);
            sources::scan(&mut report, root, &signer, role)?;
        } else {
            sources::scan(&mut report, root, files, role)?;
        }
    }
    if watch && !all {
        super::rerun(&root.join("crates/ui-lint"))?;
        super::rerun(&root.join("Cargo.toml"))?;
    }
    report.finish()
}

pub(super) fn standalone(dir: &Path, watch: bool) -> io::Result<()> {
    // Local crates may be siblings or subdirectories. Inventory each tree only
    // once, and do not inherit unrelated packages from an enclosing workspace.
    let mut pending = Files::from([dir.to_owned()]);
    let mut manifests = BTreeMap::new();
    while let Some(dir) = pending.pop_first() {
        if manifests.contains_key(&dir) {
            continue;
        }
        let config = manifest(&dir)?;
        policy::package(None, &dir, &config)?;
        policy::lockfile(&dir, false, watch)?;
        policy::nested_cargo_config(&dir.join(".cargo"), watch)?;
        pending.extend(local_dependencies(&dir, &config)?);
        manifests.insert(dir, config);
    }
    let dirs: Files = manifests.keys().cloned().collect();
    let mut report = Report::default();
    for root in dirs
        .iter()
        .filter(|d| !d.ancestors().skip(1).any(|a| dirs.contains(a)))
    {
        let packages = dirs
            .iter()
            .filter(|d| d.starts_with(root))
            .cloned()
            .collect();
        for (dir, files) in sources::inventory(root, &packages, watch)? {
            targets(&dir, &manifests[&dir], &files, false)?;
            sources::scan(&mut report, &dir, &files, sources::Role::Consumer)?;
        }
    }
    report.finish()
}
