//! Dependency and generator boundaries, shared by Cargo, SDK and index checks.
//! Never spawn Cargo here: even metadata queries can pick up an executable
//! wrapper supplied by an untrusted workspace.
use super::{Kind, checked, fail, manifest};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs, io,
    path::{Path, PathBuf},
    sync::OnceLock,
};
use toml::Value;

// Recreate after reviewing a dependency update. Sort Cargo.lock's crates.io
// rows by (name, version), retain checksum, and mark "direct" only if a local
// package lists that dependency. For indirect entries, use "macro" when
// Cargo's normalized [lib] declares a proc macro, otherwise "transitive".
// The policy fingerprint also covers this file. SDK workspaces prune the lock
// after creation, so they need subset membership, not a hash of the whole lock.
const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";

type Record = [&'static str; 4];

fn registry() -> io::Result<&'static [Record]> {
    static RECORDS: OnceLock<Result<Vec<Record>, String>> = OnceLock::new();
    RECORDS
        .get_or_init(|| {
            let rows: Vec<Record> =
                serde_json::from_str(include_str!("registry.json")).map_err(|e| e.to_string())?;
            if rows.is_empty()
                || !rows.windows(2).all(|pair| pair[0][..2] < pair[1][..2])
                || rows
                    .iter()
                    .any(|r| !matches!(r[3], "direct" | "transitive" | "macro"))
            {
                return Err("UI013 · registry.json 必须按名称和版本排序，类别有效且不重复".into());
            }
            Ok(rows)
        })
        .as_deref()
        .map_err(|e| fail(e.clone()))
}

fn reject(dir: &Path, item: &str, reason: &str) -> io::Error {
    fail(format!("{} error[UI013] {item} · {reason}", dir.display()))
}

fn field<'a>(value: &'a Value, name: &str) -> Option<&'a str> {
    value.get(name).and_then(Value::as_str)
}

fn procedural(config: &Value) -> bool {
    ["lib", "bin", "example", "test", "bench"]
        .iter()
        .filter_map(|kind| config.get(*kind))
        .flat_map(|v| {
            v.as_array()
                .map(Vec::as_slice)
                .unwrap_or(std::slice::from_ref(v))
        })
        .any(|target| {
            ["proc-macro", "proc_macro"]
                .iter()
                .any(|k| target.get(*k).and_then(Value::as_bool) == Some(true))
                || ["crate-type", "crate_type"].iter().any(|k| {
                    target
                        .get(*k)
                        .and_then(Value::as_array)
                        .is_some_and(|types| types.iter().any(|t| t.as_str() == Some("proc-macro")))
                })
        })
}

fn ui_crate(name: &str) -> bool {
    let normalized = name.to_ascii_lowercase().replace('_', "-");
    matches!(
        normalized.split('-').next(),
        Some(
            "gpui"
                | "egui"
                | "eframe"
                | "iced"
                | "slint"
                | "dioxus"
                | "tauri"
                | "wry"
                | "webview2"
                | "floem"
                | "vizia"
                | "xilem"
                | "druid"
                | "gtk"
                | "gtk4"
                | "fltk"
                | "imgui"
                | "libui"
                | "yew"
                | "leptos"
                | "winit"
        )
    )
}

fn macro_crate(name: &str) -> bool {
    matches!(
        name.rsplit(['-', '_']).next(),
        Some("macros" | "macro" | "derive")
    )
}

fn overrides(config: &Value) -> bool {
    [
        "patch",
        "replace",
        "paths",
        "source",
        "include",
        "cargo-features",
    ]
    .iter()
    .any(|key| config.get(*key).is_some())
}

pub(super) fn package(root: Option<&Path>, dir: &Path, config: &Value) -> io::Result<()> {
    let details = config
        .get("package")
        .ok_or_else(|| reject(dir, "Cargo.toml", "缺少 package"))?;
    if overrides(config) || procedural(config) {
        return Err(reject(dir, "Cargo.toml", "禁止本地过程宏和依赖源重定向"));
    }
    // links allows target.<triple>.<links> to replace the entire build script.
    if details.get("links").is_some() {
        return Err(reject(dir, "package.links", "不能允许 Cargo 替换检查脚本"));
    }
    if let Some(root) = root {
        if config.get("workspace").is_some()
            || details.get("workspace").is_some_and(|v| {
                !v.as_str()
                    .is_some_and(|p| checked(&dir.join(p)).is_ok_and(|s| s == root))
            })
        {
            return Err(reject(dir, "workspace", "成员不能切换到其他工作区"));
        }
        for (package, relative) in [
            ("lesportal-ui", "crates/ui"),
            ("lesportal-ui-lint", "crates/ui-lint"),
            ("lesportal-sdk", "crates/sdk"),
            ("lesportal-protocol", "crates/protocol"),
        ] {
            if (field(details, "name") == Some(package)) != (dir == root.join(relative)) {
                return Err(reject(dir, package, "受控包的名称与固定工作区路径必须一致"));
            }
        }
    }
    let local = root.and_then(|root| dir.strip_prefix(root).ok());
    let trusted = local.is_some_and(|path| {
        ["crates/ui-lint", "crates/sdk", "crates/ui"]
            .iter()
            .any(|s| path == Path::new(s))
    });
    let build = details.get("build");
    if trusted {
        if build.is_some() || !dir.join("build.rs").is_file() {
            return Err(reject(dir, "build.rs", "只能使用登记的生成器"));
        }
    } else if dir.join("build.rs").try_exists()?
        || build.is_some_and(|v| {
            if v.as_bool() == Some(false) {
                return false;
            }
            !root.zip(v.as_str()).is_some_and(|(root, path)| {
                checked(&dir.join(path))
                    .is_ok_and(|p| p == root.join("crates/ui-lint/build/check.rs"))
            })
        })
    {
        return Err(reject(
            dir,
            "build.rs",
            "不能引入自定义构建脚本，请使用统一的 UI 检查入口",
        ));
    }
    Ok(())
}

pub(super) fn dependency(dir: &Path, table: &str, alias: &str, spec: &Value) -> io::Result<()> {
    let name = field(spec, "package").unwrap_or(alias);
    let version = spec.as_str().or_else(|| field(spec, "version"));
    let path = field(spec, "path");
    if alias == "core"
        || ["git", "registry-index", "registry_index", "artifact"]
            .iter()
            .any(|key| spec.get(*key).is_some())
        || field(spec, "registry").is_some_and(|s| s != "crates-io")
    {
        return Err(reject(dir, name, "只允许已检查的工作区包和 crates.io 依赖"));
    }
    if table.starts_with("build")
        && !matches!(
            (alias, name, path, version),
            ("lesportal-ui-lint", "lesportal-ui-lint", Some(_), _)
                | ("serde_json", "serde_json", None, Some("=1.0.154"))
                | ("sha2", "sha2", None, Some("=0.10.9"))
        )
    {
        return Err(reject(dir, alias, "未登记的构建依赖"));
    }
    // Inherited definitions are checked at the workspace root.
    if spec.get("workspace").and_then(Value::as_bool) == Some(true) {
        return Ok(());
    }
    if macro_crate(name)
        || path.is_none() && registry()?.iter().any(|r| r[0] == name && r[3] == "macro")
    {
        return Err(reject(dir, name, "未登记的宏依赖，请先审核来源和用途"));
    }
    if (ui_crate(alias) || ui_crate(name))
        && !matches!(
            (alias, name, path, version),
            ("gpui-kit", "gpui-kit", None, Some("=1.0.0"))
                | ("sum-tree", "gpui_sum_tree", None, Some("=0.3.0"))
        )
    {
        return Err(reject(
            dir,
            &format!("{alias} ({name})"),
            "UI 库仅允许固定来源和版本的 GPUI Kit，组件从 lesportal-ui 引用",
        ));
    }
    if name == "gpui-kit" {
        let features = spec
            .get("features")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<BTreeSet<_>>();
        if spec.get("default-features").and_then(Value::as_bool) != Some(false)
            || features != BTreeSet::from(["gpui-fast", "component", "assets"])
        {
            return Err(reject(
                dir,
                name,
                "关闭 GPUI Kit 的默认特性，仅使用 gpui-fast、component 和 assets",
            ));
        }
    }
    let reserved = |s: &str| {
        matches!(
            s.replace('_', "-").as_str(),
            "lesportal-ui" | "lesportal-ui-lint"
        )
    };
    if (reserved(alias) || reserved(name))
        && (alias != name || name.contains('_') || path.is_none())
    {
        return Err(reject(
            dir,
            name,
            "共享 UI 和检查器须直接引用工作区内同名包",
        ));
    }
    Ok(())
}

// Cargo also reads configuration from the directory where the user starts
// a command. Check all descendants, including subdirectories of src.
pub(crate) fn nested_cargo_config(dir: &Path, watch: bool) -> io::Result<()> {
    for file in [dir.join("config"), dir.join("config.toml")] {
        if !file.try_exists()? {
            continue;
        }
        let config: Value = fs::read_to_string(checked(&file)?)?
            .parse()
            .map_err(io::Error::other)?;
        // Keep harmless local preferences, e.g. terminal color and offline mode.
        if !config.as_table().is_some_and(|table| {
            table
                .keys()
                .all(|k| matches!(k.as_str(), "term" | "net" | "http"))
        }) {
            return Err(reject(
                &file,
                "Cargo",
                "子目录不得覆写 UI 编译入口、编译参数或依赖来源",
            ));
        }
        if watch {
            crate::rerun(&file)?;
        }
    }
    Ok(())
}

pub(super) fn workspace(root: &Path, kind: Kind, config: &Value, watch: bool) -> io::Result<()> {
    if overrides(config) {
        return Err(reject(root, "Cargo.toml", "禁止工作区依赖源重定向"));
    }
    // The extensionless file takes precedence over the workspace wrapper.
    if root.join(".cargo/config").try_exists()? {
        return Err(reject(
            root,
            ".cargo/config",
            "请保留已登记的 .cargo/config.toml 作为唯一编译入口",
        ));
    }
    lockfile(root, kind == Kind::Repository || watch, watch)
}

fn registry_manifest(name: &str, version: &str) -> Option<PathBuf> {
    // No user-controlled path components may escape the registry cache.
    if ![name, version].iter().all(|s| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.+".contains(&b))
    }) {
        return None;
    }
    let home = env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|home| home.join(".cargo")))?;
    let base = home.join("registry/src");
    [
        "index.crates.io-1949cf8c6b5b557f",
        "github.com-1ecc6299db9ec823",
    ]
    .into_iter()
    .map(|registry| base.join(registry).join(format!("{name}-{version}")))
    .find(|dir| dir.join("Cargo.toml").is_file())
}

// Only a new package or a newly exposed direct dependency needs a metadata
// lookup. Read the normalized manifest Cargo has unpacked. Never run build.rs.
fn classify(lock: &Path, name: &str, version: &str, building: bool) -> io::Result<()> {
    let id = format!("{name} {version}");
    if ui_crate(name) || macro_crate(name) {
        return Err(reject(
            lock,
            &id,
            "未登记的 UI 或宏依赖，请先审核来源和用途",
        ));
    }
    let Some(dir) = registry_manifest(name, version) else {
        if building {
            return Err(reject(
                lock,
                &id,
                "缺少新增依赖的 Cargo 元数据，请先 cargo fetch --locked 再构建",
            ));
        }
        // Source-only checks must work on a clean checkout and with the SDK
        // alone. Cargo's mandatory build check fails closed if still missing.
        return Ok(());
    };
    let metadata = manifest(&dir)?;
    let package = metadata
        .get("package")
        .ok_or_else(|| reject(lock, &id, "依赖清单缺少 package"))?;
    if field(package, "name") != Some(name) || field(package, "version") != Some(version) {
        return Err(reject(lock, &id, "依赖清单与锁文件不一致"));
    }
    let generates = package.get("build").map_or_else(
        || dir.join("build.rs").is_file(),
        |v| v.as_bool() != Some(false),
    );
    let ui = ["categories", "keywords"]
        .iter()
        .filter_map(|k| package.get(*k).and_then(Value::as_array))
        .flatten()
        .filter_map(Value::as_str)
        .any(|kw| matches!(kw, "gui" | "ui" | "widgets") || ui_crate(kw));
    let ui_lib = metadata
        .get("lib")
        .and_then(|lib| field(lib, "name"))
        .is_some_and(ui_crate);
    if procedural(&metadata) || generates || ui || ui_lib {
        return Err(reject(
            lock,
            &id,
            "新增过程宏、构建脚本和 UI 依赖须先审核，再更新依赖快照",
        ));
    }
    Ok(())
}

fn dependencies(package: &Value) -> impl Iterator<Item = (&str, Option<&str>)> {
    // Cargo also emits "name version (source)" if the same name and version
    // are present at different sources. Dependency aliases never appear here.
    package
        .get("dependencies")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(|s| {
            let mut parts = s.split_whitespace();
            Some((parts.next()?, parts.next().filter(|v| !v.starts_with('('))))
        })
}

fn ui_dependencies(packages: &[Value]) -> BTreeSet<&str> {
    // Walk the reverse graph, including edges inside previously approved
    // packages. Features can expose an optional UI dependency at any depth.
    let mut parents: BTreeMap<_, Vec<_>> = BTreeMap::new();
    let mut pending = Vec::new();
    for pkg in packages.iter().filter(|p| p.get("source").is_some()) {
        let Some(name) = field(pkg, "name") else {
            continue;
        };
        for (dep, _) in dependencies(pkg) {
            parents.entry(dep).or_default().push(name);
            if ui_crate(dep) {
                pending.push(dep);
            }
        }
    }
    let mut ui = BTreeSet::new();
    while let Some(name) = pending.pop() {
        if ui.insert(name)
            && let Some(dependents) = parents.remove(name)
        {
            pending.extend(dependents);
        }
    }
    ui
}

pub(super) fn lockfile(root: &Path, required: bool, watch: bool) -> io::Result<()> {
    let path = root.join("Cargo.lock");
    if !required && !path.try_exists()? {
        return Ok(());
    }
    if watch {
        crate::rerun(&path)?
    }
    let lock: Value = fs::read_to_string(checked(&path)?)?
        .parse()
        .map_err(io::Error::other)?;
    let invalid = || reject(&path, "Cargo.lock", "无法确认依赖来源或校验和");
    let registry = registry()?;
    let packages = lock
        .get("package")
        .and_then(Value::as_array)
        .ok_or_else(invalid)?;
    if packages.is_empty() || overrides(&lock) {
        return Err(invalid());
    }
    let ui = ui_dependencies(packages);
    let macros: BTreeSet<_> = registry
        .iter()
        .filter(|r| r[3] == "macro")
        .map(|r| r[0])
        .collect();
    let direct: BTreeSet<_> = packages
        .iter()
        .filter(|p| p.get("source").is_none())
        .flat_map(dependencies)
        .collect();
    for package in packages {
        let name = field(package, "name").ok_or_else(invalid)?;
        let version = field(package, "version").ok_or_else(invalid)?;
        if package.get("replace").is_some() {
            return Err(invalid());
        }
        let Some(source) = package.get("source") else {
            if package.get("checksum").is_some() {
                return Err(invalid());
            }
            continue;
        };
        let checksum = field(package, "checksum").ok_or_else(invalid)?;
        if source.as_str() != Some(CRATES_IO)
            || checksum.len() != 64
            || !checksum.bytes().all(|c| c.is_ascii_hexdigit())
        {
            return Err(reject(&path, name, "源码必须来自 crates.io 并锁定校验和"));
        }
        let is_direct = direct.contains(&(name, None)) || direct.contains(&(name, Some(version)));
        if let Ok(index) = registry.binary_search_by_key(&(name, version), |row| (row[0], row[1])) {
            let row = registry[index];
            if checksum != row[2] {
                return Err(reject(&path, name, "依赖校验和与已审核版本不一致"));
            }
            if !is_direct || row[3] == "direct" {
                continue;
            }
            if row[3] == "macro" {
                return Err(reject(&path, name, "未登记为直接依赖的过程宏"));
            }
        }
        if ui.contains(name) {
            return Err(reject(&path, name, "未登记的间接 UI 封装依赖"));
        }
        // A new facade must not export an indirectly approved proc macro.
        // Normal use of an approved facade such as serde remains unchanged.
        if dependencies(package).any(|(dep, _)| macros.contains(dep) || macro_crate(dep)) {
            return Err(reject(
                &path,
                name,
                "新增依赖直接引用过程宏，须审核其导出接口",
            ));
        }
        classify(&path, name, version, watch)?;
    }
    Ok(())
}
