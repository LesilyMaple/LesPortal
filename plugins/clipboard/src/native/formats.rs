use super::system;
use crate::data::{Fault, Payload, Res, encode_png};
use image::{
    DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, codecs::bmp::BmpDecoder,
};
use std::{
    ffi::OsString, io::Cursor, os::windows::ffi::OsStringExt, path::Path, ptr, thread,
    time::Duration,
};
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

const MAX_IMAGE_BYTES: usize = 256 * 1024 * 1024;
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
            Self::Dib(data) | Self::Ready(Payload::Image(data)) => data.capacity(),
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
    pub(super) fn into_payload(self) -> Res<Payload> {
        match self {
            Self::Ready(Payload::Text { text, html, rtf }) => Ok(Payload::Text {
                text,
                html: html.and_then(|v| bounded_rich(v, false)),
                rtf: rtf.and_then(|v| bounded_rich(v, true)),
            }),
            Self::Ready(value) => Ok(value),
            Self::Dib(bytes) => {
                let mut decoder = BmpDecoder::new_without_file_header(Cursor::new(bytes))
                    .map_err(|_| Fault::new("剪贴板位图头无效"))?;
                let mut limits = Limits::default();
                limits.max_alloc = Some(MAX_IMAGE_BYTES as u64);
                decoder
                    .set_limits(limits)
                    .map_err(|_| Fault::new("剪贴板位图过大"))?;
                if decoder.total_bytes() > MAX_IMAGE_BYTES as u64 {
                    return Err(Fault::new("剪贴板位图过大"));
                }
                let decoded = DynamicImage::from_decoder(decoder)
                    .map_err(|_| Fault::new("剪贴板位图解码失败"))?;
                Ok(Payload::Image(encode_png(&decoded)?))
            }
        }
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
    Content(Capture, String),
    Excluded,
    Skipped,
}
#[derive(Clone, Copy)]
pub(super) struct Formats {
    png: u32,
    html: u32,
    rtf: u32,
    exclude: u32,
    include: u32,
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
                return Err(system("系统剪贴板被占用，请重试"));
            }
            thread::sleep(Duration::from_millis(7));
        }
        unreachable!()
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
pub(super) struct Prepared(Vec<(u32, Writable)>);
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
    let handle = unsafe { GetClipboardData(format) };
    if handle.is_null() {
        return Err(system("读取剪贴板格式失败"));
    }
    let size = unsafe { GlobalSize(handle) };
    if size == 0 || size > limit {
        return Err(Fault::new("剪贴板格式长度无效或过大"));
    }
    let raw = unsafe { GlobalLock(handle) }.cast::<u8>();
    if raw.is_null() {
        return Err(system("锁定剪贴板格式失败"));
    }
    let _lock = Locked(handle);
    Ok(unsafe { std::slice::from_raw_parts(raw, size) }.to_vec())
}
fn available(format: u32) -> bool {
    unsafe { IsClipboardFormatAvailable(format) != 0 }
}
fn source_name() -> String {
    unsafe {
        let mut w = GetClipboardOwner();
        if w.is_null() {
            w = GetForegroundWindow();
        }
        let mut pid = 0;
        GetWindowThreadProcessId(w, &mut pid);
        if pid == 0 {
            return String::new();
        }
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return String::new();
        }
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(h);
        if ok == 0 {
            return String::new();
        }
        let s = OsString::from_wide(&buf[..len as usize]);
        Path::new(&s)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_owned()
    }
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
            include: reg("CanIncludeInClipboardHistory")?,
        })
    }
    pub(super) fn read(&self, window: HWND, seq: u32) -> Res<Snapshot> {
        let Some(_open) = Open::acquire(window, Some(seq))? else {
            return Ok(Snapshot::Skipped);
        };
        if unsafe { GetClipboardSequenceNumber() } != seq {
            return Ok(Snapshot::Skipped);
        }
        if available(self.exclude) {
            return Ok(Snapshot::Excluded);
        }
        if available(self.include) {
            let permission = bytes(self.include, 64)
                .ok()
                .and_then(|v| v.get(..4)?.try_into().ok().map(u32::from_le_bytes));
            if permission.is_none_or(|v| v == 0) {
                return Ok(Snapshot::Excluded);
            }
        }
        let source = source_name();
        let value = if available(CF_HDROP.into()) {
            Capture::Ready(Payload::Files(read_files()?))
        } else if available(CF_UNICODETEXT.into()) {
            let raw = bytes(CF_UNICODETEXT.into(), MAX_IMAGE_BYTES)?;
            let chars: Vec<u16> = raw
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .take_while(|&v| v != 0)
                .collect();
            let text = String::from_utf16_lossy(&chars);
            let rich = |format| {
                available(format)
                    .then(|| bytes(format, MAX_RICH_BYTES).ok())
                    .flatten()
            };
            Capture::Ready(Payload::Text {
                text,
                html: rich(self.html),
                rtf: rich(self.rtf),
            })
        } else if available(self.png) {
            Capture::Ready(Payload::Image(bytes(self.png, MAX_IMAGE_BYTES)?))
        } else if available(CF_DIBV5.into()) {
            Capture::Dib(bytes(CF_DIBV5.into(), MAX_IMAGE_BYTES)?)
        } else if available(CF_DIB.into()) {
            Capture::Dib(bytes(CF_DIB.into(), MAX_IMAGE_BYTES)?)
        } else {
            return Ok(Snapshot::Skipped);
        };
        if unsafe { GetClipboardSequenceNumber() } != seq {
            Ok(Snapshot::Skipped)
        } else {
            Ok(Snapshot::Content(value, source))
        }
    }

    pub(super) fn prepare(&self, payload: &Payload) -> Res<Prepared> {
        let mut formats = Vec::new();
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
                let dib = to_dib(png)?;
                formats.push((self.png, Writable::new(png)?));
                formats.push((u32::from(CF_DIBV5), Writable::new(&dib)?));
            }
        }
        Ok(Prepared(formats))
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
        for (format, mut data) in self.0 {
            if unsafe { SetClipboardData(format, data.0) }.is_null() {
                return Err(system("写入剪贴板格式失败，请重试"));
            }
            data.0 = ptr::null_mut();
        }
        drop(open);
        let expected = unsafe { GetClipboardSequenceNumber() };
        if expected == 0
            || unsafe { GetClipboardOwner() } != window
            || unsafe { GetClipboardSequenceNumber() } != expected
        {
            return Err(Fault::new("剪贴板内容已改变，请重新选择"));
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
fn to_dib(png: &[u8]) -> Res<Vec<u8>> {
    let mut reader = ImageReader::with_format(Cursor::new(png), ImageFormat::Png);
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_IMAGE_BYTES as u64);
    reader.limits(limits);
    let image = reader
        .decode()
        .map_err(|_| Fault::new("原图读取失败"))?
        .to_rgba8();
    let w = i32::try_from(image.width()).map_err(|_| Fault::new("原图尺寸无效"))?;
    let h = i32::try_from(image.height()).map_err(|_| Fault::new("原图尺寸无效"))?;
    let mut data = vec![0u8; 124];
    data.reserve(image.as_raw().len());
    data[0..4].copy_from_slice(&124u32.to_le_bytes());
    data[4..8].copy_from_slice(&w.to_le_bytes());
    data[8..12].copy_from_slice(&(-h).to_le_bytes());
    data[12..14].copy_from_slice(&1u16.to_le_bytes());
    data[14..16].copy_from_slice(&32u16.to_le_bytes());
    data[16..20].copy_from_slice(&3u32.to_le_bytes());
    for (i, mask) in [
        0x00ff0000u32,
        0x0000ff00,
        0x000000ff,
        0xff000000,
        0x73524742,
    ]
    .into_iter()
    .enumerate()
    {
        data[40 + 4 * i..44 + 4 * i].copy_from_slice(&mask.to_le_bytes());
    }
    for p in image.pixels() {
        data.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
    }
    Ok(data)
}
