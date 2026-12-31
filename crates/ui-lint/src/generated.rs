//! Canonical generated Rust is part of the checker policy. An input may supply
//! a typed scalar, an escaped string, or an inventory path, never Rust syntax.
//! Reconstruct the entire output from the original inputs when verifying it.
#[path = "../build/output.rs"]
mod output;

use crate::{check_package, children, fail, rerun, rules::files, sources::checked};
use output::Outputs;
use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Path, PathBuf},
};

/// Cargo entry points are deliberately parameterless. The package cannot
/// specify an alternative input, destination, code generator or validation mode.
pub fn ui() -> io::Result<()> {
    generate("lesportal-ui")
}

pub fn sdk() -> io::Result<()> {
    generate("lesportal-sdk")
}

fn generate(package: &str) -> io::Result<()> {
    if env::var("CARGO_PKG_NAME").as_deref() != Ok(package) {
        return Err(fail("UI 生成器与当前包不匹配"));
    }
    let dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").ok_or_else(|| fail("缺少 Cargo 包路径"))?);
    let root = checked(&dir.join("../.."))?;
    let out = output::directory()?;
    output::write(&out, &expected(package, &root, true)?)?;
    output::publish(&out, &expected(package, &root, false)?)
}

/// Recheck the actual Cargo output, including a reused OUT_DIR. This path
/// does not run build scripts, write files or print Cargo directives.
pub fn verify(package: &str, root: &Path, out: &Path) -> io::Result<()> {
    output::verify(out, &expected(package, &checked(root)?, false)?)
}

/// Validate source inputs in the Git index or workspace, without a build.
pub(crate) fn check_inputs(package: &str, root: &Path) -> io::Result<()> {
    expected(package, root, false).map(|_| ())
}

fn expected(package: &str, root: &Path, watch: bool) -> io::Result<Outputs> {
    match package {
        "lesportal-ui" => Ok(Outputs::from([
            ("strings.rs", strings(root, watch)?),
            (
                "runtime.rs",
                include_str!("../driver/runtime.rs").to_string(),
            ),
            ("theme_tokens.rs", theme(root, watch)?),
        ])),
        "lesportal-sdk" => Ok(Outputs::from([(
            "template_files.rs",
            templates(root, watch)?,
        )])),
        "lesportal-ui-lint" => files::policy(&root.join("crates/ui-lint")).map(output::snapshot),
        _ => Ok(Outputs::new()),
    }
}

fn resource(root: &Path, name: &str, watch: bool) -> io::Result<Vec<u8>> {
    let path = checked(&root.join("crates/ui/resources").join(name))?;
    if watch {
        rerun(&path)?;
    }
    fs::read(path)
}

fn strings(root: &Path, watch: bool) -> io::Result<String> {
    let mut messages = BTreeMap::new();
    for name in ["zh-CN.json", "host-zh-CN.json"] {
        let entries: BTreeMap<String, String> =
            serde_json::from_slice(&resource(root, name, watch)?)
                .map_err(|e| fail(format!("{name} · {e}")))?;
        for (key, value) in entries {
            if messages.insert(key.clone(), value).is_some() {
                return Err(fail(format!("语言资源键重复 · {key}")));
            }
        }
    }
    let mut code = String::from("#[macro_export] macro_rules! zh {\n");
    for (key, value) in messages {
        code.push_str(&format!("({key:?}) => {{ {value:?} }};\n"));
    }
    code.push_str("}\n");
    Ok(code)
}

// The field names, types and constructors are fixed by the policy. The same
// ThemeSet drives GPUI Kit and measurements made without a live Window.
fn theme(root: &Path, watch: bool) -> io::Result<String> {
    let set: serde_json::Value =
        serde_json::from_slice(&resource(root, "lesportal-pane-theme.json", watch)?)
            .map_err(io::Error::other)?;
    let variants = set["themes"]
        .as_array()
        .ok_or_else(|| fail("缺少主题列表"))?;
    let variant = |mode: &str| {
        let mut matches = variants.iter().filter(|v| v["mode"] == mode);
        match (matches.next(), matches.next()) {
            (Some(v), None) => Ok(v),
            _ => Err(fail(format!("主题模式缺失或重复 · {mode}"))),
        }
    };
    let (light, dark) = (variant("light")?, variant("dark")?);
    let shared = |key: &str| {
        if light[key] != dark[key] || light[key].is_null() {
            Err(fail(format!("浅色与暗色主题需要一致的令牌 · {key}")))
        } else {
            Ok(&light[key])
        }
    };
    let mut code = String::new();
    for (key, name) in [
        ("font.family", "UI_FONT"),
        ("mono_font.family", "MONO_FONT"),
    ] {
        let family = shared(key)?
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| fail(format!("主题字体无效 · {key}")))?;
        code.push_str(&format!("pub const {name}: &str = {family:?};\n"));
    }
    // The generator emits data only. Construct pixel and radius tokens in
    // design/tokens.rs under the same compiler rules as all other metrics.
    for (key, name) in [
        ("font.size", "AUXILIARY"),
        ("mono_font.size", "MICRO"),
        ("radius", "PANEL_RADIUS"),
        ("radius.lg", "CARD_RADIUS"),
        ("window.radius", "WINDOW_RADIUS"),
    ] {
        let value = shared(key)?
            .as_f64()
            .map(|x| x as f32)
            .filter(|x| x.is_finite() && *x > 0.)
            .ok_or_else(|| fail(format!("主题尺寸无效 · {key}")))?;
        code.push_str(&format!("const THEME_{name}: f32 = {value:?};\n"));
    }
    for (theme, name) in [(light, "LIGHT_BACKGROUND"), (dark, "DARK_BACKGROUND")] {
        let rgb = theme["colors"]["background"]
            .as_str()
            .and_then(|s| s.strip_prefix('#'))
            .filter(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            .ok_or_else(|| fail(format!("主题背景必须为 #RRGGBB · {name}")))?;
        code.push_str(&format!(
            "#[cfg(windows)] pub(crate) const {name}: u32 = {rgb};\n"
        ));
    }
    Ok(code)
}

fn templates(root: &Path, watch: bool) -> io::Result<String> {
    let mut files = BTreeMap::new();
    for name in [
        ".cargo/config.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
        "crates/protocol/Cargo.toml",
        "crates/protocol/src",
        "crates/ui/Cargo.toml",
        "crates/ui/build.rs",
        "crates/ui/src",
        "crates/ui/resources",
        "crates/ui-lint/Cargo.toml",
        "crates/ui-lint/ui.policy",
        "crates/ui-lint/build.rs",
        "crates/ui-lint/build",
        "crates/ui-lint/driver",
        "crates/ui-lint/src",
    ] {
        embed(root, name, watch, &mut files)?;
    }
    for package in [
        "sdk/runtime",
        "sdk/examples/minimal",
        "sdk/examples/ai",
        "sdk/examples/action",
        "sdk/examples/background",
        "examples/process-plugin",
    ] {
        if watch {
            check_package(&root.join(package))?;
        }
        embed(root, &format!("{package}/Cargo.toml"), watch, &mut files)?;
        embed(root, &format!("{package}/src"), watch, &mut files)?;
        if package != "sdk/runtime" {
            embed(
                root,
                &format!("{package}/package/manifest.json"),
                watch,
                &mut files,
            )?;
        }
    }
    let mut code = String::from("&[\n");
    for (relative, source) in files {
        code.push_str(&format!(
            "({relative:?}, ::core::include_bytes!({source:?})),\n"
        ));
    }
    code.push(']');
    Ok(code)
}

fn embed(
    root: &Path,
    relative: &str,
    watch: bool,
    files: &mut BTreeMap<String, String>,
) -> io::Result<()> {
    let path = checked(&root.join(relative))?;
    if !path.starts_with(root) {
        return Err(fail(format!("SDK 模板路径越界 · {relative}")));
    }
    if watch {
        rerun(&path)?;
    }
    if path.is_dir() {
        for item in children(&path)? {
            let name = item
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|n| !n.contains(['\\', ':', '\r', '\n']))
                .ok_or_else(|| fail(format!("SDK 模板文件名无效 · {}", item.display())))?;
            if name == "bin" && relative == "examples/process-plugin/src" {
                continue;
            }
            embed(root, &format!("{relative}/{name}"), watch, files)?;
        }
    } else {
        let extension = path.extension().and_then(|s| s.to_str());
        let valid = if matches!(
            relative,
            "crates/ui-lint/driver/reviewer.pub" | "crates/ui-lint/ui.policy"
        ) {
            true
        } else if relative.starts_with("crates/ui-lint/driver/") {
            matches!(extension, Some("rs" | "ps1"))
        } else {
            matches!(extension, Some("rs" | "toml" | "json" | "lock"))
        };
        let source = path.to_str().ok_or_else(|| fail("模板路径不是 UTF-8"))?;
        if !valid || files.insert(relative.into(), source.into()).is_some() {
            return Err(fail(format!(
                "SDK 模板文件类型未登记或路径重复 · {relative}"
            )));
        }
    }
    Ok(())
}
