//! Use Windows structured storage only as an in-memory compound file reader.
//! Never pass a filename, instantiate a document class or open child storages.
use super::{OfficeKind, Page, Result, ppt, xls};
use windows::{
    Win32::System::Com::{
        COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize, STATFLAG_NONAME, STATSTG, STGM_READ,
        STGM_SHARE_EXCLUSIVE,
        StructuredStorage::{CreateILockBytesOnHGlobal, IStorage, StgOpenStorageOnILockBytes},
    },
    core::{PCWSTR, w},
};

pub(super) const SIGNATURE: &[u8] = b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1";
const BUDGET: usize = 64 << 20;

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: each successful initialization is balanced on this worker
        // after the storage, streams and backing bytes have been released.
        unsafe { CoUninitialize() }
    }
}

fn stream(storage: &IStorage, name: PCWSTR, limit: usize) -> Result<Vec<u8>> {
    // SAFETY: names are static NUL-terminated strings. NONAME requests no
    // allocated string in STATSTG. All calls stay inside the same apartment.
    let source = unsafe { storage.OpenStream(name, None, STGM_READ | STGM_SHARE_EXCLUSIVE, 0) }
        .map_err(|_| "office")?;
    let mut stat = STATSTG::default();
    unsafe { source.Stat(&mut stat, STATFLAG_NONAME) }.map_err(|_| "office")?;
    if stat.cbSize > limit as u64 {
        return Err("oversize");
    }
    let count = u32::try_from(stat.cbSize).map_err(|_| "oversize")?;
    if count == 0 {
        return Err("office");
    }
    let mut result = vec![0; count as usize];
    let mut actual = 0;
    // SAFETY: result holds count writable bytes for this synchronous read.
    // S_FALSE also succeeds, so reject short reads explicitly.
    unsafe { source.Read(result.as_mut_ptr().cast(), count, Some(&mut actual)) }
        .ok()
        .map_err(|_| "office")?;
    if actual != count {
        return Err("office");
    }
    Ok(result)
}

pub(super) fn read(bytes: Vec<u8>, kind: OfficeKind, page: usize) -> Result<Page> {
    // SAFETY: initialize on this worker and keep all COM objects local.
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
        .ok()
        .map_err(|_| "office")?;
    let _apartment = Apartment;
    let count = u32::try_from(bytes.len()).map_err(|_| "oversize")?;
    let limit = bytes.len().min(BUDGET);
    // SAFETY: the system allocates and owns the entire memory block. Only
    // copy the already validated snapshot and release the input promptly.
    let block = unsafe { CreateILockBytesOnHGlobal(None, true) }.map_err(|_| "office")?;
    let mut written = 0;
    unsafe { block.WriteAt(0, bytes.as_ptr().cast(), count, Some(&mut written)) }
        .map_err(|_| "office")?;
    drop(bytes);
    if written != count {
        return Err("office");
    }
    let mode = STGM_READ | STGM_SHARE_EXCLUSIVE;
    // SAFETY: only this read-only storage uses the backing block.
    let storage =
        unsafe { StgOpenStorageOnILockBytes(&block, None::<&IStorage>, mode, None, None) }
            .map_err(|_| "office")?;
    // Encrypted Open XML files are also compound files. Do not interpret
    // their contents as records from a legacy workbook or presentation.
    if unsafe { storage.OpenStream(w!("EncryptedPackage"), None, mode, 0) }.is_ok() {
        return Err("office_locked");
    }
    let (content, current) = match kind {
        OfficeKind::Word => return Err("office"),
        OfficeKind::Excel => (stream(&storage, w!("Workbook"), limit)?, None),
        OfficeKind::Slides => {
            let current = stream(&storage, w!("Current User"), limit.min(64 << 10))?;
            let content = stream(&storage, w!("PowerPoint Document"), limit - current.len())?;
            (content, Some(current))
        }
    };
    drop(storage);
    drop(block);
    match current {
        Some(current) => ppt::read(&content, &current, page),
        None => xls::read(&content, page),
    }
}
