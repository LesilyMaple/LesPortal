mod office;
use super::system;
use crate::data::{Captured, Fault, Payload, Res, images};
use lesportal_protocol::clipboard::{ClipboardPrivacy, normalize_process};
use office::Primary;
use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::Path, ptr, thread, time::Duration};
use windows_sys::Win32::{
    Foundation::{CloseHandle, GlobalFree, HGLOBAL, HWND},
    Globalization::{CP_ACP, MultiByteToWideChar},
    System::{
        DataExchange::*,
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
        Ole::{CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT},
        Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
    },
    UI::{
        Shell::DragQueryFileW,
        WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
    },
};

const MAX_TEXT_BYTES: usize = 256 * 1024 * 1024;
const MAX_RICH_UNITS: usize = 1_000_000;
// Allow up to four encoded bytes per character and padding in a clipboard HGLOBAL.
const MAX_RICH_BYTES: usize = 4 * MAX_RICH_UNITS + 65_536;
pub(super) enum Capture {
    Ready(Payload),
    Dib(Vec<u8>),
}
impl Capture {
    pub(super) fn heap_bytes(&self) -> usize {
        match self {
            Self::Dib(data) => images::Format::Dib.charge(data).unwrap_or(usize::MAX),
            Self::Ready(Payload::Image(data)) => {
                images::Format::Png.charge(data).unwrap_or(usize::MAX)
            }
            Self::Ready(Payload::Text { text, html, rtf }) => {
                text.capacity()
                    + html.as_ref().map_or(0, Vec::capacity)
                    + rtf.as_ref().map_or(0, Vec::capacity)
            }
            Self::Ready(Payload::Files(paths)) => {
                paths.capacity() * size_of::<String>()
                    + paths.iter().map(String::capacity).sum::<usize>()
            }
        }
    }
    pub(super) fn into_payload(self) -> Res<Captured> {
        let payload = match self {
            Self::Ready(Payload::Text { text, html, rtf }) => Payload::Text {
                text,
                html: html.and_then(|v| bounded_rich(v, false)),
                rtf: rtf.and_then(|v| bounded_rich(v, true)),
            },
            Self::Ready(value) => value,
            Self::Dib(bytes) => return images::decode_dib(bytes).map(Captured::Bitmap),
        };
        Ok(Captured::Original(payload))
    }
}

fn is_wide_format(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff])
}

fn bounded_rich(mut raw: Vec<u8>, rtf: bool) -> Option<Vec<u8>> {
    if is_wide_format(&raw) {
        if raw.len() % 2 != 0 && raw.last() == Some(&0) {
            raw.pop();
        }
        while raw.ends_with(&[0, 0]) {
            raw.truncate(raw.len() - 2);
        }
        let units = raw.len().checked_sub(2)? / 2;
        return (raw.len() % 2 == 0 && units > 0 && units <= MAX_RICH_UNITS).then_some(raw);
    }
    while raw.last() == Some(&0) {
        raw.pop();
    }
    if raw.is_empty() {
        return None;
    }
    // Even with multibyte code pages the number of UTF-16 units never exceeds this byte count.
    // Preserve the original encoding, CF_HTML offsets, and RTF control words on every path.
    if raw.len() <= MAX_RICH_UNITS {
        return Some(raw);
    }
    let declared = if rtf {
        const TAG: &[u8] = b"\\ansicpg";
        let header = &raw[..raw.len().min(2048)];
        header
            .windows(TAG.len())
            .position(|w| w == TAG)
            .and_then(|index| {
                let tail = &header[index + TAG.len()..];
                let len = tail.iter().take_while(|b| b.is_ascii_digit()).count();
                std::str::from_utf8(&tail[..len]).ok()?.parse::<u32>().ok()
            })
    } else {
        None
    };
    let units = if declared.is_none()
        && let Ok(text) = std::str::from_utf8(&raw)
    {
        text.encode_utf16().take(MAX_RICH_UNITS + 1).count()
    } else {
        let len = unsafe {
            MultiByteToWideChar(
                declared.unwrap_or(CP_ACP),
                0,
                raw.as_ptr(),
                raw.len() as i32,
                ptr::null_mut(),
                0,
            )
        };
        if len <= 0 {
            return None;
        }
        len as usize
    };
    (units <= MAX_RICH_UNITS).then_some(raw)
}
pub(super) enum Snapshot {
    Content(Capture, String, bool),
    Excluded,
    Skipped,
}
#[derive(Clone, Copy)]
pub(super) struct Formats {
    png: u32,
    html: u32,
    rtf: u32,
    exclude: u32,
    ignore: u32,
    include: u32,
    upload: u32,
}

struct Open;
impl Open {
    fn acquire(window: HWND, sequence: Option<u32>) -> Res<Option<Self>> {
        for attempt in 0..5 {
            if sequence.is_some_and(|seq| seq != unsafe { GetClipboardSequenceNumber() }) {
                return Ok(None);
            }
            if unsafe { OpenClipboard(window) } != 0 {
                return Ok(Some(Self));
            }
            if attempt == 4 {
                return Err(system(if sequence.is_some() {
                    "系统剪贴板被占用，请重试"
                } else {
                    "写入前剪贴板被占用"
                }));
            }
            thread::sleep(Duration::from_millis(7));
        }
        unreachable!()
    }
    fn close(self) -> Res<()> {
        if unsafe { CloseClipboard() } == 0 {
            // Drop still makes a best-effort release on this error path.
            return Err(system("写入后关闭剪贴板失败"));
        }
        std::mem::forget(self);
        Ok(())
    }
}
impl Drop for Open {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}
struct Locked(HGLOBAL);
impl Drop for Locked {
    fn drop(&mut self) {
        unsafe {
            GlobalUnlock(self.0);
        }
    }
}
struct Writable(HGLOBAL);
// The process-global allocation is only exposed after unlocking. The single owner may free it or
// transfer it to the system from any thread; no Rust reference into the allocation crosses threads.
unsafe impl Send for Writable {}
pub(super) struct Prepared {
    formats: Vec<(u32, Writable)>,
    first_content: usize,
}
impl Drop for Writable {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                GlobalFree(self.0);
            }
        }
    }
}

fn bytes(format: u32, limit: usize) -> Res<Vec<u8>> {
    with_bytes(format, limit, None, <[u8]>::to_vec)
}
fn image_bytes(format: u32, encoding: images::Format) -> Res<Vec<u8>> {
    with_bytes(format, images::MAX_ENCODED, Some(encoding), <[u8]>::to_vec)
}
// The borrowed bytes stay under GlobalLock. Only owned results leave this scope.
fn with_bytes<T>(
    format: u32,
    limit: usize,
    image: Option<images::Format>,
    read: impl FnOnce(&[u8]) -> T,
) -> Res<T> {
    let handle = unsafe { GetClipboardData(format) };
    if handle.is_null() {
        return Err(system("读取剪贴板格式失败"));
    }
    let size = unsafe { GlobalSize(handle) };
    if image.is_some() && size > limit {
        return Err(images::too_large());
    }
    if size == 0 || size > limit {
        return Err(Fault::new("剪贴板格式长度无效或过大"));
    }
    let raw = unsafe { GlobalLock(handle) }.cast::<u8>();
    if raw.is_null() {
        return Err(system("锁定剪贴板格式失败"));
    }
    let _lock = Locked(handle);
    let data = unsafe { std::slice::from_raw_parts(raw, size) };
    if let Some(encoding) = image {
        // Inspect only the fixed header while the system clipboard is open.
        encoding.charge(data)?;
    }
    Ok(read(data))
}
fn available(format: u32) -> bool {
    unsafe { IsClipboardFormatAvailable(format) != 0 }
}

// Windows specifies a DWORD. GlobalSize can include allocator padding.
// An unreadable or invalid explicit permission must not grant access.
fn permitted(format: u32) -> bool {
    !available(format)
        || with_bytes(format, 64, None, |data| {
            data.starts_with(&1u32.to_le_bytes())
        })
        .unwrap_or(false)
}

fn process_name(window: HWND) -> Option<(String, String)> {
    if window.is_null() {
        return None;
    }
    unsafe {
        let mut pid = 0;
        if GetWindowThreadProcessId(window, &mut pid) == 0 || pid == 0 {
            return None;
        }
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(h);
        if ok == 0 {
            return None;
        }
        let path = OsString::from_wide(&buf[..len as usize]);
        let path = Path::new(&path);
        let process = normalize_process(path.file_name()?.to_str()?)?;
        Some((process, path.file_stem()?.to_str()?.to_owned()))
    }
}

fn excluded(process: &str, privacy: &ClipboardPrivacy) -> bool {
    let password_manager = matches!(
        process,
        "keepass.exe"
            | "keepassxc.exe"
            | "1password.exe"
            | "bitwarden.exe"
            | "enpass.exe"
            | "lastpass.exe"
            | "lastapp.exe"
            | "lastapp_x64.exe"
            | "roboform.exe"
            | "identities.exe"
            | "robotaskbaricon.exe"
    );
    (privacy.password_managers && password_manager)
        || privacy
            .excluded
            .iter()
            .any(|app| app.enabled && app.process == process)
}

fn allowed_source(owner: HWND, privacy: &ClipboardPrivacy) -> Option<String> {
    if let Some((process, stem)) = process_name(owner) {
        return (!excluded(&process, privacy)).then_some(stem);
    }
    // The foreground app can veto an unknown copy, never identify its source.
    if privacy.skip_unknown {
        return None;
    }
    if (privacy.password_managers || privacy.excluded.iter().any(|app| app.enabled))
        && process_name(unsafe { GetForegroundWindow() })
            .is_some_and(|(process, _)| excluded(&process, privacy))
    {
        return None;
    }
    Some(String::new())
}

fn read_files() -> Res<Vec<String>> {
    let h = unsafe { GetClipboardData(u32::from(CF_HDROP)) };
    if h.is_null() {
        return Err(system("读取文件清单失败"));
    }
    let count = unsafe { DragQueryFileW(h, u32::MAX, ptr::null_mut(), 0) };
    if count > 65_535 {
        return Err(Fault::new("剪贴板文件数过多"));
    }
    let mut list = Vec::with_capacity(count as usize);
    for i in 0..count {
        let len = unsafe { DragQueryFileW(h, i, ptr::null_mut(), 0) };
        if len == 0 || len > 32767 {
            return Err(Fault::new("剪贴板路径无效"));
        }
        let mut buf = vec![0; len as usize + 1];
        if unsafe { DragQueryFileW(h, i, buf.as_mut_ptr(), len + 1) } != len {
            return Err(system("复制文件路径失败"));
        }
        list.push(
            String::from_utf16(&buf[..len as usize]).map_err(|_| Fault::new("文件路径无法解码"))?,
        );
    }
    Ok(list)
}
impl Formats {
    pub(super) fn register() -> Res<Self> {
        let reg = |name: &str| -> Res<u32> {
            let wide: Vec<_> = name.encode_utf16().chain(Some(0)).collect();
            let n = unsafe { RegisterClipboardFormatW(wide.as_ptr()) };
            if n == 0 {
                Err(system("注册剪贴板格式失败"))
            } else {
                Ok(n)
            }
        };
        Ok(Self {
            png: reg("PNG")?,
            html: reg("HTML Format")?,
            rtf: reg("Rich Text Format")?,
            exclude: reg("ExcludeClipboardContentFromMonitorProcessing")?,
            ignore: reg("Clipboard Viewer Ignore")?,
            include: reg("CanIncludeInClipboardHistory")?,
            upload: reg("CanUploadToCloudClipboard")?,
        })
    }
    pub(super) fn read(&self, window: HWND, seq: u32, privacy: &ClipboardPrivacy) -> Res<Snapshot> {
        let Some(_open) = Open::acquire(window, Some(seq))? else {
            return Ok(Snapshot::Skipped);
        };
        if seq == 0 || unsafe { GetClipboardSequenceNumber() } != seq {
            return Ok(Snapshot::Skipped);
        }
        if available(self.exclude) || available(self.ignore) {
            return Ok(Snapshot::Excluded);
        }
        let owner = unsafe { GetClipboardOwner() };
        let Some(source) = allowed_source(owner, privacy) else {
            return Ok(Snapshot::Excluded);
        };
        if !permitted(self.include) {
            return Ok(Snapshot::Excluded);
        }
        // The local history and device sync permissions are independent. A delayed
        // rendering of either marker can change the sequence before we read content.
        let block_cloud = !permitted(self.upload);
        let current =
            || unsafe { GetClipboardOwner() == owner && GetClipboardSequenceNumber() == seq };
        if !current() {
            return Ok(Snapshot::Skipped);
        }
        let value = if available(CF_HDROP.into()) {
            // Explorer can publish the same file paths in secondary text formats.
            if !privacy.files {
                return Ok(Snapshot::Excluded);
            }
            Capture::Ready(Payload::Files(read_files()?))
        } else {
            let primary = if available(CF_UNICODETEXT.into()) {
                office::primary(&source, self.png)
            } else {
                Primary::Picture
            };
            // Do not turn a disabled primary image into a secondary URL or HTML.
            let text = if primary == Primary::Picture {
                None
            } else {
                Some(with_bytes(
                    CF_UNICODETEXT.into(),
                    MAX_TEXT_BYTES,
                    None,
                    |raw| {
                        let units = raw
                            .chunks_exact(2)
                            .map(|c| u16::from_le_bytes([c[0], c[1]]))
                            .take_while(|&v| v != 0);
                        char::decode_utf16(units)
                            .map(|ch| ch.unwrap_or(char::REPLACEMENT_CHARACTER))
                            .collect::<String>()
                    },
                )?)
            };
            if !current() {
                return Ok(Snapshot::Skipped);
            }
            if let Some(text) = text.filter(|s| !s.trim().is_empty()) {
                // Keep cell separators exactly as supplied. Do not ask Excel or
                // WPS for delayed HTML, RTF, embedded objects or bitmap previews.
                let rich = |format| {
                    (primary == Primary::Text && available(format))
                        .then(|| bytes(format, MAX_RICH_BYTES).ok())
                        .flatten()
                };
                Capture::Ready(Payload::Text {
                    text,
                    html: rich(self.html),
                    rtf: rich(self.rtf),
                })
            } else if primary == Primary::Cells {
                return Ok(Snapshot::Skipped);
            } else if !privacy.images {
                return Ok(Snapshot::Excluded);
            } else if available(self.png) {
                Capture::Ready(Payload::Image(image_bytes(self.png, images::Format::Png)?))
            } else if available(CF_DIBV5.into()) {
                Capture::Dib(image_bytes(CF_DIBV5.into(), images::Format::Dib)?)
            } else if available(CF_DIB.into()) {
                Capture::Dib(image_bytes(CF_DIB.into(), images::Format::Dib)?)
            } else {
                return Ok(Snapshot::Skipped);
            }
        };
        if !current() {
            Ok(Snapshot::Skipped)
        } else {
            Ok(Snapshot::Content(value, source, block_cloud))
        }
    }

    pub(super) fn prepare(&self, payload: &Payload, block_cloud: bool) -> Res<Prepared> {
        let mut formats = Vec::new();
        if block_cloud {
            // This must succeed before any payload is published.
            formats.push((self.upload, Writable::new(&0u32.to_le_bytes())?));
        }
        let first_content = formats.len();
        match payload {
            Payload::Text { text, html, rtf } => {
                if text.contains('\0') {
                    return Err(Fault::new("文本包含无效终止符"));
                }
                let plain = text
                    .encode_utf16()
                    .chain(Some(0))
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>();
                formats.push((u32::from(CF_UNICODETEXT), Writable::new(&plain)?));
                for (format, data) in [(self.html, html), (self.rtf, rtf)] {
                    if let Some(bytes) = data {
                        let mut terminated = bytes.clone();
                        terminated.push(0);
                        if is_wide_format(bytes) {
                            terminated.push(0);
                        }
                        formats.push((format, Writable::new(&terminated)?));
                    }
                }
            }
            Payload::Files(files) => {
                if files.is_empty() {
                    return Err(Fault::new("文件清单为空"));
                }
                // DROPFILES has a fixed 20-byte layout on both Win32 and Win64, followed by a double-NUL wide list.
                let mut data = vec![0u8; 20];
                data[..4].copy_from_slice(&20u32.to_le_bytes());
                data[16] = 1;
                for path in files {
                    if path.is_empty() || path.contains('\0') {
                        return Err(Fault::new("文件路径无效"));
                    }
                    data.extend(
                        path.encode_utf16()
                            .chain(Some(0))
                            .flat_map(u16::to_le_bytes),
                    );
                }
                data.extend([0, 0]);
                formats.push((u32::from(CF_HDROP), Writable::new(&data)?));
            }
            Payload::Image(png) => {
                // Release the temporary DIB before allocating the second copy of the PNG.
                let dib = images::dib_for_write(png)?
                    .as_deref()
                    .map(Writable::new)
                    .transpose()?;
                formats.push((self.png, Writable::new(png)?));
                if let Some(dib) = dib {
                    formats.push((u32::from(CF_DIBV5), dib));
                }
            }
        }
        Ok(Prepared {
            formats,
            first_content,
        })
    }
}
impl Prepared {
    pub(super) fn write(
        self,
        window: HWND,
        panel: u64,
        active: &std::sync::atomic::AtomicBool,
    ) -> Res<u32> {
        let open = Open::acquire(window, None)?.ok_or_else(|| Fault::new("打开剪贴板失败"))?;
        if !active.load(std::sync::atomic::Ordering::Acquire)
            || panel == 0
            || unsafe { GetForegroundWindow() } as usize as u64 != panel
        {
            return Err(Fault::new("浮窗已取消或焦点已改变，本次未写入剪贴板"));
        }
        if unsafe { EmptyClipboard() } == 0 {
            return Err(system("替换剪贴板失败"));
        }
        let mut failure = None;
        for (index, (format, mut data)) in self.formats.into_iter().enumerate() {
            if unsafe { SetClipboardData(format, data.0) }.is_null() {
                // Capture the error before GlobalFree or CloseClipboard can replace it.
                let error = std::io::Error::last_os_error();
                // None means that the restriction itself failed. Only payloads
                // count towards partial success, even after a successful marker.
                failure = Some((index.checked_sub(self.first_content), error));
                break;
            }
            data.0 = ptr::null_mut();
        }
        let closed = open.close();
        let expected = unsafe { GetClipboardSequenceNumber() };
        let owner = unsafe { GetClipboardOwner() };
        let current = unsafe { GetClipboardSequenceNumber() };
        let changed = (!owner.is_null() && owner != window)
            || (expected != 0 && current != 0 && current != expected);
        if let Some((written, error)) = failure {
            let stage = match (written, changed) {
                (None, false) => "剪贴板已清空，无法限制云同步，未写入新内容，请重试",
                (Some(0), false) => "清空后首个剪贴板格式写入失败",
                (_, false) => "后续剪贴板格式写入失败",
                (None | Some(0), true) => "清空后写入失败且剪贴板已改变",
                (_, true) => "部分写入后剪贴板已改变",
            };
            return Err(Fault::io(stage, &error));
        }
        closed?;
        if changed {
            return Err(Fault::new("剪贴板内容已改变，请重新选择"));
        }
        if owner.is_null() || expected == 0 || current == 0 {
            return Err(Fault::new("无法确认剪贴板内容，请重新选择"));
        }
        Ok(expected)
    }
}
impl Writable {
    fn new(bytes: &[u8]) -> Res<Self> {
        let result = Self(unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) });
        if result.0.is_null() {
            return Err(system("剪贴板内存分配失败"));
        }
        let ptr = unsafe { GlobalLock(result.0) }.cast::<u8>();
        if ptr.is_null() {
            return Err(system("剪贴板内存锁定失败"));
        }
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
            GlobalUnlock(result.0);
        }
        Ok(result)
    }
}
