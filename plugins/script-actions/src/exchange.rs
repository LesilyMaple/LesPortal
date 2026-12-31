//! Offline action exchange. A package is parsed into inert data before the
//! caller previews it or makes any changes to its library.
mod archive;
mod format;
mod native;

use crate::model::Script;
use lesportal_protocol::MAX_SCRIPT_ITEMS;
use lesportal_ui::{MAX_ICON_BYTES, ScriptIcon};
use std::os::windows::fs::OpenOptionsExt;
use std::{
    collections::HashSet,
    fs::{File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

pub(crate) use crate::filenames::check_filename;
pub use format::{read_package, write_package};
pub use native::{read_attachment, read_script, write_native};

pub const MAX_FILE_BYTES: usize = 16 * 1024 * 1024;
const MAX_MANIFEST_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_TOTAL_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Attachment {
    pub filename: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub source_id: Option<String>,
    pub icon: Option<ScriptIcon>,
    pub shell_unset: bool,
    pub script: Script,
    pub attachment: Option<Attachment>,
}

#[derive(Clone, Debug)]
pub struct ExportItem {
    pub source_id: String,
    pub icon: Option<ScriptIcon>,
    pub shell_unset: bool,
    pub script: Script,
    pub attachment: Option<Attachment>,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn open_input(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid("请选择单个常规文件。"));
    }
    Ok(file)
}

fn atomic_write(path: &Path, write: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<()> {
    let filename = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| invalid("保存文件名无效。"))?;
    check_filename(filename)?;
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut file = NamedTempFile::new_in(dir)?;
    write(file.as_file_mut())?;
    file.as_file_mut().flush()?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}

pub fn read_sources(paths: &[PathBuf]) -> io::Result<Vec<Candidate>> {
    if paths.is_empty() || paths.len() > MAX_SCRIPT_ITEMS {
        return Err(invalid(format!("请选择 1 至 {MAX_SCRIPT_ITEMS} 个文件。")));
    }
    if let [path] = paths {
        return if path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("lescripts"))
        {
            read_package(path)
        } else {
            read_script(path).map(|c| vec![c])
        };
    }
    let mut remaining = MAX_TOTAL_BYTES;
    let mut candidates = Vec::new();
    let mut ids = HashSet::new();
    for path in paths {
        let input = if path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("lescripts"))
        {
            format::read_limited(path, &mut remaining, MAX_SCRIPT_ITEMS - candidates.len())
        } else if candidates.len() >= MAX_SCRIPT_ITEMS {
            Err(invalid("所选文件的动作总数超过上限。"))
        } else {
            native::read_limited(path, &mut remaining).map(|c| vec![c])
        };
        let input = input.map_err(|e| {
            if e.raw_os_error().is_some() {
                e
            } else {
                io::Error::new(e.kind(), format!("{}：{e}", path.display()))
            }
        })?;
        for candidate in input {
            if let Some(id) = &candidate.source_id
                && !ids.insert(id.clone())
            {
                return Err(invalid("所选动作包包含重复来源 ID，请分开导入。"));
            }
            candidates.push(candidate);
        }
    }
    Ok(candidates)
}
