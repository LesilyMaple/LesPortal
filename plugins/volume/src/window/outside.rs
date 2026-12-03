//! A non-activating surface (for example taskbar whitespace) can receive a click
//! without changing the foreground window. Keep a single "outside" bit while open.
use std::{
    cell::OnceCell,
    io,
    ptr::{null, null_mut},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};
use windows_sys::Win32::{
    Foundation::{LPARAM, LRESULT, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::WindowsAndMessaging::*,
};

struct Target {
    hwnd: u64,
    host: u32,
    clicked: Arc<AtomicBool>,
}
thread_local! { static TARGET: OnceCell<Target> = const { OnceCell::new() }; }

unsafe extern "system" fn mouse(code: i32, message: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && message == WM_LBUTTONDOWN as usize {
        TARGET.with(|cell| {
            let Some(target) = cell.get() else { return };
            let p = unsafe { (*(lparam as *const MSLLHOOKSTRUCT)).pt };
            let root = unsafe { GetAncestor(WindowFromPoint(p), GA_ROOT) };
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(root, &mut pid) };
            // Opening or selecting an item in the Host panel is itself a potential
            // toggle. Regular Host windows are dealt with by the foreground check.
            if root as usize as u64 != target.hwnd && pid != target.host {
                target.clicked.store(true, Ordering::Release);
            }
        });
    }
    unsafe { CallNextHookEx(null_mut(), code, message, lparam) }
}

pub(super) struct Watch {
    thread: u32,
    join: Option<JoinHandle<()>>,
    clicked: Arc<AtomicBool>,
}
impl Watch {
    pub(super) fn start(hwnd: u64, host: u32) -> io::Result<Self> {
        let clicked = Arc::new(AtomicBool::new(false));
        let target = Target {
            hwnd,
            host,
            clicked: clicked.clone(),
        };
        let (ready, result) = mpsc::channel();
        // Keep GPUI layout, icon lookups and Core Audio out of the system input path.
        let join = thread::Builder::new()
            .name("mixer-outside-click".into())
            .spawn(move || {
                let _ = TARGET.with(|cell| cell.set(target));
                unsafe {
                    let mut msg = MSG::default();
                    PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);
                    let hook =
                        SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), GetModuleHandleW(null()), 0);
                    if hook.is_null() {
                        let _ = ready.send(Err(io::Error::last_os_error()));
                        return;
                    }
                    if ready.send(Ok(GetCurrentThreadId())).is_ok() {
                        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                            DispatchMessageW(&msg);
                        }
                    }
                    UnhookWindowsHookEx(hook);
                }
            })?;
        let thread = result.recv().map_err(io::Error::other)??;
        Ok(Self {
            thread,
            join: Some(join),
            clicked,
        })
    }
    pub(super) fn clicked(&self) -> bool {
        self.clicked.swap(false, Ordering::AcqRel)
    }
}
impl Drop for Watch {
    fn drop(&mut self) {
        if unsafe { PostThreadMessageW(self.thread, WM_QUIT, 0, 0) } != 0
            && let Some(join) = self.join.take()
        {
            let _ = join.join();
        }
    }
}
