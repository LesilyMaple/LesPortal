//! A standalone window template ships the reviewed UI implementation as a
//! dependency. Introducing a new token or rewriting a theme in that copy must
//! not give plugin code the privileges of the upstream design system.
use crate::{
    children, fail, packages, portable, rerun,
    sources::{checked, metadata},
};
use sha2::{Digest, Sha256};
use std::{fs, io, path::Path};

pub const BASELINE: &str = ".cargo/lesportal-ui.sha256";

fn add(hash: &mut Sha256, name: &str, content: &[u8]) -> io::Result<()> {
    let text = std::str::from_utf8(content)
        .map_err(io::Error::other)?
        .replace("\r\n", "\n");
    for field in [name, text.as_str()] {
        hash.update((field.len() as u64).to_le_bytes());
        hash.update(field.as_bytes());
    }
    Ok(())
}

/// The SDK calculates the expected identity from its embedded template,
/// independent of any editable files in the plugin project.
pub fn embedded(files: &[(&str, &[u8])]) -> io::Result<String> {
    let mut hash = Sha256::new();
    for &(name, data) in files
        .iter()
        .filter(|(name, _)| name.starts_with("crates/ui/"))
    {
        add(&mut hash, name, data)?;
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn digest(root: &Path) -> io::Result<String> {
    let mut stack = vec![checked(&root.join("crates/ui"))?];
    let mut files = Vec::new();
    while let Some(path) = stack.pop() {
        if metadata(&path)?.is_dir() {
            for item in children(&path)? {
                if item == root.join("crates/ui/target") {
                    continue;
                }
                stack.push(item);
            }
        } else {
            let name = path.strip_prefix(root).map_err(io::Error::other)?;
            if name.to_str().is_none() {
                return Err(fail("共享 UI 路径不是 UTF-8"));
            }
            files.push((portable(name), path));
        }
    }
    files.sort();
    let mut hash = Sha256::new();
    for (name, path) in files {
        add(&mut hash, &name, &fs::read(path)?)?
    }
    Ok(format!("{:x}", hash.finalize()))
}

pub(super) fn check(root: &Path, watch: bool, expected: Option<&str>) -> io::Result<()> {
    let marker = root.join(BASELINE);
    if !root.join("crates/ui").try_exists()? && !marker.try_exists()? {
        return Ok(());
    }
    if watch {
        rerun(&marker)?
    }
    let actual = digest(root)?;
    if !marker.try_exists()?
        || expected.is_some_and(|hash| hash != actual)
        || fs::read_to_string(checked(&marker)?)?.trim() != actual
    {
        return Err(fail(
            "error[UI015] 窗口模板的共享组件、令牌或主题与 SDK 不匹配，请从同版模板恢复 crates/ui 和 .cargo/lesportal-ui.sha256，将业务代码放在 plugin 中",
        ));
    }
    Ok(())
}

pub fn verify_sdk(dir: &Path, files: &[(&str, &[u8])]) -> io::Result<()> {
    if let Some((root, kind)) = packages::locate(&checked(dir)?)? {
        let expected = embedded(files)?;
        match kind {
            packages::Kind::Template => check(&root, false, Some(&expected))?,
            packages::Kind::Repository if digest(&root)? != expected => {
                return Err(fail(
                    "error[UI015] 共享 UI 与 SDK 内置版本不一致，请使用当前源码构建 SDK",
                ));
            }
            _ => {}
        }
    }
    Ok(())
}
