//! UI checks read Rust sources only. A prebuilt binary does not prove which
//! sources or version of the shared controls were used to build it.
use super::{invalid, limited, resource_root};
use lesportal_ui_lint as lint;
use std::{
    collections::BTreeSet,
    env, io,
    path::{Path, PathBuf},
};

fn missing(root: &Path) -> io::Error {
    invalid(format!(
        "无法定位插件源码包，请核对工程目录和 Cargo.toml · {}",
        root.display()
    ))
}

fn template_parent(dir: &Path) -> io::Result<Option<&Path>> {
    if let Some(parent) = dir.parent()
        && dir
            .file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case("plugin"))
        && parent.join("crates/ui-lint").try_exists()?
    {
        return Ok(Some(parent));
    }
    Ok(None)
}

fn package_at(root: &Path) -> io::Result<Option<PathBuf>> {
    let root = template_parent(root)?.unwrap_or(root);
    let config = lint::manifest(root)?;
    let workspace = config.get("workspace");
    let marker = workspace
        .and_then(|w| w.get("metadata"))
        .and_then(|m| m.get("lesportal"))
        .and_then(|m| m.get("ui-check"));
    let plugin = root.join("plugin");
    let has_plugin = plugin.join("Cargo.toml").try_exists()?;
    let member = |name: &str| {
        workspace
            .and_then(|w| w.get("members"))
            .and_then(|members| members.as_array())
            .is_some_and(|members| members.iter().any(|m| m.as_str() == Some(name)))
    };
    if marker.is_some()
        || (member("plugin") && member("crates/protocol"))
        || (has_plugin && root.join("crates/ui-lint").try_exists()?)
    {
        if marker.is_some_and(|v| v.as_integer() != Some(1))
            || !has_plugin
            || !root.join("crates/ui-lint/Cargo.toml").try_exists()?
            || !root.join("crates/protocol/Cargo.toml").try_exists()?
        {
            return Err(invalid(format!(
                "SDK 工程不完整，请从新版模板同步 UI 检查器和构建配置 · {}",
                root.display()
            )));
        }
        // check_package verifies the engine, the hooks and all business members.
        return Ok(Some(plugin));
    }
    // Do not infer the existence of a Rust package from a src/ directory.
    // Cargo may define explicit targets. The checker resolves them or fails.
    if config.get("package").is_some() {
        return Ok(Some(root.to_owned()));
    }
    if workspace.is_none() {
        return Err(missing(root));
    }
    Ok((has_plugin && member("plugin")).then_some(plugin))
}

fn check_package(package: &Path) -> io::Result<()> {
    lint::check_package(package)?;
    lint::foundation::verify_sdk(package, super::scaffold::FILES)?;
    println!("UI 源码检查通过 · {}", package.display());
    Ok(())
}

pub(super) fn project(root: &Path) -> io::Result<()> {
    let root = root.canonicalize()?;
    if root.join("crates/host/Cargo.toml").try_exists()?
        && root.join("crates/sdk/Cargo.toml").try_exists()?
    {
        lint::check_workspace(&root)?;
        lint::foundation::verify_sdk(&root, super::scaffold::FILES)?;
        println!("工作区 UI 源码检查通过 · {}", root.display());
        return Ok(());
    }
    let package = package_at(&root)?.ok_or_else(|| missing(&root))?;
    check_package(&package)
}

// For paths outside the standard layout, require a matching plugin ID before
// associating an enclosing project or the caller's working directory.
fn has_plugin_id(root: &Path, id: &str) -> bool {
    ["package/manifest.json", "plugin/package/manifest.json"]
        .iter()
        .any(|path| {
            limited(&root.join(path), lesportal_protocol::MAX_MANIFEST_BYTES)
                .and_then(|bytes| lesportal_protocol::parse_json(&bytes))
                .is_ok_and(|value| value["pluginId"].as_str() == Some(id))
        })
}

#[derive(Clone, Copy, PartialEq)]
enum Origin {
    Manifest,
    Executable,
    WorkingDirectory,
}

fn discover(
    start: &Path,
    origin: Origin,
    id: &str,
    packages: &mut BTreeSet<PathBuf>,
) -> io::Result<()> {
    let start = start.canonicalize()?;
    for root in start.ancestors() {
        let relative = start.strip_prefix(root).unwrap();
        let first = relative
            .iter()
            .next()
            .and_then(|part| part.to_str())
            .unwrap_or_default();
        let direct = match origin {
            Origin::Manifest => {
                root == start
                    || (start.parent() == Some(root)
                        && (first.eq_ignore_ascii_case("package") || first.starts_with("package-")))
            }
            Origin::Executable => root == start || first.eq_ignore_ascii_case("target"),
            Origin::WorkingDirectory => false,
        };
        let template = origin != Origin::WorkingDirectory
            && (template_parent(root)?.is_some()
                || (first.eq_ignore_ascii_case("plugin")
                    && root.join("crates/ui-lint").try_exists()?));
        if !root.join("Cargo.toml").try_exists()? {
            if template
                || (direct
                    && (root.join("src/main.rs").try_exists()?
                        || root.join("src/lib.rs").try_exists()?))
            {
                return Err(missing(root));
            }
            continue;
        }
        if direct || template || has_plugin_id(root, id) {
            if let Some(package) = package_at(root)? {
                packages.insert(package);
            } else if template || (origin == Origin::Manifest && direct) {
                return Err(missing(root));
            }
        }
        // A shared target/ under a virtual workspace is not enough to pick a
        // package. Never walk past a nested project into an unrelated one.
        break;
    }
    Ok(())
}

pub(super) fn nearby(manifest: &Path, exe: Option<&Path>, id: &str) -> io::Result<()> {
    let mut packages = BTreeSet::new();
    discover(resource_root(manifest), Origin::Manifest, id, &mut packages)?;
    if let Some(exe) = exe {
        discover(resource_root(exe), Origin::Executable, id, &mut packages)?;
    }
    if packages.is_empty() {
        discover(
            &env::current_dir()?,
            Origin::WorkingDirectory,
            id,
            &mut packages,
        )?;
    }
    if packages.is_empty() {
        if exe.is_some() {
            return Err(invalid(
                "UI015 · 打包需要对应的 Rust 源码和编译回执，请在插件工程内执行 package",
            ));
        }
        println!("未找到对应的 Rust 源码包，未执行 UI 源码检查。");
    }
    for package in packages {
        check_package(&package)?;
        if let Some(exe) = exe {
            lint::verify_plugin(&package, exe)?;
        }
    }
    Ok(())
}
