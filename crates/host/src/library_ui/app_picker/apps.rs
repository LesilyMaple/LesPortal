use super::Candidate;
use crate::catalog::wheel::{WheelApp, app_key};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_SUCCESS, HWND, LPARAM},
    Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW},
    System::{
        Registry::{
            HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY,
            KEY_WOW64_64KEY, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW,
            RegGetValueW, RegOpenKeyExW,
        },
        Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
    },
    UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, IsWindowVisible},
};

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}

// Both pickers prefer a visible window when App Paths registrations disagree.
pub(super) fn discover() -> Vec<Candidate> {
    let mut paths = BTreeMap::new();
    let mut add = |path: PathBuf| {
        if let Some(name) = path.file_name().and_then(OsStr::to_str) {
            let exe = app_key(name);
            if exe.ends_with(".exe") && path.is_file() {
                paths.entry(exe).or_insert(path);
            }
        }
    };
    let mut pids = BTreeSet::<u32>::new();
    unsafe { EnumWindows(Some(collect_visible_pid), (&raw mut pids) as LPARAM) };
    for pid in pids {
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if !handle.is_null() {
            let mut path = vec![0; 32768];
            let mut len = path.len() as u32;
            let ok = unsafe { QueryFullProcessImageNameW(handle, 0, path.as_mut_ptr(), &mut len) };
            unsafe { CloseHandle(handle) };
            if ok != 0 {
                add(PathBuf::from(OsString::from_wide(&path[..len as usize])));
            }
        }
    }
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
            registered(hive, view, &mut add);
        }
    }
    paths
        .into_iter()
        .map(|(exe, path)| {
            let name = description(&path).unwrap_or_else(|| {
                path.file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            });
            let icon = lesportal_ui::application_icon::load(&path).ok();
            Candidate {
                app: WheelApp { exe, name },
                icon,
            }
        })
        .collect()
}

unsafe extern "system" fn collect_visible_pid(hwnd: HWND, data: LPARAM) -> i32 {
    if unsafe { IsWindowVisible(hwnd) } != 0 {
        let mut pid = 0;
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
            (*(data as *mut BTreeSet<u32>)).insert(pid);
        }
    }
    1
}

fn registered(hive: HKEY, view: u32, add: &mut impl FnMut(PathBuf)) {
    let mut key = ptr::null_mut();
    if unsafe {
        RegOpenKeyExW(
            hive,
            windows_sys::w!("Software\\Microsoft\\Windows\\CurrentVersion\\App Paths"),
            0,
            KEY_READ | view,
            &mut key,
        )
    } != ERROR_SUCCESS
    {
        return;
    }
    let mut path = vec![0u16; 32768];
    // Registry key components are at most 255 characters.
    let mut subkey = [0u16; 256];
    for index in 0.. {
        let mut len = subkey.len() as u32;
        if unsafe {
            RegEnumKeyExW(
                key,
                index,
                subkey.as_mut_ptr(),
                &mut len,
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        } != ERROR_SUCCESS
        {
            break;
        }
        let mut bytes = (path.len() * 2) as u32;
        if unsafe {
            RegGetValueW(
                key,
                subkey.as_ptr(),
                ptr::null(),
                RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
                ptr::null_mut(),
                path.as_mut_ptr().cast(),
                &mut bytes,
            )
        } == ERROR_SUCCESS
        {
            let value = &path[..bytes as usize / 2];
            let value = value.strip_suffix(&[0]).unwrap_or(value);
            let value = value
                .strip_prefix(&[34])
                .and_then(|s| s.strip_suffix(&[34]))
                .unwrap_or(value);
            add(PathBuf::from(OsString::from_wide(value)));
        }
    }
    unsafe { RegCloseKey(key) };
}

fn description(path: &Path) -> Option<String> {
    let path = wide(path.as_os_str());
    let bytes = unsafe { GetFileVersionInfoSizeW(path.as_ptr(), ptr::null_mut()) };
    if bytes == 0 {
        return None;
    }
    let mut info = vec![0u32; (bytes as usize).div_ceil(4)];
    if unsafe { GetFileVersionInfoW(path.as_ptr(), 0, bytes, info.as_mut_ptr().cast()) } == 0 {
        return None;
    }
    let query = |field| {
        let mut data = ptr::null_mut();
        let mut length = 0;
        (unsafe { VerQueryValueW(info.as_ptr().cast(), field, &mut data, &mut length) } != 0
            && !data.is_null())
        .then_some((data.cast::<u16>(), length as usize))
    };
    let (table, length) = query(windows_sys::w!("\\VarFileInfo\\Translation"))?;
    // Translation length counts bytes, whereas a string value counts UTF-16 units.
    let languages = unsafe { std::slice::from_raw_parts(table, length / 2) };
    for pair in languages.chunks_exact(2) {
        let key = format!(
            "\\StringFileInfo\\{:04x}{:04x}\\FileDescription",
            pair[0], pair[1]
        );
        if let Some((text, length)) = query(wide(OsStr::new(&key)).as_ptr()) {
            let text = unsafe { std::slice::from_raw_parts(text, length) };
            let name = String::from_utf16_lossy(text.strip_suffix(&[0]).unwrap_or(text));
            if !name.trim().is_empty() {
                return Some(name.trim().to_owned());
            }
        }
    }
    None
}
