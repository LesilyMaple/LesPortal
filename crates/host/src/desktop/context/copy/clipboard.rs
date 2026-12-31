//! One user-requested copy. New data belongs to the foreground source, never
//! to a previous clipboard item. Preallocate all restoration handles up front.
use super::super::{files::collect_paths, items::local_file_path};
use std::{
    ptr,
    sync::atomic::{AtomicU32, Ordering},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{GetLastError, GlobalFree, HGLOBAL, HWND, SetLastError},
    System::{
        DataExchange::*,
        Memory::{GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
        Ole::{
            CF_BITMAP, CF_DIB, CF_DIBV5, CF_HDROP, CF_LOCALE, CF_OEMTEXT, CF_PALETTE, CF_TEXT,
            CF_UNICODETEXT,
        },
    },
    UI::WindowsAndMessaging::GetWindowThreadProcessId,
};

const BACKUP_LIMIT: usize = 16 * 1024 * 1024;
const FORMAT_LIMIT: usize = 32;
const POLL: Duration = Duration::from_millis(2);
// Do not mistake our own history suppression marker for a private item
// when the user invokes another action without otherwise copying anything.
static RESTORED: AtomicU32 = AtomicU32::new(0);

pub(super) enum Payload {
    Text(String),
    Files(Vec<String>),
}

struct Owner(HWND);
impl Owner {
    // Use the existing Host window for clipboard ownership. No window is
    // created, shown or activated by this worker.
    fn new() -> Option<Self> {
        let owner = Self(super::OWNER.load(Ordering::Acquire) as HWND);
        owner.valid().then_some(owner)
    }
    fn valid(&self) -> bool {
        let mut pid = 0;
        !self.0.is_null()
            && unsafe { GetWindowThreadProcessId(self.0, &mut pid) } != 0
            && pid == std::process::id()
    }
}

struct Open;
impl Open {
    fn acquire(window: &Owner) -> Option<Self> {
        (window.valid() && unsafe { OpenClipboard(window.0) } != 0).then(|| Self)
    }
}
impl Drop for Open {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Version {
    sequence: u32,
    owner: HWND,
}
impl Version {
    fn get() -> Self {
        unsafe {
            Self {
                sequence: GetClipboardSequenceNumber(),
                owner: GetClipboardOwner(),
            }
        }
    }
    fn owned_by(self, pid: u32) -> bool {
        let mut actual = 0;
        !self.owner.is_null()
            && unsafe { GetWindowThreadProcessId(self.owner, &mut actual) } != 0
            && actual == pid
    }
}

struct Block(HGLOBAL);
impl Drop for Block {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                GlobalFree(self.0);
            }
        }
    }
}
impl Block {
    fn new(bytes: &[u8]) -> Option<Self> {
        let mem = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len()) };
        if mem.is_null() {
            return None;
        }
        let block = Self(mem);
        let out = unsafe { GlobalLock(mem) }.cast::<u8>();
        if out.is_null() {
            return None;
        }
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
            GlobalUnlock(mem);
        }
        Some(block)
    }

    fn publish(mut self, format: u32) -> bool {
        if unsafe { SetClipboardData(format, self.0) }.is_null() {
            return false;
        }
        self.0 = ptr::null_mut(); // Ownership transferred to Windows.
        true
    }
}

// The borrowed memory cannot outlive the lock or the open clipboard.
fn read<T>(
    _: &Open,
    format: u32,
    limit: usize,
    decode: impl FnOnce(&[u8]) -> Option<T>,
) -> Option<T> {
    let handle = unsafe { GetClipboardData(format) };
    if handle.is_null() {
        return None;
    }
    let size = unsafe { GlobalSize(handle) };
    if !(1..=limit).contains(&size) {
        return None;
    }
    let data = unsafe { GlobalLock(handle) }.cast::<u8>();
    if data.is_null() {
        return None;
    }
    let _unlock = std::mem::DropGuard::new(handle, |h| unsafe {
        GlobalUnlock(h);
    });
    decode(unsafe { std::slice::from_raw_parts(data, size) })
}

fn available(format: u32) -> bool {
    unsafe { IsClipboardFormatAvailable(format) != 0 }
}

struct Formats {
    exclude: u32,
    ignore: u32,
    include: u32,
    upload: u32,
    drop_effect: u32,
    rich: [u32; 4],
    virtual_files: [u32; 4],
}
impl Formats {
    fn new() -> Option<Self> {
        let register = |name| {
            let id = unsafe { RegisterClipboardFormatW(name) };
            (id != 0).then_some(id)
        };
        Some(Self {
            exclude: register(windows_sys::w!(
                "ExcludeClipboardContentFromMonitorProcessing"
            ))?,
            ignore: register(windows_sys::w!("Clipboard Viewer Ignore"))?,
            include: register(windows_sys::w!("CanIncludeInClipboardHistory"))?,
            upload: register(windows_sys::w!("CanUploadToCloudClipboard"))?,
            drop_effect: register(windows_sys::w!("Preferred DropEffect"))?,
            rich: [
                register(windows_sys::w!("HTML Format"))?,
                register(windows_sys::w!("Rich Text Format"))?,
                register(windows_sys::w!("PNG"))?,
                register(windows_sys::w!("CSV"))?,
            ],
            virtual_files: [
                register(windows_sys::w!("Shell IDList Array"))?,
                register(windows_sys::w!("FileGroupDescriptorW"))?,
                register(windows_sys::w!("FileGroupDescriptor"))?,
                register(windows_sys::w!("FileContents"))?,
            ],
        })
    }

    fn permitted(&self, open: &Open, own_restore: bool) -> bool {
        if available(self.ignore) || (!own_restore && available(self.exclude)) {
            return false;
        }
        // Refuse opt-outs, malformed flags and pending file moves.
        [self.include, self.upload, self.drop_effect]
            .into_iter()
            .all(|id| {
                !available(id)
                    || read(open, id, 64, |b| Some(b.get(..4)? == 1u32.to_le_bytes())) == Some(true)
            })
    }

    fn supported(&self, id: u32) -> bool {
        [
            CF_TEXT,
            CF_UNICODETEXT,
            CF_LOCALE,
            CF_OEMTEXT,
            CF_HDROP,
            CF_DIB,
            CF_DIBV5,
        ]
        .into_iter()
        .any(|cf| id == u32::from(cf))
            || self.rich.contains(&id)
            || [self.include, self.upload, self.drop_effect, self.exclude].contains(&id)
    }

    fn payload(&self, open: &Open, text: bool, files: bool, deadline: Instant) -> Option<Payload> {
        if !self.permitted(open, false) || Instant::now() >= deadline {
            return None;
        }
        // A file selection may expose the same paths as secondary text.
        if available(CF_HDROP.into()) {
            if !files {
                return None;
            }
            return read(open, CF_HDROP.into(), 256 * 1024, |b| {
                drop_files(b, deadline)
            })
            .map(Payload::Files);
        }
        if !text
            || self.virtual_files.into_iter().any(available)
            || !available(CF_UNICODETEXT.into())
        {
            return None;
        }
        read(open, CF_UNICODETEXT.into(), 128 * 1024, |bytes| {
            let units = wide(bytes)?;
            let end = units.iter().take(4097).position(|&c| c == 0)?;
            let value = String::from_utf16(&units[..end]).ok()?;
            (!value.trim().is_empty()).then_some(Payload::Text(value))
        })
    }
}

fn wide(data: &[u8]) -> Option<&[u16]> {
    // Windows supports little-endian UTF-16. Check the alignment and bounds
    // of the untrusted block before interpreting it as code units.
    let (head, units, tail) = unsafe { data.align_to::<u16>() };
    (head.is_empty() && tail.is_empty()).then_some(units)
}

fn drop_files(data: &[u8], deadline: Instant) -> Option<Vec<String>> {
    // DROPFILES has a fixed 20-byte header. Validate the offset, wide flag
    // and double terminator before iterating the entire list.
    let offset = u32::from_le_bytes(data.get(..4)?.try_into().ok()?) as usize;
    if offset < 20 || data.get(16..20)? == [0; 4] {
        return None;
    }
    let list = wide(data.get(offset..)?)?;
    let end = list.windows(2).position(|p| p == [0, 0])?;
    let mut paths = list[..end].split(|&c| c == 0);
    collect_paths(paths.clone().count(), |_| {
        let units = paths.next()?;
        if units.len() > 32_767 || Instant::now() >= deadline {
            return None;
        }
        String::from_utf16(units).ok()
    })
}

pub(super) struct Backup {
    window: Owner,
    formats: Formats,
    original: Version,
    saved: Vec<(u32, Block)>,
}

impl Backup {
    pub(super) fn capture(deadline: Instant) -> Option<Self> {
        if Instant::now() >= deadline {
            return None;
        }
        let window = Owner::new()?;
        let formats = Formats::new()?;
        let open = Open::acquire(&window)?;
        let original = Version::get();
        if original.sequence == 0 {
            return None;
        }
        let own = RESTORED.load(Ordering::Acquire) == original.sequence;

        // Check every advertised format before pulling any potentially
        // delayed data from the clipboard. Never take a partial backup.
        let mut ids = Vec::new();
        let mut previous = 0;
        let mut dib = false;
        let mut count = 0;
        loop {
            unsafe {
                SetLastError(0);
            }
            let id = unsafe { EnumClipboardFormats(previous) };
            if id == 0 {
                if unsafe { GetLastError() } != 0 {
                    return None;
                }
                break;
            }
            count += 1;
            if count > FORMAT_LIMIT || Instant::now() >= deadline {
                return None;
            }
            previous = id;
            // DIB publishes synthesized GDI handles after the original data.
            // Never treat handles as HGLOBAL or convert a standalone bitmap.
            if dib
                && [CF_BITMAP, CF_PALETTE]
                    .into_iter()
                    .any(|cf| id == u32::from(cf))
            {
                continue;
            }
            if !formats.supported(id) {
                return None;
            }
            dib |= id == u32::from(CF_DIB) || id == u32::from(CF_DIBV5);
            ids.push(id);
        }
        if !formats.permitted(&open, own) {
            return None;
        }
        let mut saved = Vec::with_capacity(ids.len() + 1);
        let mut remaining = BACKUP_LIMIT;
        for id in ids {
            if id == formats.exclude {
                continue;
            }
            if Instant::now() >= deadline {
                return None;
            }
            let block = read(&open, id, remaining, |b| {
                remaining -= b.len();
                Block::new(b)
            })?;
            saved.push((id, block));
        }
        if !saved.is_empty() {
            saved.push((formats.exclude, Block::new(&1u32.to_le_bytes())?));
        }
        drop(open);
        let backup = Self {
            window,
            formats,
            original,
            saved,
        };
        (Instant::now() < deadline && backup.current()).then_some(backup)
    }

    pub(super) fn sequence(&self) -> u32 {
        self.original.sequence
    }

    pub(super) fn current(&self) -> bool {
        Version::get() == self.original
            && unsafe { GetClipboardSequenceNumber() } == self.sequence()
    }

    pub(super) fn finish(
        self,
        pid: u32,
        deadline: Instant,
        allow: impl Fn() -> bool,
        text: bool,
        files: bool,
        valid_owner: impl Fn() -> bool,
    ) -> (Option<Payload>, u32, u32) {
        let Some((open, new)) = self.wait_for_copy(pid, deadline, &valid_owner) else {
            return (None, 0, 0);
        };
        let payload = if allow() && valid_owner() && Instant::now() < deadline {
            self.formats.payload(&open, text, files, deadline)
        } else {
            None
        };
        // Delayed rendering can advance the sequence within this lock. Only
        // restore our source, and never deliver an unstable observation.
        let observed = Version::get();
        if observed.sequence == 0
            || observed.owner != new.owner
            || !observed.owned_by(pid)
            || observed != Version::get()
        {
            return (None, 0, 0);
        }
        if !valid_owner() {
            // Input changed while we held the clipboard. We can still
            // identify this temporary item, but must not replace a new copy.
            return (None, if observed == new { new.sequence } else { 0 }, 0);
        }
        let restored = self.restore(open);
        let payload = if restored != 0 && observed == new && Instant::now() < deadline && allow() {
            validate(payload, deadline)
        } else {
            None
        };
        (payload, observed.sequence, restored)
    }

    fn wait_for_copy(
        &self,
        pid: u32,
        deadline: Instant,
        valid_owner: &impl Fn() -> bool,
    ) -> Option<(Open, Version)> {
        let mut empty_since = None;
        while Instant::now() < deadline && valid_owner() {
            let new = Version::get();
            if new.sequence == 0 {
                return None;
            }
            if new.sequence != self.sequence() {
                if !new.owned_by(pid) {
                    return None;
                }
                if let Some(open) = Open::acquire(&self.window) {
                    if !valid_owner() || new != Version::get() {
                        return None;
                    }
                    // Some providers clear and publish in separate updates.
                    // Never sleep with the clipboard open.
                    if unsafe { CountClipboardFormats() } > 0
                        || empty_since.get_or_insert_with(Instant::now).elapsed()
                            >= Duration::from_millis(16)
                        || deadline.saturating_duration_since(Instant::now()) <= POLL
                    {
                        return Some((open, new));
                    }
                }
            }
            thread::sleep(POLL.min(deadline.saturating_duration_since(Instant::now())));
        }
        None
    }

    fn restore(mut self, open: Open) -> u32 {
        if unsafe { EmptyClipboard() } == 0 {
            crate::platform_log::record("selection_copy_restore_failed", None, None);
            return 0;
        }
        // Finish all transfers even if one fails. SetClipboardData is not
        // transactional, so preserve as many original representations as possible.
        let mut complete = true;
        for (format, block) in self.saved.drain(..) {
            complete &= block.publish(format);
        }
        drop(open);
        let written = Version::get();
        if !complete || written.owner != self.window.0 || written.sequence == 0 {
            crate::platform_log::record("selection_copy_restore_incomplete", None, None);
            return 0;
        }
        RESTORED.store(written.sequence, Ordering::Release);
        written.sequence
    }
}

fn validate(payload: Option<Payload>, deadline: Instant) -> Option<Payload> {
    match payload? {
        // Check drive types only after releasing the clipboard.
        Payload::Files(paths) => paths
            .into_iter()
            .map(|path| {
                if Instant::now() < deadline {
                    local_file_path(path)
                } else {
                    None
                }
            })
            .collect::<Option<Vec<_>>>()
            .map(Payload::Files),
        value => Some(value),
    }
}
