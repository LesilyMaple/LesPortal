use super::{
    BLOCKED_GENERATION, blacklist, context,
    geometry::{Geometry, Point, dip},
    replay::Endpoint,
};
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::null_mut,
    sync::atomic::Ordering,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    Security::*,
    System::{SystemServices::MK_RBUTTON, Threading::*},
    UI::{HiDpi::*, WindowsAndMessaging::*},
};

pub(super) fn integrity(process: HANDLE) -> Option<u32> {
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
    pub(super) fn failure(stage: &'static str) -> Self {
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

fn permitted_process(pid: u32, ceiling: u32) -> Result<OwnedHandle, TargetError> {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return Err(TargetError::os("wheel_passthrough_process"));
    }
    let handle = unsafe { OwnedHandle::from_raw_handle(process) };
    if !integrity(process).is_some_and(|level| level <= ceiling) {
        return Err(TargetError::failure("wheel_passthrough_integrity"));
    }
    Ok(handle)
}

pub(in crate::desktop) fn copy_allowed(window: usize, pid: u32) -> bool {
    !display_protected(window as HWND)
        && host_integrity().is_some_and(|level| permitted_process(pid, level).is_ok())
}

fn display_protected(root: HWND) -> bool {
    let mut affinity = 0;
    unsafe { GetWindowDisplayAffinity(root, &mut affinity) != 0 && affinity != 0 }
}

pub(super) struct Target {
    pub pid: u32,
    pub application: String,
    pub(super) shell: Option<crate::desktop::file_preview::Focus>,
    blocked_generation: usize,
    receiver: MouseRecipient,
    root_process: OwnedHandle,
    child_process: Option<OwnedHandle>,
    capture_hit: Option<HitSurface>,
    ceiling: u32,
    pub(super) assisted: bool,
}

// An open menu can own capture while the pointer is over an unrelated
// application. Keep the exact surface hit at DOWN and pin its additional PIDs.
struct HitSurface {
    receiver: MouseRecipient,
    application: Option<String>,
    _processes: Vec<OwnedHandle>,
}
impl Target {
    pub(super) fn receiver(&self) -> MouseRecipient {
        self.receiver
    }

    pub fn hwnd(&self) -> HWND {
        self.receiver.root as HWND
    }

    pub(super) fn blacklisted(&self) -> bool {
        self.blacklisted_during(None)
    }

    pub(super) fn blacklisted_during(&self, relay: Option<&super::Relay>) -> bool {
        let canvas = relay
            .filter(|r| r.live() && r.native.get().is_some())
            .and_then(|r| r.hwnd.get().copied());
        self.blocked_generation != BLOCKED_GENERATION.load(Ordering::Acquire)
            || blacklist::wheel_blocked_during(Some(self.pid), canvas)
            || blacklist::blocks_wheel_for(&self.application)
            || self
                .capture_hit
                .as_ref()
                .and_then(|hit| hit.application.as_deref())
                .is_some_and(blacklist::blocks_wheel_for)
    }

    pub fn at(p: Point, ceiling: u32, trace_id: usize) -> Result<Self, TargetError> {
        let capture = Self::capture_window();
        let hit = Self::window_at(p);
        let receiver = MouseRecipient::from_window(capture.unwrap_or(hit))
            .ok_or_else(|| TargetError::failure("wheel_passthrough_no_target"))?;
        let mut target = Self::pin(receiver, ceiling, trace_id)?;
        if capture.is_some_and(|window| window != hit)
            && let Some(under_pointer) = MouseRecipient::from_window(hit)
        {
            target.capture_hit = target.pin_hit(under_pointer);
        }
        Ok(target)
    }

    // The helper and Host independently pin the same foreground surface. Never
    // extend the normal hook's ceiling, or admit a menu capturing another window.
    pub(super) fn assisted_at(p: Point) -> Result<Self, TargetError> {
        let mut target = Self::at(p, 0x3000, 0)?;
        if target.hwnd() != unsafe { GetForegroundWindow() }
            || Self::window_at(p) != target.receiver.child as HWND
            || integrity(target.root_process.as_raw_handle()) != Some(0x3000)
        {
            return Err(TargetError::failure("wheel_helper_target_changed"));
        }
        target.assisted = true;
        Ok(target)
    }

    fn pin(receiver: MouseRecipient, ceiling: u32, trace_id: usize) -> Result<Self, TargetError> {
        let blocked_generation = BLOCKED_GENERATION.load(Ordering::Acquire);
        super::timing::mark(trace_id, "press_window_found");
        let root_process = permitted_process(receiver.root_pid, ceiling)?;
        // A hosted child can belong to another process. Pin each distinct process
        // while this gesture can still deliver input to its original windows.
        let child_process = (receiver.child_pid != receiver.root_pid)
            .then(|| permitted_process(receiver.child_pid, ceiling))
            .transpose()?;
        super::timing::mark(trace_id, "press_integrity_checked");
        if display_protected(receiver.root as HWND) {
            return Err(TargetError::failure("wheel_passthrough_protected"));
        }
        super::timing::mark(trace_id, "press_affinity_checked");
        let application = context::process_name_from_handle(root_process.as_raw_handle())
            .ok_or_else(|| TargetError::failure("wheel_passthrough_unknown_app"))?;
        let target = Self {
            pid: receiver.root_pid,
            application,
            shell: None,
            blocked_generation,
            receiver,
            root_process,
            child_process,
            capture_hit: None,
            ceiling,
            assisted: false,
        };
        if !target.same_recipient() {
            return Err(TargetError::failure("wheel_passthrough_target_changed"));
        }
        Ok(target)
    }
    fn pin_hit(&self, hit: MouseRecipient) -> Option<HitSurface> {
        if hit == self.receiver || display_protected(hit.root as HWND) {
            return None;
        }
        let pinned = |pid| pid == self.receiver.root_pid || pid == self.receiver.child_pid;
        let mut processes = Vec::new();
        let application = if hit.root_pid == self.pid {
            None
        } else if hit.root_pid == self.receiver.child_pid {
            context::process_name_from_handle(self.child_process.as_ref()?.as_raw_handle())
        } else {
            let process = permitted_process(hit.root_pid, self.ceiling).ok()?;
            let name = context::process_name_from_handle(process.as_raw_handle());
            processes.push(process);
            name
        };
        if hit.child_pid != hit.root_pid && !pinned(hit.child_pid) {
            processes.push(permitted_process(hit.child_pid, self.ceiling).ok()?);
        }
        if MouseRecipient::from_window(hit.child as HWND) != Some(hit) {
            return None;
        }
        Some(HitSurface {
            receiver: hit,
            application,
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

    // Do not leak a right-button release to an active menu or capturing app.
    pub(super) fn check_canvas_hit(p: Point, canvas: usize) -> Result<(), &'static str> {
        let hwnd = canvas as HWND;
        let mut info = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            if GetGUIThreadInfo(0, &mut info) == 0 {
                return Err("gui_unavailable");
            }
            if !info.hwndCapture.is_null() {
                return Err("mouse_capture");
            }
            if !info.hwndMenuOwner.is_null() {
                return Err("active_menu");
            }
            if IsWindowVisible(hwnd) == 0 {
                return Err("canvas_hidden");
            }
            if GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT != 0 {
                return Err("canvas_transparent");
            }
            if window_pid(hwnd) != Some(std::process::id()) {
                return Err("canvas_owner");
            }
            if Self::window_at(p) != hwnd {
                return Err("canvas_miss");
            }
        }
        Ok(())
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
            && (!self.assisted || self.hwnd() == unsafe { GetForegroundWindow() })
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

pub(super) enum ShellSurface {
    Application,
    Desktop,
    Taskbar,
    OtherShell,
}

impl ShellSurface {
    pub(super) fn scene(&self) -> Option<&'static str> {
        use crate::catalog::wheel::{DESKTOP_SCENE, TASKBAR_SCENE};
        match self {
            Self::Desktop => Some(DESKTOP_SCENE),
            Self::Taskbar => Some(TASKBAR_SCENE),
            _ => None,
        }
    }

    // Unknown Shell surfaces can host an overflow icon. The existing tray
    // policy still checks the actual icon rectangle before taking input.
    pub(super) fn may_contain_tray(&self) -> bool {
        matches!(self, Self::Taskbar | Self::OtherShell)
    }
}

pub(super) fn shell_surface(root: HWND, pid: u32) -> ShellSurface {
    let shell = unsafe { GetShellWindow() };
    if shell.is_null() || window_pid(shell) != Some(pid) {
        return ShellSurface::Application;
    }
    if root == shell {
        return ShellSurface::Desktop;
    }
    let mut class = [0u16; 64];
    let len = unsafe { GetClassNameW(root, class.as_mut_ptr(), class.len() as i32) };
    let is = |s: &str| class[..len as usize].iter().copied().eq(s.encode_utf16());
    if is("Shell_TrayWnd") || is("Shell_SecondaryTrayWnd") {
        ShellSurface::Taskbar
    } else if is("Progman") || is("WorkerW") {
        ShellSurface::Desktop
    } else if is("CabinetWClass") || is("ExploreWClass") {
        ShellSurface::Application
    } else {
        ShellSurface::OtherShell
    }
}

#[cfg(test)]
mod tests;
