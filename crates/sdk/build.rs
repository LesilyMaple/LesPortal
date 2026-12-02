use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

fn embed(root: &Path, relative: &str, files: &mut Vec<String>) -> io::Result<()> {
    let path = root.join(relative);
    println!("cargo:rerun-if-changed={}", path.display());
    if path.is_dir() {
        for item in fs::read_dir(path)? {
            let item = item?;
            let name = item
                .file_name()
                .into_string()
                .map_err(|_| io::Error::other("source filename is not UTF-8"))?;
            if name == "bin" && relative == "examples/process-plugin/src" {
                continue;
            }
            embed(root, &format!("{relative}/{name}"), files)?;
        }
    } else {
        let path = path.canonicalize()?;
        files.push(format!(
            "({relative:?}, include_bytes!({:?})),",
            path.to_string_lossy()
        ));
    }
    Ok(())
}
fn main() -> io::Result<()> {
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let mut files = Vec::new();
    for name in [
        "Cargo.lock",
        "rust-toolchain.toml",
        "crates/protocol/Cargo.toml",
        "crates/protocol/src",
        "crates/ui",
        "sdk/runtime/Cargo.toml",
        "sdk/runtime/src",
        "sdk/examples/ai/Cargo.toml",
        "sdk/examples/ai/src",
        "sdk/examples/ai/package/manifest.json",
        "sdk/examples/action/Cargo.toml",
        "sdk/examples/action/src",
        "sdk/examples/action/package/manifest.json",
        "sdk/examples/background/Cargo.toml",
        "sdk/examples/background/src",
        "sdk/examples/background/package/manifest.json",
        "examples/process-plugin/src",
        "examples/process-plugin/Cargo.toml",
        "examples/process-plugin/package/manifest.json",
    ] {
        embed(&root, name, &mut files)?;
    }
    // Assets are explicitly scoped to template sources. Build output is kept outside these folders.
    files.sort();
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("template_files.rs");
    fs::write(out, format!("&[\n{}\n]", files.join("\n")))
}
