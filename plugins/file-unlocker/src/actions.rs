//! Act only on the process instance still associated with the chosen object.
use crate::scan::{self, Lock};
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};
use windows_sys::Win32::{
    Foundation::{FILETIME, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Security::{
        GetLengthSid, GetTokenInformation, IsValidSid, SECURITY_MAX_SID_SIZE, TOKEN_QUERY,
        TOKEN_STATISTICS, TOKEN_USER, TokenSessionId, TokenStatistics, TokenUser,
    },
    System::{Com::*, SystemInformation::GetSystemWindowsDirectoryW, Threading::*},
    UI::{
        Shell::{SHOpenFolderAndSelectItems, SHParseDisplayName},
        WindowsAndMessaging::*,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Switch,
    Close,
    End,
    Restart,
}
impl Action {
    pub fn label(self) -> &'static str {
        match self {
            Self::Switch => "切换到程序",
            Self::Close => "请求正常关闭",
            Self::End => "强制结束进程",
            Self::Restart => "重启资源管理器",
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Protected,
    Shell,
    User,
}

fn window_pid(w: HWND) -> u32 {
    if w.is_null() {
        return 0;
    }
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(w, &mut pid) };
    pid
}

struct WindowsRoot {
    path: PathBuf,
    folded: PathBuf,
}

fn system_dir() -> Option<&'static WindowsRoot> {
    static ROOT: OnceLock<Option<WindowsRoot>> = OnceLock::new();
    ROOT.get_or_init(|| {
        let mut buf = vec![0u16; 32768];
        let n = unsafe { GetSystemWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if n == 0 || n >= buf.len() {
            return None;
        }
        let root = String::from_utf16(&buf[..n]).ok()?;
        Some(WindowsRoot {
            folded: PathBuf::from(root.to_lowercase()),
            path: PathBuf::from(root),
        })
    })
    .as_ref()
}

// Rendering needs only scan metadata, cached paths and the current shell PID.
// A Role::User is never authorization to perform an action.
pub fn role(item: &Lock) -> Role {
    static HOST: OnceLock<Option<u32>> = OnceLock::new();
    let host = HOST.get_or_init(|| std::env::var("LESPORTAL_HOST_PID").ok()?.parse().ok());
    let Some(path) = item.exe.as_ref() else {
        return Role::Protected;
    };
    if item.pid <= 4
        || item.identity.1 == 0
        || item.created == 0
        || item.pid == std::process::id()
        || *host == Some(item.pid)
    {
        return Role::Protected;
    }
    let Some(windows) = system_dir() else {
        return Role::Protected;
    };
    let Some(exe) = path.to_str() else {
        return Role::Protected;
    };
    let lower = exe.to_lowercase();
    let exe = Path::new(&lower);
    if exe.parent() == Some(windows.folded.as_path())
        && exe.file_name().is_some_and(|n| n == "explorer.exe")
        && window_pid(unsafe { GetShellWindow() }) == item.pid
    {
        return Role::Shell;
    }
    if exe.starts_with(&windows.folded)
        || !exe.is_absolute()
        || !matches!(exe.components().next(), Some(std::path::Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_)))
        || exe
            .file_name()
            .is_none_or(|s| s.to_string_lossy().starts_with("lesportal"))
    {
        return Role::Protected;
    }
    Role::User
}

#[derive(PartialEq)]
struct Login {
    sid: Vec<u8>,
    terminal_session: u32,
    authentication: (u32, i32),
}

// A matching account alone does not distinguish a second interactive session
// or a separate "run as" logon on the same desktop. Read the primary tokens
// from the actual process handles, never a user name supplied by the scanner.
fn login(process: HANDLE) -> Option<Login> {
    const BYTES: usize = size_of::<TOKEN_USER>() + SECURITY_MAX_SID_SIZE as usize;
    let mut user = [0usize; BYTES.div_ceil(size_of::<usize>())];
    let mut stats = TOKEN_STATISTICS::default();
    let mut terminal_session = 0u32;
    let mut length = 0;
    let mut raw = null_mut();
    // SAFETY: the token is owned throughout. Each buffer is aligned for its
    // requested type. The SID in TOKEN_USER refers into the same live buffer.
    unsafe {
        if OpenProcessToken(process, TOKEN_QUERY, &mut raw) == 0 || raw.is_null() {
            return None;
        }
        let _token = OwnedHandle::from_raw_handle(raw);
        if GetTokenInformation(
            raw,
            TokenSessionId,
            (&raw mut terminal_session).cast(),
            size_of_val(&terminal_session) as u32,
            &mut length,
        ) == 0
            || length as usize != size_of_val(&terminal_session)
            || GetTokenInformation(
                raw,
                TokenStatistics,
                (&raw mut stats).cast(),
                size_of_val(&stats) as u32,
                &mut length,
            ) == 0
            || length as usize != size_of_val(&stats)
            || GetTokenInformation(
                raw,
                TokenUser,
                user.as_mut_ptr().cast(),
                size_of_val(&user) as u32,
                &mut length,
            ) == 0
            || (length as usize) < size_of::<TOKEN_USER>()
        {
            return None;
        }
        let sid = (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        if sid.is_null() || IsValidSid(sid) == 0 {
            return None;
        }
        let len = GetLengthSid(sid);
        if len == 0 || len > SECURITY_MAX_SID_SIZE {
            return None;
        }
        Some(Login {
            sid: std::slice::from_raw_parts(sid.cast::<u8>(), len as usize).to_vec(),
            terminal_session,
            authentication: (
                stats.AuthenticationId.LowPart,
                stats.AuthenticationId.HighPart,
            ),
        })
    }
}

fn authorized(handle: HANDLE, item: &Lock, caller: &Login) -> bool {
    let mut critical = 1;
    let mut start = FILETIME::default();
    let mut end = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: this is the handle held for the entire check and operation.
    unsafe {
        GetProcessTimes(handle, &mut start, &mut end, &mut kernel, &mut user) != 0
            && ((u64::from(start.dwHighDateTime) << 32) | u64::from(start.dwLowDateTime))
                == item.created
            && login(handle).as_ref() == Some(caller)
            && IsProcessCritical(handle, &mut critical) != 0
            && critical == 0
            && WaitForSingleObject(handle, 0) == WAIT_TIMEOUT
    }
}

pub fn reveal(path: &Path) -> Result<String, String> {
    let Some(path) = path.to_str() else {
        return Err("无法识别路径".into());
    };
    let wide = path.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    // Pass a PIDL, never start the selected program or invoke a path as a verb.
    unsafe {
        if CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) < 0 {
            return Err("资源管理器不可用".into());
        }
        let mut item = null_mut();
        let ok = SHParseDisplayName(wide.as_ptr(), null_mut(), &mut item, 0, null_mut()) >= 0
            && !item.is_null()
            && SHOpenFolderAndSelectItems(item, 0, null(), 0) >= 0;
        CoTaskMemFree(item.cast());
        CoUninitialize();
        if ok {
            Ok("已在资源管理器中定位。".into())
        } else {
            Err("定位失败，请确认路径仍存在。".into())
        }
    }
}

struct Windows {
    pid: u32,
    handles: Vec<HWND>,
}
unsafe extern "system" fn collect(hwnd: HWND, param: LPARAM) -> i32 {
    // EnumWindows runs synchronously for the lifetime of this stack value.
    let state = unsafe { &mut *(param as *mut Windows) };
    if window_pid(hwnd) == state.pid
        && unsafe { IsWindowVisible(hwnd) != 0 && GetWindow(hwnd, GW_OWNER).is_null() }
    {
        state.handles.push(hwnd)
    }
    1
}

/// Probe without requesting termination rights. Never carry a process handle
/// across the user's confirmation, always revalidate when committing.
pub fn probe(action: Action, item: &Lock, live: &AtomicBool) -> Result<(), String> {
    verified(action, item, live, false).map(|_| ())
}

fn verified(
    action: Action,
    item: &Lock,
    live: &AtomicBool,
    committing: bool,
) -> Result<(OwnedHandle, Login, Role), String> {
    let changed = "占用或进程已变化，请重新检查。";
    if !live.load(Ordering::Acquire) || item.identity.1 == 0 {
        return Err(changed.into());
    }
    let role = role(item);
    if !matches!(
        (role, action),
        (Role::User, Action::Switch | Action::Close | Action::End) | (Role::Shell, Action::Restart)
    ) {
        return Err("此进程不支持该操作。".into());
    }
    let mut access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
    if committing && matches!(action, Action::End | Action::Restart) {
        access |= PROCESS_TERMINATE;
    }
    let handle = unsafe { OpenProcess(access, 0, item.pid) };
    if handle.is_null() {
        return Err("无法访问此进程，请保存工作后自行关闭。".into());
    }
    let process = unsafe { OwnedHandle::from_raw_handle(handle) };
    let caller = login(unsafe { GetCurrentProcess() }).ok_or("无法核实当前用户和登录会话。")?;
    if !authorized(handle, item, &caller) || !scan::process_matches(item.pid, item.created) {
        return Err("仅能操作本次登录会话中身份可核实的非关键进程。".into());
    }
    let current = scan::scan_one(&item.path)?;
    if current.target != item.path
        || current.identity != item.identity
        || !current.locks.iter().any(|l| {
            l.created == item.created
                && l.pid == item.pid
                && l.path == item.path
                && l.identity == item.identity
                && l.kind == item.kind
                && l.exe == item.exe
        })
    {
        return Err(changed.into());
    }
    Ok((process, caller, role))
}

pub fn process(action: Action, item: &Lock, live: &AtomicBool) -> Result<String, String> {
    let (process, caller, role) = verified(action, item, live, true)?;
    let changed = "占用或进程已变化，请重新检查。";
    let handle = process.as_raw_handle();
    let valid = || {
        live.load(Ordering::Acquire)
            && scan::identity(&item.path) == Some(item.identity)
            && self::role(item) == role
            && authorized(handle, item, &caller)
            && live.load(Ordering::Acquire)
    };
    if matches!(action, Action::Switch | Action::Close) {
        let mut wins = Windows {
            pid: item.pid,
            handles: Vec::new(),
        };
        unsafe { EnumWindows(Some(collect), (&raw mut wins) as LPARAM) };
        let mut sent = false;
        for w in wins.handles {
            if !valid() {
                return Err(if sent {
                    "已请求关闭部分窗口，后续核验未通过，请重新检查。"
                } else {
                    changed
                }
                .into());
            }
            if unsafe { IsWindowVisible(w) == 0 || !GetWindow(w, GW_OWNER).is_null() }
                || window_pid(w) != item.pid
            {
                continue;
            }
            if action == Action::Switch {
                unsafe {
                    if IsIconic(w) != 0 {
                        ShowWindowAsync(w, SW_RESTORE);
                    }
                    if window_pid(w) == item.pid
                        && live.load(Ordering::Acquire)
                        && SetForegroundWindow(w) != 0
                    {
                        return Ok("请在该程序中关闭对应文件，返回后将重新检查。".into());
                    }
                }
            } else {
                sent |= unsafe { PostMessageW(w, WM_CLOSE, 0, 0) } != 0;
            }
        }
        return if sent {
            Ok("已请求关闭，请在程序中处理保存提示。不会自动强制结束。".into())
        } else {
            Err("找不到可用窗口，或系统拒绝了窗口操作。".into())
        };
    }
    // Hold the same handle across validation and execution. No PID re-open.
    if !valid() {
        return Err(changed.into());
    }
    if unsafe { TerminateProcess(process.as_raw_handle(), 1) } == 0 {
        return Err("进程未能结束，请重新检查。".into());
    }
    if unsafe { WaitForSingleObject(handle, 3000) } != WAIT_OBJECT_0 {
        return Err("进程退出尚未确认，请稍后复查。".into());
    }
    if action == Action::Restart {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(6);
        let mut launched = false;
        while std::time::Instant::now() < deadline {
            if window_pid(unsafe { GetShellWindow() }) > 0 {
                return Ok("桌面外壳已恢复。".into());
            }
            if !launched
                && deadline
                    .saturating_duration_since(std::time::Instant::now())
                    .as_secs()
                    < 4
            {
                let shell = system_dir()
                    .ok_or("无法定位 Windows 目录")?
                    .path
                    .join("explorer.exe");
                std::process::Command::new(shell)
                    .spawn()
                    .map_err(|_| "请从任务管理器启动 explorer.exe 恢复桌面。")?;
                launched = true;
            }
            std::thread::sleep(std::time::Duration::from_millis(160));
        }
        return Err("未确认桌面已恢复，请在任务管理器中检查 explorer.exe。".into());
    }
    Ok("已结束所选进程。".into())
}
