use std::io;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle, RawHandle};

use windows_sys::Win32::{
    Foundation::{ERROR_INVALID_PARAMETER, FILETIME, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        WaitForSingleObject,
    },
};

/// 创建时间与 PID 共同标识被强停的运行实例。跨 Host 重启只查询该身份的退出状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProcessIdentity {
    pub pid: u32,
    pub creation_time: i64,
}

impl ProcessIdentity {
    pub(crate) fn from_handle(pid: u32, handle: BorrowedHandle<'_>) -> io::Result<Self> {
        Ok(Self {
            pid,
            creation_time: process_creation_time(handle.as_raw_handle())?,
        })
    }

    pub(crate) fn has_exited(&self) -> io::Result<bool> {
        if self.pid == 0 || self.creation_time <= 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "插件进程身份无效",
            ));
        }
        // 该查询句柄不具有终止权限。身份比较和退出观察使用同一内核对象。
        let raw = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                self.pid,
            )
        };
        if raw.is_null() {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
                return Ok(true); // 此非零 PID 已不存在。
            }
            return Err(error);
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        if process_creation_time(handle.as_raw_handle())? != self.creation_time {
            return Ok(true); // PID 已被另一个实例复用。
        }
        match unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            WAIT_FAILED => Err(io::Error::last_os_error()),
            _ => Err(io::Error::other("Windows 返回未知的进程等待状态")),
        }
    }
}

fn process_creation_time(handle: RawHandle) -> io::Result<i64> {
    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    if unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let ticks = (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime);
    i64::try_from(ticks)
        .ok()
        .filter(|value| *value > 0)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "插件进程创建时间无效"))
}
