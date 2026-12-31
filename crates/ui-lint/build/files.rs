use std::{collections::BTreeMap, fs, io, path::Path};

// The installed executable can outlive its source tree. Compare the actual
// policy inputs including helper modules and exception data, independent of
// Git's line-ending conversion and the checkout's absolute path.
pub fn policy(root: &Path) -> io::Result<BTreeMap<String, String>> {
    let mut todo = vec![
        "Cargo.toml".to_owned(),
        "build.rs".into(),
        "src".into(),
        "build".into(),
        "driver".into(),
    ];
    let mut files = BTreeMap::new();
    while let Some(name) = todo.pop() {
        let path = root.join(&name);
        let meta = fs::symlink_metadata(&path)?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return Err(io::Error::other(format!("UI 规则不能是重解析点 · {name}")));
            }
        }
        if meta.is_dir() {
            for entry in fs::read_dir(path)? {
                let child = entry?
                    .file_name()
                    .into_string()
                    .map_err(|_| io::Error::other("UI 规则文件名必须是 UTF-8"))?;
                todo.push(format!("{name}/{child}"));
            }
        } else if !meta.is_file() {
            return Err(io::Error::other(format!("UI 规则必须是普通文件 · {name}")));
        } else if name.ends_with(".rs")
            || name.ends_with(".json")
            || name.ends_with(".ps1")
            || name == "driver/reviewer.pub"
            || name == "Cargo.toml"
        {
            files.insert(name, fs::read_to_string(path)?.replace("\r\n", "\n"));
        }
    }
    Ok(files)
}
