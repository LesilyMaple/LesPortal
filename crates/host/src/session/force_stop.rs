use std::io;
use std::os::windows::io::{AsHandle, AsRawHandle, OwnedHandle};
use std::time::Instant;

use windows_sys::Win32::{
    Foundation::{WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{GetExitCodeProcess, TerminateProcess, WaitForSingleObject},
};

use super::EXIT_GRACE;

// Distinguish an explicit uninstall from a natural exit or the Host shutdown fallback.
const UNINSTALL_EXIT_CODE: u32 = 0x4c50_0001;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ForceStopState {
    Requested,
    Stopped,
    Exited,
    Failed(String),
}

pub(super) struct ForceProcess {
    handle: OwnedHandle,
    issued: Option<Instant>,
}

impl ForceProcess {
    pub(super) fn from_child(child: &impl AsHandle) -> io::Result<Self> {
        Ok(Self {
            handle: child.as_handle().try_clone_to_owned()?,
            issued: None,
        })
    }

    pub(super) fn exit_state(&self, code: u32) -> ForceStopState {
        if self.issued.is_some() && code == UNINSTALL_EXIT_CODE {
            ForceStopState::Stopped
        } else {
            ForceStopState::Exited
        }
    }

    pub(super) fn observed_exit(&self) -> io::Result<Option<ForceStopState>> {
        let handle = self.handle.as_raw_handle();
        match unsafe { WaitForSingleObject(handle, 0) } {
            WAIT_TIMEOUT => Ok(None),
            WAIT_OBJECT_0 => {
                let mut code = 0;
                if unsafe { GetExitCodeProcess(handle, &mut code) } == 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(Some(self.exit_state(code)))
                }
            }
            WAIT_FAILED => Err(io::Error::last_os_error()),
            _ => Err(io::Error::other("无法识别进程的等待状态")),
        }
    }

    pub(super) fn request(&mut self) -> io::Result<ForceStopState> {
        if let Some(state) = self.observed_exit()? {
            return Ok(state);
        }
        // Use only this session's duplicated Child handle; no PID lookup for termination.
        if unsafe { TerminateProcess(self.handle.as_raw_handle(), UNINSTALL_EXIT_CODE) } == 0 {
            let error = io::Error::last_os_error();
            return self.observed_exit()?.ok_or(error);
        }
        self.issued = Some(Instant::now());
        Ok(ForceStopState::Requested)
    }

    pub(super) fn poll(&self) -> io::Result<Option<ForceStopState>> {
        if let Some(state) = self.observed_exit()? {
            return Ok(Some(state));
        }
        if self.issued.is_some_and(|at| at.elapsed() >= EXIT_GRACE) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "仍未观察到该进程退出",
            ));
        }
        Ok(None)
    }
}
