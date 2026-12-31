//! File inventory shared by workspace, SDK and single-package checks.
use super::{Report, children, fail, portable, rerun, rules};
use proc_macro2::{Delimiter, LineColumn, TokenStream, TokenTree};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};
use syn::{Expr, Item};

pub(super) type Files = BTreeSet<PathBuf>;

pub(super) fn metadata(path: &Path) -> io::Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path).map_err(|e| fail(format!("{} · {e}", path.display())))?;
    #[cfg(windows)]
    let reparse = {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT includes junctions.
    };
    #[cfg(not(windows))]
    let reparse = false;
    if reparse || meta.file_type().is_symlink() {
        return Err(fail(format!(
            "源码检查不跟随符号链接或重解析点 · {}",
            path.display()
        )));
    }
    if !meta.is_file() && !meta.is_dir() {
        return Err(fail(format!("非常规源码路径 · {}", path.display())));
    }
    Ok(meta)
}

/// Check each component before resolving '..' or following a Windows junction.
pub(super) fn checked(path: &Path) -> io::Result<PathBuf> {
    for parent in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if !parent.as_os_str().is_empty() {
            metadata(parent)?;
        }
    }
    path.canonicalize()
        .map_err(|e| fail(format!("{} · {e}", path.display())))
}

pub(super) fn inventory(
    root: &Path,
    packages: &Files,
    watch: bool,
) -> io::Result<BTreeMap<PathBuf, Files>> {
    let mut files: BTreeMap<_, _> = packages.iter().map(|p| (p.clone(), Files::new())).collect();
    let mut pending = vec![(root.to_owned(), None)];
    while let Some((dir, parent)) = pending.pop() {
        let owner = packages.get(&dir).or(parent);
        for item in children(&dir)? {
            let name = item
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| fail(format!("源码文件名不是 UTF-8 · {}", item.display())))?;
            // wheel/target is a Rust module. Only Cargo output at a workspace or
            // package root is excluded, and no explicit target may point there.
            if (dir == root || packages.contains(&dir)) && matches!(name, "target" | ".git") {
                continue;
            }
            let meta = metadata(&item)?;
            if watch
                && dir == root
                && (meta.is_dir() || name == "Cargo.toml" || name.ends_with(".rs"))
            {
                rerun(&item)?;
            }
            if meta.is_dir() {
                if name.eq_ignore_ascii_case(".cargo") && dir != root {
                    super::packages::nested_cargo_config(&item, watch)?;
                }
                if owner.is_none() && name == "src" && !packages.contains(&item) {
                    return Err(fail(format!(
                        "源码目录未纳入工作区 UI 检查 · {}",
                        item.display()
                    )));
                }
                pending.push((item, owner));
            } else if name.eq_ignore_ascii_case("Cargo.toml") {
                if dir != root && !packages.contains(&dir) {
                    return Err(fail(format!("未登记的本地 Cargo 包 · {}", dir.display())));
                }
            } else if item
                .extension()
                .is_some_and(|v| v.eq_ignore_ascii_case("rs"))
            {
                let Some(dir) = owner else {
                    return Err(fail(format!(
                        "工作区有未登记的 Rust 源码 · {}",
                        item.display()
                    )));
                };
                files.get_mut(dir).unwrap().insert(item);
            }
        }
    }
    Ok(files)
}

// Permit only the actual generated item, never an identical spelling inside
// another module, a function, a macro transcriber or a second include! call.
fn generated_include(ast: &syn::File, role: Role, file: &str) -> io::Result<Option<LineColumn>> {
    let Some((_, name)) = role.includes().iter().find(|(source, _)| *source == file) else {
        return Ok(None);
    };
    let expected = format!(r#"::core::concat!(::core::env!("OUT_DIR"), "/{name}")"#)
        .parse::<TokenStream>()
        .unwrap()
        .to_string();
    let found = ast.items.iter().find_map(|item| {
        let mac = match (role, item) {
            (Role::Shared, Item::Macro(m)) if m.attrs.is_empty() => &m.mac,
            (Role::Sdk, Item::Const(c)) if c.ident == "FILES" && c.attrs.is_empty() => {
                let Expr::Macro(m) = c.expr.as_ref() else {
                    return None;
                };
                &m.mac
            }
            _ => return None,
        };
        let path = &mac.path;
        (path.leading_colon.is_some()
            && path.segments.len() == 2
            && path.segments[0].ident == "core"
            && path.segments[1].ident == "include"
            && mac.tokens.to_string() == expected)
            .then(|| path.segments[1].ident.span().start())
    });
    found
        .map(Some)
        .ok_or_else(|| fail(format!("{file} · 缺少预定的生成文件入口 {name}")))
}

#[derive(Clone, Copy, Default)]
struct ReferenceScope {
    generated: Option<LineColumn>,
    attribute: bool,
    nested: bool,
    macro_input: bool,
}

/// Validate actual source references against the inventory, including those in
/// cfg_attr, inactive branches, macro arguments and macro_rules bodies.
fn references(
    file: &Path,
    files: &Files,
    stream: TokenStream,
    scope: ReferenceScope,
) -> io::Result<()> {
    let tokens: Vec<_> = stream.into_iter().collect();
    let punct = |index: usize, ch: char| matches!(tokens.get(index), Some(TokenTree::Punct(p)) if p.as_char() == ch);
    for (i, token) in tokens.iter().enumerate() {
        if let TokenTree::Group(group) = token {
            let attr = group.delimiter() == Delimiter::Bracket
                && i > 0
                && (punct(i - 1, '#') || i > 1 && punct(i - 2, '#') && punct(i - 1, '!'));
            let inner = ReferenceScope {
                attribute: scope.attribute || attr,
                nested: scope.nested || group.delimiter() == Delimiter::Brace,
                macro_input: scope.macro_input
                    || i > 0 && punct(i - 1, '!')
                    || i >= 3
                        && punct(i - 2, '!')
                        && matches!(&tokens[i - 3], TokenTree::Ident(id) if id == "macro_rules"),
                ..scope
            };
            references(file, files, group.stream(), inner)?;
            continue;
        }
        let TokenTree::Ident(ident) = token else {
            continue;
        };
        let invalid = || {
            fail(format!(
                "{}:{} · 只能引用同一 UI 检查范围内的 .rs 文件，禁止动态或越界路径",
                file.display(),
                ident.span().start().line
            ))
        };
        let word = ident.to_string();
        let word = word.trim_start_matches("r#");
        // A transcriber can turn a bare identifier into a macro invocation,
        // an attribute name or an external module after this source scan.
        if scope.macro_input && word == "include"
            || scope.attribute
                && i > 0
                && punct(i - 1, '$')
                && (i == 1 || punct(i + 1, '=') || punct(i - 2, ','))
            || word == "mod" && punct(i + 1, '$')
            || word == "as"
                && i >= 3
                && matches!(&tokens[i - 3], TokenTree::Ident(id) if id == "extern")
                && matches!(tokens.get(i + 1), Some(TokenTree::Ident(id)) if id == "core")
        {
            return Err(invalid());
        }
        // A custom crate root beside Cargo.toml could otherwise import the
        // excluded target/mod.rs implicitly with no path attribute at all.
        if word == "mod"
            && matches!(tokens.get(i + 1), Some(TokenTree::Ident(name))
                if name.to_string().trim_start_matches("r#").eq_ignore_ascii_case("target"))
        {
            let module = file.parent().unwrap().join("target");
            if module.try_exists()? && !files.iter().any(|f| f.starts_with(&module)) {
                return Err(invalid());
            }
        }
        let target = if scope.attribute && word == "path" && punct(i + 1, '=') {
            // Rust resolves #[path] inside inline modules against a different
            // base. Validating the same spelling beside this file is unsound.
            if scope.nested || scope.macro_input {
                return Err(fail(format!(
                    "{}:{} · 请在文件顶层声明 #[path]，嵌套模块使用常规 mod 引用",
                    file.display(),
                    ident.span().start().line
                )));
            }
            let Some(TokenTree::Literal(value)) = tokens.get(i + 2) else {
                return Err(invalid());
            };
            syn::parse_str::<syn::LitStr>(&value.to_string())
                .map_err(|_| invalid())?
                .value()
        } else if word == "include" && punct(i + 1, '!') {
            let Some(TokenTree::Group(args)) = tokens.get(i + 2) else {
                return Err(invalid());
            };
            if scope.generated == Some(ident.span().start()) {
                continue;
            }
            syn::parse2::<syn::LitStr>(args.stream())
                .map_err(|_| invalid())?
                .value()
        } else if word == "include"
            && matches!(tokens.get(i+1), Some(TokenTree::Ident(next)) if next == "as")
        {
            return Err(invalid());
        } else {
            continue;
        };
        let source = checked(&file.parent().unwrap().join(&target))
            .map_err(|e| fail(format!("{} · {e}", invalid())))?;
        if !files.contains(&source) {
            return Err(fail(format!("{} · {}", invalid(), target)));
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Role {
    Consumer,
    Sdk,
    Shared,
}

impl Role {
    fn includes(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Sdk => &[("crates/sdk/src/scaffold.rs", "template_files.rs")],
            Self::Shared => &[
                ("crates/ui/src/lib.rs", "strings.rs"),
                ("crates/ui/src/design/tokens.rs", "theme_tokens.rs"),
                ("crates/ui/src/design/runtime/contract.rs", "runtime.rs"),
            ],
            Self::Consumer => &[],
        }
    }

    // The complete build script is fixed. No additional items or statements
    // may replace an already verified output before rustc consumes it.
    fn check_generator(self, root: &Path, files: &Files) -> io::Result<()> {
        let package = match self {
            Self::Shared => "ui",
            Self::Sdk => "sdk",
            Self::Consumer => return Ok(()),
        };
        for (name, _) in self.includes() {
            if !files.contains(&root.join(name)) {
                return Err(fail(format!("缺少生成文件的引入位置 · {name}")));
            }
        }
        let path = root.join(format!("crates/{package}/build.rs"));
        let expected = format!(
            "fn main() -> std::io::Result<()> {{
            ::lesportal_ui_lint::build()?;
            ::lesportal_ui_lint::generated::{package}()
        }}"
        );
        if !files.contains(&path)
            || fs::read_to_string(&path)?
                .parse::<TokenStream>()
                .map(|ts| ts.to_string())
                .ok()
                != Some(expected.parse::<TokenStream>().unwrap().to_string())
        {
            return Err(fail(format!(
                "{} · 构建脚本必须只调用 UI 检查和登记的生成器 · {expected}",
                path.display()
            )));
        }
        super::generated::check_inputs(&format!("lesportal-{package}"), root)
    }
}

pub(super) fn scan(report: &mut Report, root: &Path, files: &Files, role: Role) -> io::Result<()> {
    role.check_generator(root, files)?;
    let mut catalog = rules::Catalog::default();
    let mut ordered: Vec<_> = files.iter().collect();
    if role == Role::Shared {
        // Collect definitions from the same parsed sources as the renderers.
        ordered.sort_by_key(|p| !rules::token_module(&portable(p.strip_prefix(root).unwrap())));
    }
    for file in ordered {
        let name = portable(file.strip_prefix(root).map_err(io::Error::other)?);
        let text = fs::read_to_string(file).map_err(|e| fail(format!("{name} · {e}")))?;
        match syn::parse_file(&text) {
            Ok(ast) => {
                let scope = ReferenceScope {
                    generated: generated_include(&ast, role, &name)?,
                    ..ReferenceScope::default()
                };
                let rust = text.trim_start_matches('\u{feff}');
                let rust = ast
                    .shebang
                    .as_deref()
                    .and_then(|s| rust.strip_prefix(s))
                    .unwrap_or(rust);
                let tokens = rust.parse().map_err(|e| fail(format!("{name} · {e}")))?;
                references(file, files, tokens, scope)?;
                if role == Role::Shared && rules::token_module(&name) {
                    catalog.collect(&ast.items);
                }
                rules::check(report, &name, &ast, role == Role::Shared, &catalog);
            }
            Err(e) => report.errors.push(format!(
                "{name}:{} · Rust 源码无法解析 · {e}",
                e.span().start().line
            )),
        }
    }
    Ok(())
}
