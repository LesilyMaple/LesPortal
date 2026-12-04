use super::{Attachment, Candidate, MAX_FILE_BYTES, atomic_write, invalid, open_input};
use crate::model::{Interpreter, Script, Source};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
};

pub(crate) fn check_filename(name: &str) -> io::Result<()> {
    let base = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_uppercase();
    let reserved = matches!(
        base.as_str(),
        "CON" | "NUL" | "AUX" | "PRN" | "CLOCK$" | "CONOUT$" | "CONIN$"
    ) || ["COM", "LPT"].iter().any(|p| {
        base.strip_prefix(p).is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    });
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.ends_with([' ', '.'])
        || name.encode_utf16().count() > 255
        || name
            .chars()
            .any(|c| c.is_control() || r#"\/:*?"<>|"#.contains(c))
        || reserved
    {
        return Err(invalid("文件名无效，包含路径、系统保留名称或不可用字符。"));
    }
    Ok(())
}

fn script_extension(filename: &str) -> io::Result<String> {
    check_filename(filename)?;
    let ext = Path::new(filename)
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext.is_empty()
        || ext.len() > 20
        || !ext.bytes().all(|b| b.is_ascii_alphanumeric())
        || matches!(
            ext.as_str(),
            "exe"
                | "com"
                | "dll"
                | "sys"
                | "scr"
                | "cpl"
                | "ocx"
                | "msi"
                | "msp"
                | "lnk"
                | "url"
                | "pif"
                | "jar"
                | "class"
                | "zip"
                | "lescripts"
                | "7z"
                | "rar"
                | "cab"
        )
    {
        return Err(invalid(
            "请选择有脚本扩展名的文本文件。可执行程序请使用程序路径引用。",
        ));
    }
    Ok(ext)
}

pub(super) fn encoding(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0xff, 0xfe, 0, 0]) {
        "utf32-le-bom"
    } else if bytes.starts_with(&[0, 0, 0xfe, 0xff]) {
        "utf32-be-bom"
    } else if bytes.starts_with(&[0xff, 0xfe]) {
        "utf16-le-bom"
    } else if bytes.starts_with(&[0xfe, 0xff]) {
        "utf16-be-bom"
    } else if bytes.starts_with(b"\xef\xbb\xbf") {
        "utf8-bom"
    } else if std::str::from_utf8(bytes).is_ok() {
        "utf8-compatible"
    } else {
        "unmarked-bytes"
    }
}

fn text_content(bytes: &[u8]) -> bool {
    let clean = |c: char| !c.is_control() || matches!(c, '\t' | '\n' | '\r' | '\x0c');
    match encoding(bytes) {
        "utf32-le-bom" | "utf32-be-bom" => {
            let le = bytes[0] == 0xff;
            bytes.len().is_multiple_of(4)
                && bytes[4..].chunks_exact(4).all(|b| {
                    let raw = [b[0], b[1], b[2], b[3]];
                    char::from_u32(if le {
                        u32::from_le_bytes(raw)
                    } else {
                        u32::from_be_bytes(raw)
                    })
                    .is_some_and(clean)
                })
        }
        "utf16-le-bom" | "utf16-be-bom" => {
            let le = bytes[0] == 0xff;
            bytes.len().is_multiple_of(2)
                && char::decode_utf16(bytes[2..].chunks_exact(2).map(|b| {
                    if le {
                        u16::from_le_bytes([b[0], b[1]])
                    } else {
                        u16::from_be_bytes([b[0], b[1]])
                    }
                }))
                .all(|c| c.is_ok_and(clean))
        }
        "utf8-bom" => std::str::from_utf8(&bytes[3..]).is_ok_and(|s| s.chars().all(clean)),
        // A batch file may use the OEM/ANSI code page of its author. Preserve
        // those bytes and never guess a code page or silently repair the file.
        _ => bytes
            .iter()
            .all(|b| *b >= 32 || matches!(b, b'\t' | b'\n' | b'\r' | 12)),
    }
}

pub(super) fn validate_attachment(file: &Attachment) -> io::Result<()> {
    script_extension(&file.filename)?;
    if file.bytes.len() > MAX_FILE_BYTES {
        return Err(invalid("单个脚本文件不得超过 16 MiB。"));
    }
    if !text_content(&file.bytes)
        || file.bytes.starts_with(b"\x7fELF")
        || file.bytes.starts_with(b"PK\x03\x04")
    {
        return Err(invalid("主文件包含二进制内容或损坏的带 BOM 文本。"));
    }
    Ok(())
}

fn read_file(file: File, name: String, limit: usize) -> io::Result<Attachment> {
    let size = file.metadata()?.len();
    if size > limit as u64 {
        return Err(invalid("脚本超过单文件 16 MiB 或本批 64 MiB 限额。"));
    }
    let mut bytes = Vec::with_capacity(size as usize);
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(invalid("脚本文件超过读取限额。"));
    }
    let file = Attachment {
        filename: name,
        bytes,
    };
    validate_attachment(&file)?;
    Ok(file)
}

fn load(path: &Path, limit: usize) -> io::Result<Attachment> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| invalid("脚本文件名无效。"))?;
    script_extension(name)?;
    read_file(
        open_input(path)?,
        name.to_owned(),
        limit.min(MAX_FILE_BYTES),
    )
}

pub fn read_attachment(path: &Path) -> io::Result<Attachment> {
    load(path, MAX_FILE_BYTES)
}

pub fn read_script(path: &Path) -> io::Result<Candidate> {
    let mut budget = MAX_FILE_BYTES;
    read_limited(path, &mut budget)
}

pub(super) fn read_limited(path: &Path, remaining: &mut usize) -> io::Result<Candidate> {
    let file = load(path, *remaining)?;
    *remaining -= file.bytes.len();
    let extension = script_extension(&file.filename)?;
    let interpreter = match extension.as_str() {
        "ps1" => Interpreter::WindowsPowerShell,
        "cmd" | "bat" => Interpreter::Cmd,
        "py" | "pyw" => Interpreter::Python,
        "js" | "cjs" | "mjs" => Interpreter::Node,
        "sh" | "bash" => Interpreter::GitBash,
        _ => Interpreter::Custom,
    };
    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("脚本")
        .chars()
        .take(128)
        .collect::<String>();
    let script = Script {
        name,
        source: Source::File,
        path: path.to_string_lossy().into_owned(),
        interpreter,
        ..Default::default()
    };
    Ok(Candidate {
        source_id: None,
        shell_unset: extension == "sh",
        script,
        attachment: Some(file),
    })
}

pub fn native_filename(script: &Script) -> Option<String> {
    let ext = match script.source {
        Source::Program => return None,
        Source::File => {
            return script
                .path
                .rsplit(['\\', '/'])
                .next()
                .filter(|n| script_extension(n).is_ok())
                .map(str::to_owned);
        }
        Source::Inline => match script.interpreter {
            Interpreter::Cmd => "cmd",
            Interpreter::WindowsPowerShell | Interpreter::PowerShell7 => "ps1",
            Interpreter::Python => "py",
            Interpreter::Node => "js",
            Interpreter::GitBash | Interpreter::Wsl => "sh",
            Interpreter::Custom => script
                .profile
                .as_ref()
                .map(|p| p.extension.trim_start_matches('.'))
                .filter(|ext| !ext.is_empty())
                .unwrap_or("txt"),
        },
    };
    let name = script
        .name
        .trim()
        .chars()
        .map(|c| {
            if c.is_control() || r#"\/:*?"<>|"#.contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect::<String>();
    let candidate = format!("{}.{}", name.trim_end_matches([' ', '.']), ext);
    if script_extension(&candidate).is_ok() {
        Some(candidate)
    } else {
        let alternate = format!("脚本.{ext}");
        script_extension(&alternate).ok().map(|_| alternate)
    }
}

pub fn write_native(
    path: &Path,
    script: &Script,
    attachment: Option<&Attachment>,
) -> io::Result<()> {
    script.validate_portable().map_err(invalid)?;
    script_extension(path.file_name().and_then(|s| s.to_str()).unwrap_or(""))?;
    match script.source {
        Source::Program => Err(invalid("程序动作只支持在动作包中保存引用。")),
        Source::Inline => {
            let bytes = crate::runner::inline_file_bytes(script).map_err(|e| invalid(e.message))?;
            if bytes.len() > MAX_FILE_BYTES {
                return Err(invalid("脚本文本超过 16 MiB。"));
            }
            atomic_write(path, |f| f.write_all(&bytes))
        }
        Source::File => {
            let file = attachment.ok_or_else(|| invalid("未读取到原脚本，请重新定位文件。"))?;
            validate_attachment(file)?;
            atomic_write(path, |f| f.write_all(&file.bytes))
        }
    }
}
