//! Adapt the already verified file handle to WinRT. Media Foundation may read
//! cloned streams concurrently, each with its own logical seek position.
use std::{
    ffi::c_void,
    fs::File,
    io::{Seek, SeekFrom},
    os::windows::io::AsRawHandle,
    ptr::null_mut,
    sync::{Arc, Mutex},
};
use windows::{
    Storage::Streams::IRandomAccessStream,
    Win32::{
        Foundation::{
            E_NOTIMPL, S_FALSE, S_OK, STG_E_ACCESSDENIED, STG_E_INVALIDFUNCTION,
            STG_E_INVALIDPOINTER, STG_E_READFAULT, STG_E_SEEKERROR,
        },
        System::{
            Com::{
                ISequentialStream_Impl, IStream, IStream_Impl, LOCKTYPE, STATFLAG, STATSTG, STGC,
                STGM_READ, STGTY_STREAM, STREAM_SEEK, STREAM_SEEK_CUR, STREAM_SEEK_END,
                STREAM_SEEK_SET,
            },
            WinRT::{BSOS_DEFAULT, CreateRandomAccessStreamOverStream},
        },
    },
    core::{HRESULT, Ref, Result, implement},
};
use windows_sys::Win32::{
    Foundation::{ERROR_HANDLE_EOF, GetLastError},
    Storage::FileSystem::ReadFile,
};

pub(super) fn open(file: File) -> Result<IRandomAccessStream> {
    let stream: IStream = FileStream {
        length: file.metadata()?.len(),
        file: Arc::new(Mutex::new(file)),
        position: Mutex::new(0),
    }
    .into();
    // SAFETY: the caller has initialized WinRT. The adapter retains the COM
    // object and uses Stat's STGM_READ mode for its access capabilities.
    unsafe { CreateRandomAccessStreamOverStream(&stream, BSOS_DEFAULT) }
}

#[implement(IStream)]
struct FileStream {
    length: u64,
    file: Arc<Mutex<File>>,
    position: Mutex<u64>,
}

impl ISequentialStream_Impl for FileStream_Impl {
    fn Read(&self, buffer: *mut c_void, requested: u32, read: *mut u32) -> HRESULT {
        // SAFETY: COM permits the count pointer to be null. Otherwise the
        // caller supplies writable storage, including on short reads.
        if !read.is_null() {
            unsafe { read.write(0) };
        }
        if requested == 0 {
            return S_OK;
        }
        if buffer.is_null() {
            return STG_E_INVALIDPOINTER;
        }
        let Ok(mut position) = self.position.lock() else {
            return STG_E_READFAULT;
        };
        let remaining = self.length.saturating_sub(*position);
        if remaining == 0 {
            return S_FALSE;
        }
        // Duplicating a Windows file handle would still share its kernel
        // position. Serialize the seek and synchronous read across all clones.
        let Ok(mut file) = self.file.lock() else {
            return STG_E_READFAULT;
        };
        if file.seek(SeekFrom::Start(*position)).is_err() {
            return STG_E_SEEKERROR;
        }
        let count = remaining.min(u64::from(requested)) as u32;
        let mut actual = 0;
        // SAFETY: local_file opened a synchronous handle. COM supplies at
        // least requested writable bytes; ReadFile initializes them directly
        // and retains neither the buffer nor the handle past this call.
        let ok = unsafe {
            ReadFile(
                file.as_raw_handle(),
                buffer.cast(),
                count,
                &mut actual,
                null_mut(),
            )
        };
        if ok == 0 {
            // The underlying file may have been truncated since it was opened.
            return if unsafe { GetLastError() } == ERROR_HANDLE_EOF {
                S_FALSE
            } else {
                STG_E_READFAULT
            };
        }
        *position += u64::from(actual);
        if !read.is_null() {
            // SAFETY: same optional COM output as above.
            unsafe { read.write(actual) };
        }
        if actual == requested { S_OK } else { S_FALSE }
    }

    fn Write(&self, _: *const c_void, _: u32, written: *mut u32) -> HRESULT {
        if !written.is_null() {
            // SAFETY: the optional COM output points to one writable count.
            unsafe { written.write(0) };
        }
        STG_E_ACCESSDENIED
    }
}

impl IStream_Impl for FileStream_Impl {
    fn Seek(&self, delta: i64, origin: STREAM_SEEK, result: *mut u64) -> Result<()> {
        let mut position = self.position.lock().map_err(|_| STG_E_SEEKERROR)?;
        // Absolute offsets are unsigned in IStream. Seeking past EOF is legal.
        *position = match origin {
            STREAM_SEEK_SET => delta as u64,
            STREAM_SEEK_CUR => position
                .checked_add_signed(delta)
                .ok_or(STG_E_INVALIDFUNCTION)?,
            STREAM_SEEK_END => self
                .length
                .checked_add_signed(delta)
                .ok_or(STG_E_INVALIDFUNCTION)?,
            _ => return Err(STG_E_INVALIDFUNCTION.into()),
        };
        if !result.is_null() {
            // SAFETY: the caller provides this optional output for one position.
            unsafe { result.write(*position) };
        }
        Ok(())
    }

    fn Stat(&self, info: *mut STATSTG, _: &STATFLAG) -> Result<()> {
        if info.is_null() {
            return Err(STG_E_INVALIDPOINTER.into());
        }
        let stat = STATSTG {
            r#type: STGTY_STREAM.0 as u32,
            cbSize: self.length,
            grfMode: STGM_READ,
            ..Default::default()
        };
        // SAFETY: STATSTG is an out parameter. The stream is unnamed so no
        // path or caller-owned string allocation is returned.
        unsafe { info.write(stat) };
        Ok(())
    }

    fn Clone(&self) -> Result<IStream> {
        let position = *self.position.lock().map_err(|_| STG_E_SEEKERROR)?;
        Ok(FileStream {
            file: Arc::clone(&self.file),
            length: self.length,
            position: Mutex::new(position),
        }
        .into())
    }

    fn SetSize(&self, _: u64) -> Result<()> {
        Err(STG_E_ACCESSDENIED.into())
    }

    fn CopyTo(&self, _: Ref<'_, IStream>, _: u64, _: *mut u64, _: *mut u64) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Commit(&self, _: &STGC) -> Result<()> {
        Ok(())
    }

    fn Revert(&self) -> Result<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }

    fn LockRegion(&self, _: u64, _: u64, _: &LOCKTYPE) -> Result<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }

    fn UnlockRegion(&self, _: u64, _: u64, _: u32) -> Result<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }
}
