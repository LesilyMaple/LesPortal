//! Used both while building the checker and by the generated-source verifier.
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Path, PathBuf},
};

pub type Outputs = BTreeMap<&'static str, String>;

pub fn directory() -> io::Result<PathBuf> {
    env::var_os("OUT_DIR")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("缺少 Cargo OUT_DIR"))
}

// Serialize strings as Rust literals. Neither the names nor the contents of
// policy inputs can become Rust expressions.
pub fn snapshot(files: BTreeMap<String, String>) -> Outputs {
    let pairs: Vec<_> = files.into_iter().collect();
    Outputs::from([("policy.rs", format!("&{pairs:?}"))])
}

fn regular(path: &Path) -> io::Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    let reparse = {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    };
    #[cfg(not(windows))]
    let reparse = false;
    if reparse || meta.file_type().is_symlink() || !(meta.is_file() || meta.is_dir()) {
        return Err(io::Error::other(format!(
            "UI 生成目录不接受链接或特殊路径 · {}",
            path.display()
        )));
    }
    Ok(meta)
}

pub fn write(out: &Path, expected: &Outputs) -> io::Result<()> {
    check_directory(out)?;
    for (name, source) in expected {
        let path = out.join(name);
        match regular(&path) {
            Ok(_) if fs::read(&path)? == source.as_bytes() => continue,
            Ok(_) => fs::remove_file(&path)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        use std::io::Write;
        fs::File::create_new(&path)?.write_all(source.as_bytes())?;
    }
    Ok(())
}

fn check_directory(out: &Path) -> io::Result<()> {
    for part in out.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if !part.as_os_str().is_empty() && !regular(part)?.is_dir() {
            return Err(io::Error::other(format!(
                "UI014 · 生成路径不是目录 · {}",
                part.display()
            )));
        }
    }
    Ok(())
}

// Cargo may reuse OUT_DIR without running the generator again. Bind rustc to
// the canonical bytes already checked here, even if those files change later.
pub fn publish(out: &Path, expected: &Outputs) -> io::Result<()> {
    verify(out, expected)?;
    let fingerprints = expected
        .iter()
        .map(|(name, source)| format!("{name}:{:x}", Sha256::digest(source.as_bytes())))
        .collect::<Vec<_>>()
        .join(",");
    println!("cargo:rustc-env=LESPORTAL_UI_GENERATED={fingerprints}");
    Ok(())
}

// Compare every byte, including attributes, macro arms, include paths and
// trailing tokens. Rust's include! accepts any extension, so the inventory
// must cover all files even when Cargo reuses an existing output directory.
pub fn verify(out: &Path, expected: &Outputs) -> io::Result<()> {
    check_directory(out)?;
    let mut pending = vec![out.to_owned()];
    let mut found = 0;
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir)? {
            let path = entry?.path();
            if regular(&path)?.is_dir() {
                pending.push(path);
                continue;
            }
            let name = path.strip_prefix(out).ok().and_then(Path::to_str);
            let Some(source) = name.and_then(|s| expected.get(s)) else {
                return Err(io::Error::other(format!(
                    "UI014 · 未登记的生成文件 · {}",
                    path.display()
                )));
            };
            if fs::read(&path)? != source.as_bytes() {
                return Err(io::Error::other(format!(
                    "Rust 生成内容与登记的结构或输入不符 · {}",
                    path.display()
                )));
            }
            found += 1;
        }
    }
    if found != expected.len() {
        return Err(io::Error::other(format!(
            "缺少 Rust 生成文件 · {} · 预期 {:?}",
            out.display(),
            expected.keys()
        )));
    }
    Ok(())
}
