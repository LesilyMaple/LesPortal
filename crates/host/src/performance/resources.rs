use crate::catalog::ProcessIdentity;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::{
    Foundation::{FILETIME, HANDLE, WAIT_TIMEOUT},
    System::{
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        Threading::{
            GetCurrentProcess, GetProcessHandleCount, GetProcessTimes, OpenProcess,
            PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        },
    },
};

#[derive(Default)]
struct Usage {
    private_bytes: u64,
    working_set_bytes: u64,
    handles: u64,
    cpu_ticks: u64,
}

impl Usage {
    fn value(&self) -> Value {
        json!({
            "private_bytes": self.private_bytes,
            "working_set_bytes": self.working_set_bytes,
            "handles": self.handles,
            "cpu_ms": self.cpu_ticks / 10_000,
        })
    }
}

fn ticks(time: FILETIME) -> u64 {
    (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
}

fn read(handle: HANDLE, expected_creation: Option<i64>) -> Option<Usage> {
    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    let size = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    let mut memory = PROCESS_MEMORY_COUNTERS_EX {
        cb: size,
        ..Default::default()
    };
    let mut handles = 0;
    // 用同一内核对象核对创建时间，读完后零等待确认进程仍存活。
    unsafe {
        if GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) == 0
            || expected_creation.is_some_and(|t| t <= 0 || t as u64 != ticks(created))
            || K32GetProcessMemoryInfo(handle, (&raw mut memory).cast(), size) == 0
            || GetProcessHandleCount(handle, &mut handles) == 0
            || WaitForSingleObject(handle, 0) != WAIT_TIMEOUT
        {
            return None;
        }
    }
    Some(Usage {
        private_bytes: memory.PrivateUsage as u64,
        working_set_bytes: memory.WorkingSetSize as u64,
        handles: u64::from(handles),
        cpu_ticks: ticks(kernel).saturating_add(ticks(user)),
    })
}

fn plugin(process: ProcessIdentity) -> Option<Usage> {
    let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
    let raw = unsafe { OpenProcess(access, 0, process.pid) };
    if raw.is_null() {
        return None;
    }
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    read(handle.as_raw_handle(), Some(process.creation_time))
}

pub(super) fn snapshot(sessions: impl Iterator<Item = ProcessIdentity>) -> Value {
    let host = read(unsafe { GetCurrentProcess() }, None);
    let mut seen = HashSet::new();
    let mut total = Usage::default();
    let mut sampled = 0usize;
    for process in sessions {
        if seen.insert((process.pid, process.creation_time))
            && let Some(usage) = plugin(process)
        {
            sampled += 1;
            total.private_bytes = total.private_bytes.saturating_add(usage.private_bytes);
            total.working_set_bytes = total
                .working_set_bytes
                .saturating_add(usage.working_set_bytes);
            total.handles = total.handles.saturating_add(usage.handles);
            total.cpu_ticks = total.cpu_ticks.saturating_add(usage.cpu_ticks);
        }
    }
    json!({
        "host": host.map(|usage| usage.value()),
        "plugins": {
            "sampled": sampled,
            "missing": seen.len() - sampled,
            "total": (sampled > 0).then(|| total.value()),
        },
    })
}
