use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{self, null, null_mut};
use std::time::{Duration, Instant};

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT, WPARAM},
    Security::{
        GetLengthSid, GetTokenInformation, SECURITY_MAX_SID_SIZE, TOKEN_QUERY, TOKEN_USER,
        TokenUser,
    },
    System::Threading::{
        CreateMutexExW, GetCurrentProcess, MUTEX_MODIFY_STATE, OpenProcessToken, ReleaseMutex,
        SYNCHRONIZATION_SYNCHRONIZE, WaitForSingleObject,
    },
    UI::{
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};
use windows_sys::core::{BOOL, PCWSTR, w};

use crate::installation::Edition;

const WINDOW_PROPERTY: PCWSTR = w!("LesPortal.Host.ActivationMessage");
const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);

// Local names are scoped to the Windows session. Include the account SID so that
// Run As users on the same desktop can each own their Host.
pub(crate) fn instance_name() -> io::Result<Vec<u16>> {
    let mut token = null_mut();
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = OwnedHandle::from_raw_handle(token);
        const BYTES: usize = size_of::<TOKEN_USER>() + SECURITY_MAX_SID_SIZE as usize;
        let mut buffer = [0usize; BYTES.div_ceil(size_of::<usize>())];
        let mut length = 0;
        if GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            size_of_val(&buffer) as u32,
            &mut length,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let sid = (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let bytes = std::slice::from_raw_parts(sid.cast::<u8>(), GetLengthSid(sid) as usize);
        let suffix: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let variant = if crate::installation::tracing_import() {
            ".ImportTrace"
        } else {
            ""
        };
        Ok(format!(r"Local\LesPortal.Host.{suffix}{variant}")
            .encode_utf16()
            .chain(Some(0))
            .collect())
    }
}

pub(crate) struct Primary {
    mutex: OwnedHandle,
    pub(crate) activation_message: u32,
}

impl Drop for Primary {
    fn drop(&mut self) {
        // The main thread owns the mutex until the services have finished shutting down.
        unsafe { ReleaseMutex(self.mutex.as_raw_handle()) };
    }
}

pub(crate) fn acquire_or_activate(edition: Edition) -> io::Result<Option<Primary>> {
    let name = instance_name()?;
    // All editions that own global shortcuts and the wheel share one mutex.
    // Keep activation distinct so switching between Fast and the daily
    // profile never opens the other library.
    let register = |suffix: &str| -> io::Result<u32> {
        let mut key = name[..name.len() - 1].to_vec();
        key.extend(suffix.encode_utf16().chain(Some(0)));
        let id = unsafe { RegisterWindowMessageW(key.as_ptr()) };
        if id == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(id)
    };
    let portable = register("")?;
    let debug = register(".DebugPortable")?;
    let fast = register(".Fast")?;
    let fast_profile = crate::installation::is_fast() && !crate::installation::tracing_import();
    let message = match edition {
        Edition::Portable if fast_profile => fast,
        Edition::Portable => portable,
        Edition::DebugPortable => debug,
    };
    let raw = unsafe {
        CreateMutexExW(
            null(),
            name.as_ptr(),
            0,
            SYNCHRONIZATION_SYNCHRONIZE | MUTEX_MODIFY_STATE,
        )
    };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    let mutex = unsafe { OwnedHandle::from_raw_handle(raw) };
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    let mut wait_ms = 0;
    loop {
        match unsafe { WaitForSingleObject(mutex.as_raw_handle(), wait_ms) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => {
                return Ok(Some(Primary {
                    mutex,
                    activation_message: message,
                }));
            }
            // An unattended restart must not bring an existing instance forward.
            WAIT_TIMEOUT if crate::background_start() => return Ok(None),
            WAIT_TIMEOUT => {}
            _ => return Err(io::Error::last_os_error()),
        }
        let mut search = MainWindowSearch {
            message,
            known_messages: [portable, debug, fast],
            other_running: false,
            hwnd: null_mut(),
        };
        unsafe { EnumWindows(Some(find_main_window), ptr::from_mut(&mut search) as LPARAM) };
        if search.other_running {
            return Err(io::Error::other(lesportal_ui::zh!(
                "host.instance.switchEdition"
            )));
        }
        if !search.hwnd.is_null() {
            match activate(search.hwnd, message) {
                Ok(()) => return Ok(None),
                Err(error) if is_main_window(search.hwnd, message) => return Err(error),
                // The old HWND was destroyed while we were activating it.
                Err(_) => {}
            }
        }
        // The owner may still be opening its database, or finishing shutdown.
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                lesportal_ui::zh!("host.instance.waitTimeout"),
            ));
        }
        wait_ms = 50;
    }
}

struct MainWindowSearch {
    message: u32,
    known_messages: [u32; 3],
    other_running: bool,
    hwnd: HWND,
}

unsafe extern "system" fn find_main_window(hwnd: HWND, data: LPARAM) -> BOOL {
    let search = unsafe { &mut *(data as *mut MainWindowSearch) };
    let message = unsafe { GetPropW(hwnd, WINDOW_PROPERTY) } as usize;
    if message == search.message as usize {
        search.hwnd = hwnd;
        return 0;
    }
    if search
        .known_messages
        .iter()
        .any(|&id| message == id as usize)
    {
        search.other_running = true;
        return 0;
    }
    1
}

pub(crate) fn is_main_window(hwnd: HWND, message: u32) -> bool {
    unsafe { GetPropW(hwnd, WINDOW_PROPERTY) as usize == message as usize }
}

fn activate(hwnd: HWND, message: u32) -> io::Result<()> {
    let mut pid = 0;
    let mut reply = 0;
    unsafe {
        if GetWindowThreadProcessId(hwnd, &mut pid) == 0 {
            return Err(io::Error::last_os_error());
        }
        AllowSetForegroundWindow(pid);
        if SendMessageTimeoutW(
            hwnd,
            message,
            0,
            0,
            SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
            3000,
            &mut reply,
        ) != 0
            && reply == 1
        {
            return Ok(());
        }
    }
    Err(io::Error::other(lesportal_ui::zh!("host.instance.noReply")))
}

pub(crate) fn attach(window: &gpui_kit::Window, message: u32) -> io::Result<HWND> {
    let handle = HasWindowHandle::window_handle(window)
        .map_err(|error| io::Error::other(format!("无法读取 LesPortal 主窗口句柄：{error}")))?;
    let RawWindowHandle::Win32(native) = handle.as_raw() else {
        return Err(io::Error::other("无法取得 LesPortal 主窗口句柄"));
    };
    let hwnd = native.hwnd.get() as HWND;
    unsafe {
        if SetWindowSubclass(hwnd, Some(window_proc), message as usize, 0) == 0 {
            return Err(io::Error::other("无法安装 LesPortal 主窗口唤起处理程序"));
        }
        if SetPropW(hwnd, WINDOW_PROPERTY, message as usize as _) == 0 {
            let error = io::Error::last_os_error();
            RemoveWindowSubclass(hwnd, Some(window_proc), message as usize);
            return Err(error);
        }
    }
    Ok(hwnd)
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    if msg as usize == id {
        crate::desktop::show(hwnd);
        return 1;
    }
    if msg == WM_NCDESTROY {
        unsafe {
            RemovePropW(hwnd, WINDOW_PROPERTY);
            RemoveWindowSubclass(hwnd, Some(window_proc), id);
        }
    }
    unsafe { DefSubclassProc(hwnd, msg, w, l) }
}
