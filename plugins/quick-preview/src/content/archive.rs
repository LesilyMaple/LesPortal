//! Read the directory of one local archive, with no extraction or member access.
//! Names remain display strings, never paths passed to the filesystem or shell.
mod rar;
mod seven;
mod zip;

use super::{Line, LineStyle, Result, Text, TextKind};
use std::{fmt::Write, fs::File};

const MAX_ENTRIES: usize = 10_000;
const MAX_NAMES: usize = 2 * 1024 * 1024;

pub(super) enum Kind {
    Zip,
    Seven,
    Rar,
}

struct Entry {
    path: String,
    directory: bool,
    size: Option<u64>,
    encrypted: bool,
}

#[derive(Default)]
struct Listing {
    entries: Vec<Entry>,
    bytes: usize,
}

impl Listing {
    fn push(
        &mut self,
        name: &str,
        directory: bool,
        size: Option<u64>,
        encrypted: bool,
    ) -> Result<()> {
        if self.entries.len() >= MAX_ENTRIES || name.len() > 16 * 1024 {
            return Err("archive-limit");
        }
        // Prevent names from injecting new rows, columns or bidi overrides.
        let mut path = String::with_capacity(name.len());
        for c in name.chars() {
            path.push(match c {
                '\\' => '/',
                '\u{061c}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}' => '\u{fffd}',
                c if c.is_control() => '\u{fffd}',
                _ => c,
            });
        }
        if path.trim_end_matches('/').is_empty() {
            return Err("archive");
        }
        self.bytes += path.len();
        if self.bytes > MAX_NAMES {
            return Err("archive-limit");
        }
        self.entries.push(Entry {
            path,
            directory,
            size,
            encrypted,
        });
        Ok(())
    }

    fn display(mut self, format: &str) -> Text {
        self.entries.sort_by(|a, b| a.path.cmp(&b.path));
        let mut files = 0;
        let mut total = Some(0_u64);
        let mut source = String::new();
        let mut rows = vec![vec![
            "类型".into(),
            "名称".into(),
            "所在目录".into(),
            "原始大小".into(),
        ]];
        for entry in &self.entries {
            let path = entry.path.trim_end_matches('/');
            let (folder, name) = path.rsplit_once('/').unwrap_or(("根目录", path));
            let (kind, size) = if entry.directory {
                ("文件夹", "—".into())
            } else {
                files += 1;
                total = total
                    .zip(entry.size)
                    .and_then(|(sum, size)| sum.checked_add(size));
                let label = if entry.encrypted {
                    "加密文件"
                } else {
                    "文件"
                };
                (
                    label,
                    entry
                        .size
                        .map(super::size_label)
                        .unwrap_or_else(|| "未知".into()),
                )
            };
            let _ = writeln!(source, "{}\t{kind}\t{size}", entry.path);
            rows.push(vec![kind.into(), name.into(), folder.into(), size]);
        }
        let mut label = format!("{format} · {files} 个文件");
        let folders = self.entries.len() - files;
        if folders > 0 {
            let _ = write!(label, " · {folders} 个文件夹");
        }
        if files > 0
            && let Some(bytes) = total
        {
            let _ = write!(label, " · 原始大小 {}", super::size_label(bytes));
        }
        let line = if self.entries.is_empty() {
            source = "压缩包为空。".into();
            Line {
                text: source.clone(),
                style: LineStyle::Normal,
            }
        } else {
            Line {
                text: String::new(),
                style: LineStyle::Grid(rows),
            }
        };
        Text {
            source,
            label,
            kind: TextKind::Archive,
            page: 0,
            pages: 1,
            lines: vec![line],
            tokens: Vec::new(),
        }
    }
}

pub(super) fn read(mut file: File, len: u64, kind: Kind) -> Result<Text> {
    let mut list = Listing::default();
    type Parser = fn(&mut File, u64, &mut Listing) -> Result<()>;
    let (label, parse): (&str, Parser) = match kind {
        Kind::Zip => ("ZIP", zip::read),
        Kind::Seven => ("7Z", seven::read),
        Kind::Rar => ("RAR", rar::read),
    };
    parse(&mut file, len, &mut list)?;
    Ok(list.display(label))
}
