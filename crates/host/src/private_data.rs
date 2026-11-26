use std::{io, ptr, slice};
use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};

pub(crate) fn seal(data: &[u8]) -> io::Result<Vec<u8>> {
    transform(data, true)
}
pub(crate) fn open(data: &[u8]) -> io::Result<Vec<u8>> {
    transform(data, false)
}

fn transform(data: &[u8], protect: bool) -> io::Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: data
            .len()
            .try_into()
            .map_err(|_| io::Error::other("数据过大"))?,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    // DPAPI allocates the output buffer with LocalAlloc. Neither call may prompt or use machine scope.
    unsafe {
        let ok = if protect {
            CryptProtectData(
                &input,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let bytes = if out.cbData == 0 {
            Vec::new()
        } else {
            slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec()
        };
        LocalFree(out.pbData.cast());
        Ok(bytes)
    }
}
