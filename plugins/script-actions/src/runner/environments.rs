use std::os::windows::ffi::OsStrExt;
fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain([0]).collect()
}
use std::{
    ffi::OsStr,
    io,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS},
    System::Registry::*,
};

struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

pub fn wsl_distributions() -> Result<Vec<String>, String> {
    registered().map_err(|e| format!("无法读取本机 WSL 发行版列表：{e}"))
}

fn registered() -> io::Result<Vec<String>> {
    let path = wide(OsStr::new(
        r"Software\Microsoft\Windows\CurrentVersion\Lxss",
    ));
    let mut key = null_mut();
    let status = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, KEY_READ, &mut key) };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(vec![]);
    }
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    let key = Key(key);
    let field = wide(OsStr::new("DistributionName"));
    let mut names = vec![];
    for i in 0.. {
        let mut name = [0u16; 256];
        let mut count = name.len() as u32;
        let status = unsafe {
            RegEnumKeyExW(
                key.0,
                i,
                name.as_mut_ptr(),
                &mut count,
                null(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        if status == ERROR_NO_MORE_ITEMS {
            break;
        }
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let mut text = [0u16; 1024];
        let mut bytes = size_of_val(&text) as u32;
        let status = unsafe {
            RegGetValueW(
                key.0,
                name.as_ptr(),
                field.as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                text.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            continue;
        }
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let len = text.iter().position(|c| *c == 0).unwrap_or(text.len());
        if len > 0 {
            names.push(String::from_utf16_lossy(&text[..len]));
        }
    }
    names.sort();
    Ok(names)
}
