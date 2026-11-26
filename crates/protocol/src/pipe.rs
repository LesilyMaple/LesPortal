//! Per-instance, local Windows transport. The client uses ordinary blocking I/O on
//! its IPC thread. The supervisor uses a byte-mode, nonblocking server handle.
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::mem::{size_of, size_of_val};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{from_mut, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::{
    Foundation::{
        ERROR_INSUFFICIENT_BUFFER, ERROR_NO_DATA, ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING,
        INVALID_HANDLE_VALUE,
    },
    Security::{
        ACL_REVISION, AddAccessAllowedAce, GetTokenInformation, InitializeAcl,
        InitializeSecurityDescriptor, SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR,
        SetSecurityDescriptorDacl, TOKEN_GROUPS, TOKEN_QUERY, TokenLogonSid,
    },
    Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_WRITE_DATA,
        PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, SYNCHRONIZE, WriteFile,
    },
    System::{
        Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId,
            GetNamedPipeServerProcessId, PIPE_NOWAIT, PIPE_READMODE_BYTE,
            PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PeekNamedPipe,
        },
        SystemServices::SECURITY_DESCRIPTOR_REVISION,
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

pub const PIPE_PREFIX: &str = r"\\.\pipe\lesportal-";
const CLIENT_ACCESS: u32 = FILE_READ_DATA | FILE_WRITE_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
const RETRY: Duration = Duration::from_millis(10);

fn check_api(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn check_name(name: &str) -> io::Result<()> {
    let suffix = name.strip_prefix(PIPE_PREFIX).unwrap_or("");
    if suffix.is_empty()
        || suffix.len() > 64
        || !suffix.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "无效的本地管道名",
        ));
    }
    Ok(())
}

/// Connect only to the local pipe created by the expected Host process.
pub fn connect_client(name: &str, expected_host: u32) -> io::Result<File> {
    check_name(name)?;
    let file = OpenOptions::new()
        .access_mode(CLIENT_ACCESS)
        .security_qos_flags(SECURITY_IDENTIFICATION)
        .open(name)?;
    let mut server_pid = 0;
    // The file keeps the client handle alive while querying its peer.
    check_api(unsafe { GetNamedPipeServerProcessId(file.as_raw_handle(), &mut server_pid) })?;
    if server_pid != expected_host {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "管道服务端 PID 不匹配",
        ));
    }
    Ok(file)
}

pub fn client_has_data(file: &File) -> io::Result<bool> {
    available(file)
}

fn available(pipe: &impl AsRawHandle) -> io::Result<bool> {
    let mut bytes = 0;
    check_api(unsafe {
        PeekNamedPipe(
            pipe.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            &mut bytes,
            null_mut(),
        )
    })?;
    Ok(bytes > 0)
}

pub struct Server(OwnedHandle);

impl Server {
    pub fn create(name: &str) -> io::Result<Self> {
        check_name(name)?;
        let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        // All output buffers are aligned for their Win32 types. The token, group
        // buffer and ACL outlive creation; the kernel copies the security descriptor.
        unsafe {
            let mut raw_token = null_mut();
            check_api(OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_QUERY,
                &mut raw_token,
            ))?;
            let token = OwnedHandle::from_raw_handle(raw_token);
            let mut length = 0;
            GetTokenInformation(
                token.as_raw_handle(),
                TokenLogonSid,
                null_mut(),
                0,
                &mut length,
            );
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32)
                || (length as usize) < size_of::<TOKEN_GROUPS>()
            {
                return Err(error);
            }
            let mut buffer = vec![0usize; (length as usize).div_ceil(size_of::<usize>())];
            check_api(GetTokenInformation(
                token.as_raw_handle(),
                TokenLogonSid,
                buffer.as_mut_ptr().cast(),
                length,
                &mut length,
            ))?;
            let groups = &*buffer.as_ptr().cast::<TOKEN_GROUPS>();
            if groups.GroupCount != 1 {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "无法识别当前登录会话",
                ));
            }
            // One ACL header, one access-allowed ACE and one SID (at most 68 bytes).
            let mut acl_buffer = [0u32; 32];
            let acl = acl_buffer.as_mut_ptr().cast();
            check_api(InitializeAcl(
                acl,
                size_of_val(&acl_buffer) as u32,
                ACL_REVISION,
            ))?;
            check_api(AddAccessAllowedAce(
                acl,
                ACL_REVISION,
                CLIENT_ACCESS,
                groups.Groups[0].Sid,
            ))?;
            let mut descriptor = SECURITY_DESCRIPTOR::default();
            let sd = from_mut(&mut descriptor).cast();
            check_api(InitializeSecurityDescriptor(
                sd,
                SECURITY_DESCRIPTOR_REVISION,
            ))?;
            check_api(SetSecurityDescriptorDacl(sd, 1, acl, 0))?;
            let attrs = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            };
            let handle = CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                65536,
                65536,
                0,
                &attrs,
            );
            if handle == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(OwnedHandle::from_raw_handle(handle)))
        }
    }

    pub fn connected_to(&self, expected_pid: u32) -> io::Result<bool> {
        // On a nonblocking instance, the first success means "listening".
        // ERROR_PIPE_CONNECTED is the state in which the peer can be queried.
        if unsafe { ConnectNamedPipe(self.0.as_raw_handle(), null_mut()) } != 0 {
            return Ok(false);
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error().map(|n| n as u32) {
            Some(ERROR_PIPE_LISTENING) => return Ok(false),
            Some(ERROR_PIPE_CONNECTED) => {}
            _ => return Err(error),
        }
        let mut pid = 0;
        check_api(unsafe { GetNamedPipeClientProcessId(self.0.as_raw_handle(), &mut pid) })?;
        if pid != expected_pid {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "管道客户端与启动的进程不匹配",
            ));
        }
        Ok(true)
    }

    pub fn has_data(&self) -> io::Result<bool> {
        available(&self.0)
    }

    pub fn until<'a>(&'a self, deadline: Instant, stopping: &'a AtomicBool) -> TimedIo<'a> {
        TimedIo {
            server: self,
            deadline,
            stopping,
        }
    }
}

/// Every partial read/write shares the original frame deadline. A stalled
/// peer cannot keep the supervisor alive with an occasional byte.
pub struct TimedIo<'a> {
    server: &'a Server,
    deadline: Instant,
    stopping: &'a AtomicBool,
}

impl TimedIo<'_> {
    fn check(&self) -> io::Result<()> {
        if self.stopping.load(Ordering::Acquire) {
            // read_exact/write_all retry Interrupted, so use a terminal error.
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "会话正在关闭",
            ));
        }
        if Instant::now() >= self.deadline {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "IPC 帧收发超时"));
        }
        Ok(())
    }
}

impl Read for TimedIo<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            self.check()?;
            let mut count = 0;
            let ok = unsafe {
                ReadFile(
                    self.server.0.as_raw_handle(),
                    buf.as_mut_ptr(),
                    buf.len().min(u32::MAX as usize) as u32,
                    &mut count,
                    null_mut(),
                )
            };
            if ok != 0 {
                return Ok(count as usize);
            }
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_NO_DATA as i32) {
                return Err(error);
            }
            thread::sleep(RETRY);
        }
    }
}

impl Write for TimedIo<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            self.check()?;
            let mut count = 0;
            check_api(unsafe {
                WriteFile(
                    self.server.0.as_raw_handle(),
                    buf.as_ptr(),
                    buf.len().min(u32::MAX as usize) as u32,
                    &mut count,
                    null_mut(),
                )
            })?;
            if count > 0 {
                return Ok(count as usize);
            }
            thread::sleep(RETRY);
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
