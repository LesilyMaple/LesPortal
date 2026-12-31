//! One local connection per opt-in launch. The event only wakes the reader.
//! All data travels over the logon-scoped pipe with both peer PIDs checked.
use super::super::target;
use lesportal_protocol::pipe;
use std::{
    fs::File,
    io::{self, Read, Write},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::null,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use uuid::Uuid;
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    System::{
        SystemServices::{SECURITY_MANDATORY_HIGH_RID, SECURITY_MANDATORY_MEDIUM_RID},
        Threading::{
            CreateEventW, EVENT_MODIFY_STATE, GetCurrentProcess, GetProcessId, OpenEventW,
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            QueryFullProcessImageNameW, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
        },
    },
    UI::{
        Shell::{
            SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
            ShellExecuteExW,
        },
        WindowsAndMessaging::SW_HIDE,
    },
};

const FRAME_TIMEOUT: Duration = Duration::from_millis(100);

fn pipe_name(id: Uuid) -> String {
    format!("{}{id}", pipe::PIPE_PREFIX)
}

fn event_name(id: Uuid) -> Vec<u16> {
    format!("Local\\LesPortal.Wheel.{id}\0")
        .encode_utf16()
        .collect()
}

fn image(process: HANDLE) -> io::Result<Vec<u16>> {
    let mut path = vec![0; 32768];
    let mut len = path.len() as u32;
    if unsafe { QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut len) } == 0 {
        return Err(io::Error::last_os_error());
    }
    path.truncate(len as usize + 1);
    Ok(path)
}

fn enabled(stop: &AtomicBool) -> io::Result<()> {
    if stop.load(Ordering::Acquire) {
        return Err(io::ErrorKind::ConnectionAborted.into());
    }
    Ok(())
}

fn running(process: &OwnedHandle, wait_ms: u32) -> io::Result<()> {
    match unsafe { WaitForSingleObject(process.as_raw_handle(), wait_ms) } {
        WAIT_TIMEOUT => Ok(()),
        WAIT_FAILED => Err(io::Error::last_os_error()),
        _ => Err(io::ErrorKind::BrokenPipe.into()),
    }
}

// Called only on the launcher thread. The shell may block for UAC consent.
fn launch_helper(id: Uuid, stop: &AtomicBool) -> io::Result<OwnedHandle> {
    let exe = image(unsafe { GetCurrentProcess() })?;
    // Do not inherit a working directory chosen by a shortcut or plugin.
    let separator = exe
        .iter()
        .rposition(|&c| c == b'\\' as u16)
        .ok_or(io::ErrorKind::InvalidInput)?;
    let mut directory = exe[..=separator].to_vec();
    directory.push(0);
    let args: Vec<_> = format!("--wheel-helper {} {id}\0", std::process::id())
        .encode_utf16()
        .collect();
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: windows_sys::w!("runas"),
        lpFile: exe.as_ptr(),
        lpDirectory: directory.as_ptr(),
        lpParameters: args.as_ptr(),
        nShow: SW_HIDE,
        ..Default::default()
    };
    enabled(stop)?;
    let mode = COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE;
    let hr = unsafe { CoInitializeEx(None, mode) };
    if hr.is_err() {
        return Err(io::Error::from_raw_os_error(hr.0));
    }
    let child = if unsafe { ShellExecuteExW(&mut info) } == 0 {
        Err(io::Error::last_os_error())
    } else if info.hProcess.is_null() {
        Err(io::ErrorKind::NotConnected.into())
    } else {
        Ok(unsafe { OwnedHandle::from_raw_handle(info.hProcess) })
    };
    unsafe { CoUninitialize() };
    child
}

pub(super) struct Server {
    pipe: pipe::Server,
    child: OwnedHandle,
    wake: OwnedHandle,
}

impl Server {
    pub(super) fn launch(stop: &AtomicBool) -> io::Result<Self> {
        enabled(stop)?;
        if target::host_integrity() != Some(SECURITY_MANDATORY_MEDIUM_RID as u32) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let id = Uuid::new_v4();
        let pipe = pipe::Server::create(&pipe_name(id))?;
        let name = event_name(id);
        let raw = unsafe { CreateEventW(null(), 0, 0, name.as_ptr()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        let wake = unsafe { OwnedHandle::from_raw_handle(raw) };
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let child = launch_helper(id, stop)?;
        let pid = unsafe { GetProcessId(child.as_raw_handle()) };
        if pid == 0 {
            return Err(io::Error::last_os_error());
        }
        // Closing the server also handles a consent dialog that outlived the switch.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            enabled(stop)?;
            // The first READY byte shares the connection deadline. A suspended
            // client that only opened the pipe must not defer prewarming forever.
            if pipe.connected_to(pid)? && pipe.has_data()? {
                running(&child, 0)?;
                enabled(stop)?;
                return Ok(Self { pipe, child, wake });
            }
            if Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            running(&child, 10)?;
        }
    }

    pub(super) fn next(&self, stop: &AtomicBool) -> io::Result<[u8; 32]> {
        let handles = [self.child.as_raw_handle(), self.wake.as_raw_handle()];
        loop {
            enabled(stop)?;
            // Auto-reset event notifications can coalesce. Drain before waiting again.
            if self.pipe.has_data()? {
                let mut bytes = [0; 32];
                self.pipe
                    .until(Instant::now() + FRAME_TIMEOUT, stop)
                    .read_exact(&mut bytes)?;
                return Ok(bytes);
            }
            match unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, 50) } {
                WAIT_OBJECT_0 => return Err(io::ErrorKind::BrokenPipe.into()),
                WAIT_FAILED => return Err(io::Error::last_os_error()),
                _ => {}
            }
        }
    }

    pub(super) fn reply(&self, stop: &AtomicBool, bytes: [u8; 8]) -> io::Result<()> {
        self.pipe
            .until(Instant::now() + FRAME_TIMEOUT, stop)
            .write_all(&bytes)
    }
}

pub(super) struct Client {
    pipe: File,
    wake: OwnedHandle,
}

impl Client {
    pub(super) fn connect(host: u32, id: &str) -> io::Result<(OwnedHandle, Self)> {
        let uuid = Uuid::parse_str(id).map_err(|_| io::ErrorKind::InvalidInput)?;
        if uuid.to_string() != id
            || target::host_integrity() != Some(SECURITY_MANDATORY_HIGH_RID as u32)
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
        let raw = unsafe { OpenProcess(access, 0, host) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        let parent = unsafe { OwnedHandle::from_raw_handle(raw) };
        if target::integrity(raw) != Some(SECURITY_MANDATORY_MEDIUM_RID as u32)
            || image(raw)? != image(unsafe { GetCurrentProcess() })?
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        // The protocol client requests SECURITY_IDENTIFICATION, preventing the
        // ordinary host from acting under the helper's elevated token.
        let pipe = pipe::connect_client(&pipe_name(uuid), host)?;
        let raw = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, event_name(uuid).as_ptr()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        let wake = unsafe { OwnedHandle::from_raw_handle(raw) };
        running(&parent, 0)?;
        Ok((parent, Self { pipe, wake }))
    }

    pub(super) fn check(&self) -> io::Result<()> {
        pipe::client_has_data(&self.pipe).map(|_| ())
    }

    pub(super) fn send(&mut self, bytes: [u8; 32]) -> io::Result<()> {
        self.pipe.write_all(&bytes)?;
        if unsafe { SetEvent(self.wake.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(super) fn reply(&mut self) -> io::Result<[u8; 8]> {
        let mut bytes = [0; 8];
        self.pipe.read_exact(&mut bytes)?;
        Ok(bytes)
    }
}
