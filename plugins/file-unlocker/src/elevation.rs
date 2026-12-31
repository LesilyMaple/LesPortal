//! Only reads the chosen target. Reuse the same login-restricted pipe and PID
//! checks as the host. No paths in arguments, no result files or privileged verbs.
use crate::scan::{self, Scan};
use lesportal_protocol::pipe::{PIPE_PREFIX, Server, connect_client};
use std::{
    io::{self, Read, Write},
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use windows_sys::Win32::{System::Threading::*, UI::Shell::*};

fn worker_io(pid: u32, name: &str) -> io::Result<()> {
    // The client cannot be used as an arbitrary privileged scanner by a
    // different executable that happens to know the pipe protocol.
    let parent = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if parent.is_null() {
        return Err(io::Error::last_os_error());
    }
    let parent = unsafe { OwnedHandle::from_raw_handle(parent) };
    let mut buf = vec![0u16; 32768];
    let mut len = buf.len() as u32;
    if unsafe { QueryFullProcessImageNameW(parent.as_raw_handle(), 0, buf.as_mut_ptr(), &mut len) }
        == 0
    {
        return Err(io::Error::last_os_error());
    }
    let path = PathBuf::from(std::ffi::OsString::from_wide(&buf[..len as usize]));
    if path != std::env::current_exe()? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut pipe = connect_client(name, pid)?;
    let target: PathBuf = serde_json::from_slice(&read(&mut pipe, 128 * 1024)?)?;
    let result = scan::scan(&target, &AtomicBool::new(false));
    let data = serde_json::to_vec(&result)?;
    pipe.write_all(&(data.len() as u32).to_le_bytes())?;
    pipe.write_all(&data)
}

pub fn worker() -> bool {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some("--inspect-elevated") {
        return false;
    }
    if let (Some(pid), Some(name)) = (args.next().and_then(|p| p.parse().ok()), args.next()) {
        let _ = worker_io(pid, &name);
    }
    true
}
fn read(mut r: impl Read, max: usize) -> io::Result<Vec<u8>> {
    let mut size = [0; 4];
    r.read_exact(&mut size)?;
    let size = u32::from_le_bytes(size) as usize;
    if size == 0 || size > max {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; size];
    r.read_exact(&mut bytes)?;
    Ok(bytes)
}

pub fn inspect(target: &Path, stop: &AtomicBool) -> Result<Scan, String> {
    let pid = std::process::id();
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let name = format!("{PIPE_PREFIX}{pid:x}-{nonce:x}");
    let server = Server::create(&name).map_err(|_| "无法建立本次复查通道")?;
    let exe = std::env::current_exe().map_err(|_| "无法定位当前插件")?;
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    let exe = wide(exe.to_str().ok_or("程序路径无效")?);
    let args = wide(&format!("--inspect-elevated {pid} {name}"));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
        lpVerb: windows_sys::w!("runas"),
        lpFile: exe.as_ptr(),
        lpParameters: args.as_ptr(),
        ..Default::default()
    };
    if stop.load(Ordering::Acquire)
        || unsafe { ShellExecuteExW(&mut info) } == 0
        || info.hProcess.is_null()
    {
        return Err("管理员复查已取消或未授权，保留原结果".into());
    }
    let child = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
    let worker = unsafe { GetProcessId(child.as_raw_handle()) };
    let deadline = Instant::now() + Duration::from_secs(45);
    let failed = "未能完成管理员复查，保留原结果";
    while !stop.load(Ordering::Acquire) && Instant::now() < deadline {
        if server.connected_to(worker).map_err(|_| failed)? {
            let mut io = server.until(deadline, stop);
            let data = serde_json::to_vec(target).map_err(|_| failed)?;
            io.write_all(&(data.len() as u32).to_le_bytes())
                .and_then(|_| io.write_all(&data))
                .map_err(|_| failed)?;
            let result: Result<Scan, String> =
                serde_json::from_slice(&read(&mut io, 16 * 1024 * 1024).map_err(|_| failed)?)
                    .map_err(|_| failed)?;
            let scan = result?;
            if !scan.elevated || scan.target != target {
                return Err(failed.into());
            }
            return Ok(scan);
        }
        if unsafe { WaitForSingleObject(child.as_raw_handle(), 25) } == 0 {
            break;
        }
    }
    Err(failed.into())
}
