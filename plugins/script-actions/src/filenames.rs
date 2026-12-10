//! Script filename validation and suggestions shared by file pickers and the exchange writer.
use crate::model::{Interpreter, Script, Source};
use std::{io, path::Path};
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub fn check_filename(name: &str) -> io::Result<()> {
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

pub fn script_extension(filename: &str) -> io::Result<String> {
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

pub fn native_filename(script: &Script) -> Option<String> {
    let ext = match script.source {
        Source::Program | Source::Shortcut => return None,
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
