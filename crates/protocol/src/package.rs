//! Package entry checks shared by the importer and the offline SDK.
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::PathBuf;

use crate::invalid;

pub const MAX_EXECUTABLE_BYTES: u64 = 128 * 1024 * 1024;

pub fn entry_path(value: &str) -> io::Result<PathBuf> {
    if value.len() > 1024 || value.split(['/', '\\']).count() > 16 {
        return Err(invalid("entrypoint 相对路径超过 1024 字节或 16 层"));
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
            return Err(invalid("entrypoint 必须是包内安全相对路径"));
        }
        result.push(part);
    }
    if !result
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return Err(invalid("entrypoint 必须指向 .exe 文件"));
    }
    Ok(result)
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
