//! Check exactly the same reviewed content as the independent verifier.
//! Resolve only the embedded inventory, never a candidate's program or script.
use crate::{
    children, fail,
    packages::Kind,
    portable,
    sources::{checked, metadata},
};
use sha2::{Digest, Sha256};
use std::{fs, io, path::Path};

const ENGINE: &[&str] = &[
    ".cargo/config.toml",
    "rust-toolchain.toml",
    "crates/ui-lint/Cargo.toml",
    "crates/ui-lint/build.rs",
    "crates/ui-lint/build",
    "crates/ui-lint/driver",
    "crates/ui-lint/src",
];

fn group<'a>(root: &Path, names: impl IntoIterator<Item = &'a str>) -> io::Result<String> {
    let mut stack = Vec::new();
    for path in names {
        stack.push(checked(&root.join(path))?);
    }
    let mut lines = Vec::new();
    while let Some(path) = stack.pop() {
        if metadata(&path)?.is_dir() {
            stack.extend(children(&path)?);
        } else {
            let relative = path.strip_prefix(root).map_err(io::Error::other)?;
            let name = portable(relative);
            if relative.to_str().is_none() || name.contains(['\n', '\r']) {
                return Err(fail("审批路径无效"));
            }
            let text = fs::read_to_string(&path)?.replace("\r\n", "\n");
            lines.push(format!("{name} {:x}", Sha256::digest(text.as_bytes())));
        }
    }
    // Windows sorts strings ordinally by UTF-16 code unit.
    lines.sort_unstable_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    Ok(format!("{:x}", Sha256::digest(lines.join("\n").as_bytes())))
}

fn inspect(root: &Path, kind: Kind) -> io::Result<()> {
    let inventory: serde_json::Value = serde_json::from_str(include_str!("../build/review.json"))?;
    let approved: Vec<_> = include_str!("../ui.policy").lines().collect();
    let matches = |index: usize, actual: String| {
        if approved.get(index).copied() == Some(actual.as_str()) {
            Ok(())
        } else {
            Err(fail(format!(
                "{}与已审版本不一致",
                ["", "检查器", "共享库", "受保护入口"][index]
            )))
        }
    };
    matches(1, group(root, ENGINE.iter().copied())?)?;
    for (index, scope) in [(2, "ui"), (3, "repository")] {
        if kind == Kind::Template && (index == 3 || !root.join("crates/ui").try_exists()?) {
            continue;
        }
        let paths = inventory[scope]
            .as_array()
            .ok_or_else(|| fail("审批范围无效"))?;
        matches(
            index,
            group(
                root,
                paths.iter().map(|s| s.as_str().expect("embedded path")),
            )?,
        )?;
    }
    Ok(())
}

pub(super) fn verify(root: &Path, kind: Kind) -> io::Result<()> {
    inspect(root, kind).map_err(|err| fail(format!("error[UI019] {err}")))
}
