//! Labels are pure projections of a scan. Keep the full path for selection,
//! tooltips, confirmation and actions; never dereference it during a render.
use crate::scan::{Kind, Lock};
use gpui_kit::{AnyElement, App, assets::IconName, component::ActiveTheme, div, prelude::*, px};
use lesportal_ui::{
    design::{self, ResourceIcon},
    kit_icon,
};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Art {
    Folder,
    Video,
    Explorer,
    Terminal,
    Program,
    File,
    Files,
    Image,
    Audio,
    Spreadsheet,
    Archive,
    Text,
    Code,
}

impl Art {
    pub(crate) fn for_lock(lock: &Lock) -> Self {
        match lock.kind {
            Kind::Directory => Self::Folder,
            Kind::Module => Self::Code,
            Kind::File => Self::for_path(&lock.path),
        }
    }

    pub(crate) fn for_path(path: &Path) -> Self {
        let ext = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default();
        match ext.to_ascii_lowercase().as_str() {
            "jpg" | "jpeg" | "png" | "gif" | "svg" | "bmp" | "webp" => Self::Image,
            "mp4" | "mov" | "mkv" | "avi" | "webm" | "m4v" | "wmv" | "flv" | "mpeg" | "mpg"
            | "m2ts" => Self::Video,
            "mp3" | "wav" | "flac" | "aac" | "m4a" => Self::Audio,
            "csv" | "xls" | "xlsx" => Self::Spreadsheet,
            "zip" | "7z" | "rar" | "tar" | "gz" => Self::Archive,
            "md" | "pdf" | "txt" | "doc" | "docx" | "pptx" | "log" => Self::Text,
            "js" | "py" | "rs" | "cpp" | "html" | "json" | "xml" | "css" | "dll" => Self::Code,
            "exe" => Self::Program,
            _ => Self::File,
        }
    }

    pub(crate) fn process(lock: &Lock) -> Self {
        match lock.name.to_ascii_lowercase().as_str() {
            "explorer.exe" => Self::Explorer,
            "powershell.exe"
            | "pwsh.exe"
            | "cmd.exe"
            | "windowsterminal.exe"
            | "conhost.exe"
            | "openconsole.exe"
            | "wsl.exe" => Self::Terminal,
            _ => Self::Program,
        }
    }
}

pub(crate) fn art(kind: Art, size: f32, cx: &App) -> AnyElement {
    let glyph = |image: ResourceIcon| {
        div()
            .size(px(size))
            .flex_none()
            .child(image.render())
            .into_any_element()
    };
    let icon = match kind {
        Art::Folder => return glyph(ResourceIcon::Folder),
        Art::Video => return glyph(ResourceIcon::Video),
        Art::Explorer => return glyph(ResourceIcon::Explorer),
        Art::Terminal => return glyph(ResourceIcon::Terminal),
        Art::Program => IconName::AppWindow,
        Art::File => IconName::File,
        Art::Files => IconName::Files,
        Art::Image => IconName::FileImage,
        Art::Audio => IconName::FileMusic,
        Art::Spreadsheet => IconName::FileSpreadsheet,
        Art::Archive => IconName::FileArchive,
        Art::Text => IconName::FileText,
        Art::Code => IconName::FileCode,
    };
    let token = if size >= f32::from(design::HEADER_ICON_SIZE.pixels()) {
        design::HEADER_ICON_SIZE
    } else if size >= f32::from(design::ACTION_ICON_SIZE.pixels()) {
        design::ACTION_ICON_SIZE
    } else {
        design::DISCLOSURE_ICON_SIZE
    };
    design::sized_icon(kit_icon(icon), token)
        .text_color(cx.theme().muted_foreground)
        .flex_shrink_0()
        .into_any_element()
}

pub(crate) fn size_label(lock: &Lock) -> Option<String> {
    if lock.kind == Kind::Directory {
        return None;
    }
    let bytes = lock.size?;
    if bytes < 1024 {
        return Some(format!("{bytes} B"));
    }
    let mut value = bytes as f64;
    for unit in ["KB", "MB", "GB", "TB", "PB", "EB"] {
        value /= 1024.;
        if value < 1024. {
            return Some(if matches!(unit, "KB" | "MB") {
                format!("{value:.1} {unit}")
            } else {
                format!("{value:.2} {unit}")
            });
        }
    }
    None
}

// A conservative length budget for labels, not a replacement for layout.
fn width(s: &str) -> usize {
    s.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()
}

fn heading<'a>(name: &'a str, parent: &Path) -> Option<&'a str> {
    const SEPARATORS: [char; 3] = ['_', '-', ' '];
    // Prefer the directory name to a longer common substring. In particular,
    // never trim shared pieces of the year, date or time from a recording.
    if let Some(folder) = parent.file_name().and_then(|s| s.to_str())
        && width(folder) >= 4
        && let Some(rest) = name.strip_prefix(folder)
        && rest.starts_with(SEPARATORS)
    {
        return Some(&name[..name.len() - rest.trim_start_matches(SEPARATORS).len()]);
    }
    let mut candidate = None;
    for (i, c) in name.match_indices(SEPARATORS) {
        let prefix = &name[..i];
        let end = i + c.len();
        let rest = &name[end..];
        if width(rest) < 7 {
            break;
        }
        if width(prefix) >= 8 && prefix.chars().any(char::is_alphabetic) {
            candidate = Some(&name[..end]);
            if c == "_" {
                break;
            }
        }
        if rest.starts_with(|c: char| c.is_ascii_digit()) {
            break;
        }
    }
    candidate
}

// Return a UTF-8 boundary after at most 'limit' display units.
fn boundary(text: &str, limit: usize, tail: bool) -> usize {
    let mut used = 0;
    let mut chars = text.char_indices();
    while let Some((i, c)) = if tail {
        chars.next_back()
    } else {
        chars.next()
    } {
        used += if c.is_ascii() { 1 } else { 2 };
        if used > limit {
            return if tail { i + c.len_utf8() } else { i };
        }
    }
    if tail { 0 } else { text.len() }
}

pub(crate) fn short_name(path: &Path, locks: &[Lock]) -> String {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return path.to_string_lossy().into_owned();
    };
    let Some(parent) = path.parent() else {
        return name.to_owned();
    };
    let siblings = locks
        .iter()
        .filter(|other| other.path != path && other.path.parent() == Some(parent))
        .filter_map(|other| other.path.file_name()?.to_str());
    const LIMIT: usize = 24;
    if width(name) <= LIMIT {
        return name.to_owned();
    }
    let mut label = name;
    if let Some(prefix) = heading(name, parent) {
        let tail = &name[prefix.len()..];
        if width(tail) >= 7
            && siblings.clone().any(|n| n.starts_with(prefix))
            && !siblings.clone().any(|n| n.ends_with(tail))
        {
            label = tail;
        }
    }
    if width(label) <= LIMIT {
        return label.to_owned();
    }
    let suffix = &label[boundary(label, 14, true)..];
    if let Some(ext) = path.extension().and_then(|x| x.to_str())
        && ext.len() >= suffix.len()
    {
        return label.to_owned();
    }
    // If the ends match, keep the distinguishing part of the stem in view.
    let mut start = 0;
    for other in siblings.clone().filter(|s| s.ends_with(suffix)) {
        let comparable = other
            .strip_prefix(&name[..name.len() - label.len()])
            .unwrap_or(other);
        let equal = label
            .chars()
            .zip(comparable.chars())
            .take_while(|(a, b)| a == b)
            .map(|(a, _)| a.len_utf8())
            .sum::<usize>();
        start = start.max(boundary(&label[..equal], 3, true));
    }
    let stem = &label[..label.len() - suffix.len()];
    if start >= stem.len() {
        return label.to_owned();
    }
    let head = &stem[start..];
    let head = &head[..boundary(head, if start == 0 { 8 } else { 6 }, false)];
    if siblings
        .clone()
        .any(|s| s.ends_with(suffix) && s.contains(head))
    {
        return label.to_owned();
    }
    let omitted = if start == 0 { "" } else { "…" };
    format!("{omitted}{head}…{suffix}")
}
