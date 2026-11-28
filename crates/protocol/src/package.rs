//! Package file checks shared by the importer and the offline SDK.
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::invalid;

pub const MAX_EXECUTABLE_BYTES: u64 = 128 * 1024 * 1024;
pub const MAX_RESOURCE_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_TOTAL_RESOURCE_BYTES: u64 = 1024 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PackageFile {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

impl PackageFile {
    pub fn verify_copy(&self, input: impl Read, mut output: impl Write) -> io::Result<()> {
        let mut reader = input.take(self.size + 1);
        let mut digest = Sha256::new();
        let mut buf = [0; 64 * 1024];
        let mut total = 0;
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > self.size {
                break;
            }
            digest.update(&buf[..n]);
            output.write_all(&buf[..n])?;
        }
        if total != self.size
            || !self
                .sha256
                .eq_ignore_ascii_case(&format!("{:x}", digest.finalize()))
        {
            return Err(invalid(format!("资源大小或 SHA-256 不匹配：{}", self.path)));
        }
        Ok(())
    }
}

pub fn package_path(value: &str) -> io::Result<PathBuf> {
    if value.len() > 1024 || value.split(['/', '\\']).count() > 16 {
        return Err(invalid("包路径超过 1024 字节或 16 层"));
    }
    let mut result = PathBuf::new();
    for part in value.split(['/', '\\']) {
        let stem = part
            .split('.')
            .next()
            .unwrap_or("")
            .trim_end()
            .to_ascii_uppercase();
        let reserved_port = ["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(*prefix).is_some_and(|suffix| {
                matches!(
                    suffix,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        });
        if part.is_empty()
            || part.ends_with([' ', '.'])
            || part
                .chars()
                .any(|c| c.is_control() || "<>:\"|?*".contains(c))
            || matches!(
                stem.as_str(),
                "NUL" | "CON" | "PRN" | "AUX" | "CONIN$" | "CONOUT$"
            )
            || reserved_port
        {
            return Err(invalid("文件必须使用包内安全相对路径"));
        }
        result.push(part);
    }
    Ok(result)
}

pub fn entry_path(value: &str) -> io::Result<PathBuf> {
    let result = package_path(value)?;
    if !result
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return Err(invalid("entrypoint 必须指向 .exe 文件"));
    }
    Ok(result)
}

pub(crate) fn validate_package_files(entrypoint: &str, files: &[PackageFile]) -> io::Result<()> {
    let entry = entry_path(entrypoint)?;
    if files.len() > 254 {
        return Err(invalid("包资源超过 254 项"));
    }
    // Detect duplicate files, paths used as both a file and a directory,
    // and inconsistent case in shared Windows directory components.
    let mut names = BTreeMap::<String, (String, bool)>::new();
    let mut add = |path: &Path| -> io::Result<()> {
        let mut prefix = PathBuf::new();
        for part in path {
            prefix.push(part);
            let original = prefix.to_string_lossy().into_owned();
            let key = original.to_lowercase();
            let is_dir = prefix != path;
            if let Some((known, directory)) = names.get(&key) {
                if !is_dir || !directory || known != &original {
                    return Err(invalid(format!("包路径重复或冲突：{original}")));
                }
            } else {
                names.insert(key, (original, is_dir));
            }
        }
        Ok(())
    };
    add(Path::new("manifest.json"))?;
    add(&entry)?;
    let mut total = 0;
    for resource in files {
        if resource.size > MAX_RESOURCE_BYTES
            || resource.sha256.len() != 64
            || !resource.sha256.bytes().all(|v| v.is_ascii_hexdigit())
        {
            return Err(invalid(format!(
                "资源大小或 SHA-256 声明无效：{}",
                resource.path
            )));
        }
        total += resource.size;
        let path = package_path(&resource.path)?;
        if path
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("manifest.json"))
        {
            return Err(invalid("包中只能有一份 manifest.json"));
        }
        add(&path)?;
    }
    if total > MAX_TOTAL_RESOURCE_BYTES {
        return Err(invalid("包资源总量超过 1 GiB"));
    }
    Ok(())
}

pub fn validate_pe(file: &mut File) -> io::Result<()> {
    let mut dos = [0u8; 64];
    file.read_exact(&mut dos)?;
    if &dos[..2] != b"MZ" {
        return Err(invalid("entrypoint 缺少 Windows PE 文件头"));
    }
    let offset = u32::from_le_bytes([dos[60], dos[61], dos[62], dos[63]]);
    file.seek(SeekFrom::Start(u64::from(offset)))?;
    let mut pe = [0u8; 26];
    file.read_exact(&mut pe)?;
    let flags = u16::from_le_bytes([pe[22], pe[23]]);
    if &pe[..4] != b"PE\0\0"
        || u16::from_le_bytes([pe[4], pe[5]]) != 0x8664
        || u16::from_le_bytes([pe[24], pe[25]]) != 0x20b
        || flags & 0x0002 == 0
        || flags & 0x2000 != 0
    {
        return Err(invalid("entrypoint 必须是 Windows x64 可执行程序"));
    }
    file.rewind()?;
    Ok(())
}
