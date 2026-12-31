//! Process evidence is scoped to PIDs reported for the requested objects.
use super::local::Entry;
use std::{
    ffi::OsString,
    mem::size_of,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::PathBuf,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_BAD_LENGTH, ERROR_MORE_DATA, ERROR_NO_MORE_FILES, FILETIME, GetLastError,
        INVALID_HANDLE_VALUE, WAIT_TIMEOUT,
    },
    Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW,
            TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32,
        },
        RestartManager::{
            CCH_RM_SESSION_KEY, RM_PROCESS_INFO, RmEndSession, RmGetList, RmRegisterResources,
            RmStartSession,
        },
        SystemInformation::GetSystemTimePreciseAsFileTime,
        Threading::{
            GetCurrentProcess, GetProcessTimes, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
            PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW,
            WaitForSingleObject,
        },
    },
};

pub(super) fn elevated() -> bool {
    let mut token = null_mut();
    // SAFETY: the query token is uniquely owned and is released on all paths.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let token = OwnedHandle::from_raw_handle(token);
        let mut elevation = TOKEN_ELEVATION::default();
        let mut len = 0;
        GetTokenInformation(
            token.as_raw_handle(),
            TokenElevation,
            (&raw mut elevation).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        ) != 0
            && elevation.TokenIsElevated != 0
    }
}

fn ticks(time: FILETIME) -> u64 {
    (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
}

pub(super) fn now() -> u64 {
    let mut time = FILETIME::default();
    // SAFETY: output points to an initialized FILETIME.
    unsafe { GetSystemTimePreciseAsFileTime(&mut time) };
    ticks(time)
}

pub(super) struct Instance {
    handle: OwnedHandle,
    pub created: u64,
}

impl Instance {
    pub fn open(pid: u32) -> Option<Self> {
        if pid == 0 || pid == std::process::id() {
            return None;
        }
        // SAFETY: request only identity queries and exit observation.
        unsafe {
            let raw = OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid,
            );
            if raw.is_null() {
                return None;
            }
            let handle = OwnedHandle::from_raw_handle(raw);
            let mut created = FILETIME::default();
            let mut exited = FILETIME::default();
            let mut kernel = FILETIME::default();
            let mut user = FILETIME::default();
            if GetProcessTimes(raw, &mut created, &mut exited, &mut kernel, &mut user) == 0 {
                return None;
            }
            let created = ticks(created);
            (created != 0).then_some(Self { handle, created })
        }
    }

    pub fn alive(&self) -> bool {
        // SAFETY: the borrowed handle has SYNCHRONIZE access.
        unsafe { WaitForSingleObject(self.handle.as_raw_handle(), 0) == WAIT_TIMEOUT }
    }

    pub fn executable(&self) -> Option<PathBuf> {
        let mut path = vec![0u16; 32768];
        let mut len = path.len() as u32;
        // SAFETY: len is the capacity in UTF-16 code units, updated by the API.
        let ok = unsafe {
            QueryFullProcessImageNameW(
                self.handle.as_raw_handle(),
                PROCESS_NAME_WIN32,
                path.as_mut_ptr(),
                &mut len,
            )
        };
        (ok != 0 && len > 0).then(|| PathBuf::from(OsString::from_wide(&path[..len as usize])))
    }
}

struct Session(u32);
impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: paired with the successful RmStartSession.
        unsafe { RmEndSession(self.0) };
    }
}

/// The returned owners apply to the set, not necessarily each file in it.
pub(super) fn restart_manager(files: &[Entry]) -> Option<Vec<(u32, u64)>> {
    let mut id = 0;
    let mut key = [0u16; CCH_RM_SESSION_KEY as usize + 1];
    let names: Vec<Vec<u16>> = files
        .iter()
        .map(|f| f.path.as_os_str().encode_wide().chain([0]).collect())
        .collect();
    let pointers: Vec<_> = names.iter().map(|n| n.as_ptr()).collect();
    // SAFETY: all buffers and the path-pointer array remain alive until the
    // session ends. RmGetList is retried with the requested bounded capacity.
    unsafe {
        if RmStartSession(&mut id, 0, key.as_mut_ptr()) != 0 {
            return None;
        }
        let _session = Session(id);
        if RmRegisterResources(
            id,
            pointers.len() as u32,
            pointers.as_ptr(),
            0,
            null(),
            0,
            null(),
        ) != 0
        {
            return None;
        }
        let mut users = vec![RM_PROCESS_INFO::default(); 8];
        for _ in 0..4 {
            let mut needed = 0;
            let mut count = users.len() as u32;
            let mut reasons = 0;
            match RmGetList(
                id,
                &mut needed,
                &mut count,
                users.as_mut_ptr(),
                &mut reasons,
            ) {
                0 => {
                    return Some(
                        users
                            .get(..count as usize)?
                            .iter()
                            .map(|info| {
                                (
                                    info.Process.dwProcessId,
                                    ticks(info.Process.ProcessStartTime),
                                )
                            })
                            .collect(),
                    );
                }
                ERROR_MORE_DATA if needed <= 4096 => {
                    users.resize(needed as usize, RM_PROCESS_INFO::default())
                }
                _ => return None,
            }
        }
    }
    None
}

/// Only retain matching, in-scope paths. A DLL name alone is never evidence.
pub(super) fn loaded(pid: u32, files: &[Entry], stopped: impl Fn() -> bool) -> Option<Vec<usize>> {
    // SAFETY: snapshot and initialized MODULEENTRY32W live for the enumeration.
    unsafe {
        for _ in 0..3 {
            if stopped() {
                return None;
            }
            let raw = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid);
            if raw == INVALID_HANDLE_VALUE {
                if GetLastError() == ERROR_BAD_LENGTH {
                    continue;
                }
                return None;
            }
            let _snapshot = OwnedHandle::from_raw_handle(raw);
            let mut entry = MODULEENTRY32W {
                dwSize: size_of::<MODULEENTRY32W>() as u32,
                ..Default::default()
            };
            let mut result = Vec::new();
            let mut next = Module32FirstW(raw, &mut entry);
            while next != 0 {
                if stopped() {
                    return None;
                }
                let len = entry.szExePath.iter().position(|&c| c == 0)?;
                // ToolHelp has a fixed MAX_PATH buffer. Never use a possibly truncated prefix.
                if len > 0 && len + 1 < entry.szExePath.len() {
                    let module = String::from_utf16_lossy(&entry.szExePath[..len]);
                    let module = module.strip_prefix(r"\\?\").unwrap_or(&module);
                    for (i, item) in files.iter().enumerate() {
                        if item
                            .path
                            .to_str()
                            .is_some_and(|path| module.eq_ignore_ascii_case(path))
                        {
                            result.push(i);
                        }
                    }
                }
                next = Module32NextW(raw, &mut entry);
            }
            return (GetLastError() == ERROR_NO_MORE_FILES).then_some(result);
        }
    }
    None
}
