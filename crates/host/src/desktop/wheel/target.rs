use super::{
    context,
    geometry::{Geometry, Point, dip},
    replay::Endpoint,
};
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    Security::*,
    System::{SystemServices::MK_RBUTTON, Threading::*},
    UI::{HiDpi::*, WindowsAndMessaging::*},
};

fn integrity(process: HANDLE) -> Option<u32> {
    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let _token = OwnedHandle::from_raw_handle(token);
        let mut needed = 0;
        GetTokenInformation(token, TokenIntegrityLevel, null_mut(), 0, &mut needed);
        if !(1..=8192).contains(&needed) {
            return None;
        }
        // TOKEN_MANDATORY_LABEL contains a pointer and needs pointer alignment.
        let mut buf = vec![0usize; (needed as usize).div_ceil(size_of::<usize>())];
        if GetTokenInformation(
            token,
            TokenIntegrityLevel,
            buf.as_mut_ptr().cast(),
            needed,
            &mut needed,
        ) == 0
        {
            return None;
        }
        let sid = (*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL)).Label.Sid;
        if IsValidSid(sid) == 0 {
            return None;
        }
        let count = *GetSidSubAuthorityCount(sid);
        if count == 0 {
            return None;
        }
        Some(*GetSidSubAuthority(sid, u32::from(count - 1)))
    }
}
pub(super) fn host_integrity() -> Option<u32> {
    integrity(unsafe { GetCurrentProcess() })
}
pub(super) struct ButtonMessage(u32, WPARAM, LPARAM);

#[derive(Clone, Copy, Debug)]
pub(super) struct TargetError {
    pub(super) stage: &'static str,
    pub(super) win32: Option<u32>,
    pub(super) stale: bool,
}

impl TargetError {
    fn failure(stage: &'static str) -> Self {
        Self {
            stage,
            win32: None,
            stale: false,
        }
    }

    fn os(stage: &'static str) -> Self {
        let code = unsafe { GetLastError() };
        Self {
            win32: (code != 0).then_some(code),
            ..Self::failure(stage)
        }
    }

    fn stale(stage: &'static str) -> Self {
        Self {
            stale: true,
            ..Self::failure(stage)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct MouseRecipient {
    pub(super) root: usize,
    pub(super) root_pid: u32,
    pub(super) child: usize,
    pub(super) child_pid: u32,
}

impl MouseRecipient {
    pub(super) fn at(point: Point) -> Option<Self> {
        Self::from_window(Target::capture_window().unwrap_or_else(|| Target::window_at(point)))
    }

    fn from_window(child: HWND) -> Option<Self> {
        let root = unsafe { GetAncestor(child, GA_ROOT) };
        let root_pid = window_pid(root)?;
        let child_pid = if child == root {
            root_pid
        } else {
            window_pid(child)?
        };
        Some(Self {
            root: root as usize,
            root_pid,
            child: child as usize,
            child_pid,
        })
    }
}

fn window_pid(hwnd: HWND) -> Option<u32> {
    let mut pid = 0;
    (unsafe { GetWindowThreadProcessId(hwnd, &mut pid) } != 0).then_some(pid)
}

fn permitted_process(pid: u32, ceiling: u32) -> Result<OwnedHandle, String> {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return Err(lesportal_ui::zh!("wheel.runtime.noRights").into());
    }
    let handle = unsafe { OwnedHandle::from_raw_handle(process) };
    if !integrity(process).is_some_and(|level| level <= ceiling) {
        return Err(lesportal_ui::zh!("wheel.runtime.privileged").into());
    }
    Ok(handle)
}

fn display_protected(root: HWND) -> bool {
    let mut affinity = 0;
    unsafe { GetWindowDisplayAffinity(root, &mut affinity) != 0 && affinity != 0 }
}

pub(super) struct Target {
    pub pid: u32,
    pub application: String,
    receiver: MouseRecipient,
    root_process: OwnedHandle,
    child_process: Option<OwnedHandle>,
    capture_hit: Option<HitSurface>,
    ceiling: u32,
}

// An open menu can own capture while the pointer is over an unrelated
// application. Keep the exact surface hit at DOWN and pin its additional PIDs.
struct HitSurface {
    receiver: MouseRecipient,
    _processes: Vec<OwnedHandle>,
}
impl Target {
    #[cfg(test)]
    pub(super) fn receiver(&self) -> MouseRecipient {
        self.receiver
    }

    pub fn hwnd(&self) -> HWND {
        self.receiver.root as HWND
    }

    pub fn at(p: Point, ceiling: u32, trace_id: usize) -> Result<Self, String> {
        let capture = Self::capture_window();
        let hit = Self::window_at(p);
        let receiver = MouseRecipient::from_window(capture.unwrap_or(hit))
            .ok_or(lesportal_ui::zh!("wheel.runtime.noTarget"))?;
        let mut target = Self::pin(receiver, ceiling, trace_id)?;
        if capture.is_some_and(|window| window != hit)
            && let Some(under_pointer) = MouseRecipient::from_window(hit)
        {
            target.capture_hit = target.pin_hit(under_pointer);
        }
        Ok(target)
    }

    fn pin(receiver: MouseRecipient, ceiling: u32, trace_id: usize) -> Result<Self, String> {
        super::timing::mark(trace_id, "press_window_found");
        let root_process = permitted_process(receiver.root_pid, ceiling)?;
        // A hosted child can belong to another process. Pin each distinct process
        // while this gesture can still deliver input to its original windows.
        let child_process = (receiver.child_pid != receiver.root_pid)
            .then(|| permitted_process(receiver.child_pid, ceiling))
            .transpose()?;
        super::timing::mark(trace_id, "press_integrity_checked");
        if display_protected(receiver.root as HWND) {
            return Err(lesportal_ui::zh!("wheel.runtime.protected").into());
        }
        super::timing::mark(trace_id, "press_affinity_checked");
        let application = context::process_name_from_handle(root_process.as_raw_handle())
            .ok_or(lesportal_ui::zh!("wheel.runtime.unknownApp"))?;
        let target = Self {
            pid: receiver.root_pid,
            application,
            receiver,
            root_process,
            child_process,
            capture_hit: None,
            ceiling,
        };
        if !target.same_recipient() {
            return Err(lesportal_ui::zh!("wheel.runtime.noTarget").into());
        }
        Ok(target)
    }
    fn pin_hit(&self, hit: MouseRecipient) -> Option<HitSurface> {
        if hit == self.receiver || display_protected(hit.root as HWND) {
            return None;
        }
        let pinned = |pid| pid == self.receiver.root_pid || pid == self.receiver.child_pid;
        let mut processes = Vec::new();
        if !pinned(hit.root_pid) {
            processes.push(permitted_process(hit.root_pid, self.ceiling).ok()?);
        }
        if hit.child_pid != hit.root_pid && !pinned(hit.child_pid) {
            processes.push(permitted_process(hit.child_pid, self.ceiling).ok()?);
        }
        if MouseRecipient::from_window(hit.child as HWND) != Some(hit) {
            return None;
        }
        Some(HitSurface {
            receiver: hit,
            _processes: processes,
        })
    }

    fn capture_window() -> Option<HWND> {
        unsafe {
            let mut info = GUITHREADINFO {
                cbSize: size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            (GetGUIThreadInfo(0, &mut info) != 0 && !info.hwndCapture.is_null())
                .then_some(info.hwndCapture)
        }
    }

    fn window_at(p: Point) -> HWND {
        unsafe { WindowFromPoint(POINT { x: p.0, y: p.1 }) }
    }
    pub fn still_at(&self, p: Point) -> bool {
        MouseRecipient::at(p) == Some(self.receiver)
    }
    pub fn valid(&self) -> bool {
        let permitted = |handle: &OwnedHandle| {
            integrity(handle.as_raw_handle()).is_some_and(|level| level <= self.ceiling)
        };
        window_pid(self.hwnd()) == Some(self.pid)
            && !display_protected(self.hwnd())
            && permitted(&self.root_process)
            && self.child_process.as_ref().is_none_or(permitted)
    }
    pub(super) fn native_surface(&self, at: Option<MouseRecipient>, stationary: bool) -> bool {
        let Some(at) = at else { return false };
        (at == self.receiver
            || (stationary
                && self
                    .capture_hit
                    .as_ref()
                    .is_some_and(|hit| at == hit.receiver)))
            && !display_protected(at.root as HWND)
    }

    fn activate_for_click(
        &self,
        hwnd: HWND,
        hit: usize,
        current: &impl Fn() -> bool,
        activated: impl FnOnce(),
    ) -> Result<bool, TargetError> {
        unsafe {
            let root = self.hwnd();
            if GetForegroundWindow() == root {
                return Ok(true);
            }
            if !current() {
                return Err(TargetError::stale("direct_superseded"));
            }
            let message = if hit == HTCLIENT as usize {
                WM_RBUTTONDOWN
            } else {
                WM_NCRBUTTONDOWN
            };
            let mut decision = 0;
            SetLastError(0);
            if SendMessageTimeoutW(
                hwnd,
                WM_MOUSEACTIVATE,
                root as usize,
                (((message << 16) | hit as u32) as i32) as isize,
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                20,
                &mut decision,
            ) == 0
            {
                return Err(TargetError::os("mouse_activate_query"));
            }
            match decision as u32 {
                MA_ACTIVATE | MA_ACTIVATEANDEAT => {
                    if !current() {
                        return Err(TargetError::stale("direct_superseded"));
                    }
                    if GetForegroundWindow() != root {
                        if SetForegroundWindow(root) == 0 {
                            return Err(TargetError::failure("foreground_activation"));
                        }
                        activated();
                    }
                }
                MA_NOACTIVATE | MA_NOACTIVATEANDEAT => {}
                _ => return Err(TargetError::failure("mouse_activate_response")),
            }
            Ok(matches!(decision as u32, MA_ACTIVATE | MA_NOACTIVATE))
        }
    }

    pub(super) fn recipient_valid(&self) -> bool {
        self.same_recipient() && self.valid()
    }

    fn same_recipient(&self) -> bool {
        MouseRecipient::from_window(self.receiver.child as HWND) == Some(self.receiver)
    }

    pub(super) fn post_button(&self, msg: &ButtonMessage) -> Result<(), TargetError> {
        if !self.same_recipient() {
            return Err(TargetError::stale("direct_recipient_changed"));
        }
        if unsafe { PostMessageW(self.receiver.child as HWND, msg.0, msg.1, msg.2) } == 0 {
            let stage = match msg.0 {
                WM_RBUTTONDOWN | WM_NCRBUTTONDOWN => "post_down",
                _ => "post_up",
            };
            return Err(TargetError::os(stage));
        }
        Ok(())
    }

    pub(super) fn directed_messages(
        &self,
        down: Endpoint,
        up: Endpoint,
        current: impl Fn() -> bool,
        activated: impl FnOnce(),
    ) -> Result<(Option<ButtonMessage>, ButtonMessage), TargetError> {
        fn packed(p: POINT) -> isize {
            ((p.x as u16 as u32) | ((p.y as u16 as u32) << 16)) as i32 as isize
        }
        unsafe {
            let hwnd = self.receiver.child as HWND;
            if !self.recipient_valid() {
                return Err(TargetError::stale("direct_recipient_changed"));
            }
            let mut start = POINT {
                x: down.point.0,
                y: down.point.1,
            };
            let mut end = POINT {
                x: up.point.0,
                y: up.point.1,
            };
            SetLastError(0);
            if PhysicalToLogicalPointForPerMonitorDPI(hwnd, &mut start) == 0
                || PhysicalToLogicalPointForPerMonitorDPI(hwnd, &mut end) == 0
            {
                return Err(TargetError::os("screen_to_logical"));
            }
            let mut hit = 0usize;
            SetLastError(0);
            if SendMessageTimeoutW(
                hwnd,
                WM_NCHITTEST,
                0,
                packed(start),
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                20,
                &mut hit,
            ) == 0
            {
                return Err(TargetError::os("hit_test"));
            }
            if hit as isize <= 0 {
                return Err(TargetError::failure("hit_test_result"));
            }
            if !current() {
                return Err(TargetError::stale("direct_superseded"));
            }
            let down_allowed = self.activate_for_click(hwnd, hit, &current, activated)?;
            if !current() || !self.recipient_valid() {
                return Err(TargetError::stale("direct_superseded"));
            }
            if hit != HTCLIENT as usize {
                return Ok((
                    down_allowed.then(|| ButtonMessage(WM_NCRBUTTONDOWN, hit, packed(start))),
                    ButtonMessage(WM_NCRBUTTONUP, hit, packed(end)),
                ));
            }
            let own = GetWindowDpiAwarenessContext(hwnd);
            SetLastError(0);
            let prev = SetThreadDpiAwarenessContext(own);
            if prev.is_null() {
                return Err(TargetError::os("dpi_context"));
            }
            SetLastError(0);
            let converted =
                ScreenToClient(hwnd, &mut start) != 0 && ScreenToClient(hwnd, &mut end) != 0;
            let error = (!converted).then(|| TargetError::os("screen_to_client"));
            SetThreadDpiAwarenessContext(prev);
            if let Some(error) = error {
                return Err(error);
            }
            Ok((
                down_allowed.then(|| {
                    ButtonMessage(
                        WM_RBUTTONDOWN,
                        down.keys | MK_RBUTTON as usize,
                        packed(start),
                    )
                }),
                ButtonMessage(WM_RBUTTONUP, up.keys, packed(end)),
            ))
        }
    }
}

pub(super) fn screen(p: Point, custom: Option<u16>, probe: HWND) -> Option<(Geometry, Point)> {
    unsafe {
        let monitor = MonitorFromPoint(POINT { x: p.0, y: p.1 }, MONITOR_DEFAULTTONULL);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if monitor.is_null() || GetMonitorInfoW(monitor, &mut info) == 0 {
            return None;
        }
        // GetDpiForWindow reflects the awareness of its HWND. The target may be
        // unaware or span displays. Place our own hidden PMv2 probe on the press monitor.
        if MonitorFromWindow(probe, MONITOR_DEFAULTTONULL) != monitor
            && SetWindowPos(
                probe,
                null_mut(),
                info.rcWork.left,
                info.rcWork.top,
                1,
                1,
                SWP_NOACTIVATE | SWP_NOZORDER,
            ) == 0
        {
            return None;
        }
        if MonitorFromWindow(probe, MONITOR_DEFAULTTONULL) != monitor {
            return None;
        }
        let dpi = GetDpiForWindow(probe);
        if dpi == 0 {
            return None;
        }
        let r = info.rcWork;
        let geometry = Geometry::place(p, [r.left, r.top, r.right, r.bottom], dpi)?;
        let threshold = match custom {
            Some(v) => Point(dip(i32::from(v), dpi), dip(i32::from(v), dpi)),
            None => Point(
                GetSystemMetricsForDpi(SM_CXDRAG, dpi).max(1),
                GetSystemMetricsForDpi(SM_CYDRAG, dpi).max(1),
            ),
        };
        Some((geometry, threshold))
    }
}

/// Desktop and folder windows share Explorer's PID with its notification area.
/// Unknown Shell surfaces still need the exact icon rectangle (including overflow).
pub(super) fn tray_surface(root: HWND, pid: u32) -> bool {
    unsafe {
        let shell = GetShellWindow();
        let mut shell_pid = 0;
        if root == shell || GetWindowThreadProcessId(shell, &mut shell_pid) == 0 || pid != shell_pid
        {
            return false;
        }
        let mut class = [0u16; 64];
        let len = GetClassNameW(root, class.as_mut_ptr(), class.len() as i32);
        let class = &class[..len as usize];
        !["Progman", "WorkerW", "CabinetWClass", "ExploreWClass"]
            .iter()
            .any(|name| class.iter().copied().eq(name.encode_utf16()))
    }
}

#[cfg(test)]
mod tests;
