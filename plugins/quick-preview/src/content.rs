//! Decode a single local selection on the preview worker, never on the UI thread.
mod archive;
mod document;
mod highlight;
mod markup;
pub(crate) mod media;
mod office;
mod picture;
mod text;

use std::{
    fs::{File, OpenOptions},
    io::Read,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, Prefix},
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_NO_RECALL,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
    GetDriveTypeW,
};

pub use highlight::tokens;
pub use office::OfficeKind;
pub use picture::Picture;
pub use text::{Line, LineStyle, Text, TextKind};

pub enum Content {
    Image(Picture),
    Media(media::MediaFile),
    Pdf(Picture),
    Text(Text),
}

type Result<T> = std::result::Result<T, &'static str>;

enum Format {
    Archive(archive::Kind),
    Image,
    Media(media::Kind),
    Svg,
    Pdf,
    Office(OfficeKind),
    Text(TextKind),
}

fn format(path: &Path) -> Option<Format> {
    Some(
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "ico" => Format::Image,
            "svg" => Format::Svg,
            "mp3" => Format::Media(media::Kind::Mp3),
            "wav" => Format::Media(media::Kind::Wav),
            "mp4" => Format::Media(media::Kind::Mp4),
            "mov" => Format::Media(media::Kind::Mov),
            "zip" => Format::Archive(archive::Kind::Zip),
            "7z" => Format::Archive(archive::Kind::Seven),
            "rar" => Format::Archive(archive::Kind::Rar),
            "pdf" => Format::Pdf,
            "md" | "markdown" => Format::Text(TextKind::Markdown),
            "txt" | "log" => Format::Text(TextKind::Plain),
            "ini" | "cfg" | "conf" | "rs" | "py" | "js" | "ts" | "tsx" | "jsx" | "cpp" | "c"
            | "h" | "hpp" | "cs" | "go" | "java" | "css" | "html" | "htm" | "json" | "jsonc"
            | "xml" | "yaml" | "yml" | "toml" | "sql" | "ps1" | "bat" | "cmd" | "sh" | "lua"
            | "vue" => Format::Text(TextKind::Code),
            ext => {
                let kind = OfficeKind::from_extension(ext)?;
                if path.file_name()?.as_encoded_bytes().starts_with(b"~$") {
                    return None;
                }
                Format::Office(kind)
            }
        },
    )
}

fn offline_or_redirected(attrs: u32) -> bool {
    attrs
        & (FILE_ATTRIBUTE_OFFLINE
            | FILE_ATTRIBUTE_REPARSE_POINT
            | FILE_ATTRIBUTE_RECALL_ON_OPEN
            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
        != 0
}

fn ordinary_name(name: &std::ffi::OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    if name.contains([':', '\0']) || name.ends_with([' ', '.']) {
        return false;
    }
    // Device aliases are reserved even with a familiar extension (e.g. NUL.txt).
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    if let Some(number) = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
    {
        return number.chars().count() != 1 || !number.starts_with(char::is_numeric);
    }
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    )
}

// Walk from the root. Hold metadata-only handles without delete sharing until
// the leaf is open so an ancestor cannot be swapped for a junction in between.
fn local_file(path: &Path, read: bool) -> Option<(File, u64)> {
    let mut parts = path.components();
    let Component::Prefix(prefix) = parts.next()? else {
        return None;
    };
    let Prefix::Disk(letter) = prefix.kind() else {
        return None;
    };
    if parts.next()? != Component::RootDir {
        return None;
    }
    let root = [u16::from(letter), b':' as u16, b'\\' as u16, 0];
    // SAFETY: root is a NUL-terminated drive root valid for this synchronous call.
    if !matches!(unsafe { GetDriveTypeW(root.as_ptr()) }, 2 | 3 | 6) {
        return None; // local removable, fixed and RAM drives only
    }
    let flags = FILE_FLAG_OPEN_NO_RECALL | FILE_FLAG_OPEN_REPARSE_POINT;
    let mut current = std::path::PathBuf::from(prefix.as_os_str());
    current.push("\\");
    let mut parents = Vec::new();
    let mut parts = parts.peekable();
    while let Some(component) = parts.next() {
        let Component::Normal(name) = component else {
            return None;
        };
        if !ordinary_name(name) || parents.len() >= 128 {
            return None;
        }
        current.push(name);
        let entry = OpenOptions::new()
            .read(true)
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(flags | FILE_FLAG_BACKUP_SEMANTICS)
            .open(&current)
            .ok()?;
        let meta = entry.metadata().ok()?;
        if offline_or_redirected(meta.file_attributes()) {
            return None;
        }
        if parts.peek().is_none() {
            if !meta.is_file() {
                return None;
            }
            if !read {
                return Some((entry, meta.len()));
            }
            let mut options = OpenOptions::new();
            options.read(true).custom_flags(flags);
            if matches!(format(path), Some(Format::Media(_) | Format::Archive(_))) {
                // Keep the references checked in the header stable while the
                // decoder reads later ranges through the very same handle.
                options.share_mode(FILE_SHARE_READ);
            }
            let file = options.open(&current).ok()?;
            let meta = file.metadata().ok()?;
            if !meta.is_file() || offline_or_redirected(meta.file_attributes()) {
                return None;
            }
            return Some((file, meta.len()));
        }
        if !meta.is_dir() {
            return None;
        }
        parents.push(entry);
    }
    None
}

pub fn supported(path: &Path) -> bool {
    format(path).is_some() && local_file(path, false).is_some()
}

pub fn metadata(path: &Path) -> Option<std::fs::Metadata> {
    local_file(path, false)?.0.metadata().ok()
}

pub fn size_label(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    for unit in ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"] {
        value /= 1024.;
        if value < 1024. {
            return format!("{value:.1} {unit}");
        }
    }
    format!("{bytes} B")
}

fn open(path: &Path) -> Result<(File, u64)> {
    local_file(path, true).ok_or("unavailable")
}

fn bytes(mut file: File, len: u64, max: u64) -> Result<Vec<u8>> {
    if len > max {
        return Err("oversize");
    }
    let mut data = vec![0; len as usize];
    file.read_exact(&mut data).map_err(|_| "unavailable")?;
    Ok(data)
}

pub fn load(path: &Path, page: usize) -> Result<Content> {
    // Dropping a superseded UI task cannot interrupt a decoder already in a
    // native call. Avoid retaining several full-size image/PDF inputs at once.
    static DECODER: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _slot = DECODER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let format = format(path).ok_or("unavailable")?;
    let (file, len) = open(path)?;
    match format {
        Format::Media(kind) => media::MediaFile::new(file, len, kind).map(Content::Media),
        Format::Archive(kind) => archive::read(file, len, kind).map(Content::Text),
        Format::Text(kind) => text::read(path, file, len, page, kind).map(Content::Text),
        Format::Pdf => document::render(bytes(file, len, 96 << 20)?, page).map(Content::Pdf),
        Format::Office(kind) => {
            office::read(bytes(file, len, 96 << 20)?, kind, page).map(Content::Text)
        }
        Format::Image | Format::Svg => picture::read(file, len, format, false).map(Content::Image),
    }
}
