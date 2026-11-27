//! Metadata used to reject a delayed selection read after the user changes its target.
use std::{
    cell::RefCell,
    ptr::null_mut,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use windows_sys::Win32::{
    Foundation::HWND,
    System::SystemInformation::GetTickCount,
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        Controls::EM_GETSEL,
        Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
        WindowsAndMessaging::*,
    },
};

static REVISION: AtomicU64 = AtomicU64::new(0);
static WATCHING: AtomicBool = AtomicBool::new(false);
static HOOKS_RUNNING: AtomicBool = AtomicBool::new(false);
static LEFT_HELD: AtomicBool = AtomicBool::new(false);
thread_local! {
    // Out-of-context WinEvents are delivered on the thread that installed the observer.
    static TRAY: RefCell<Weak<TrayWatch>> = const { RefCell::new(Weak::new()) };
}

pub(super) struct Observer(Vec<HWINEVENTHOOK>);

impl Observer {
    pub(super) fn start() -> Option<Self> {
        let mut observer = Self(Vec::new());
        for (first, last) in [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_OBJECT_DESTROY, EVENT_OBJECT_DESTROY),
            (EVENT_OBJECT_FOCUS, EVENT_OBJECT_SELECTIONWITHIN),
            (EVENT_OBJECT_VALUECHANGE, EVENT_OBJECT_VALUECHANGE),
            (
                EVENT_OBJECT_TEXTSELECTIONCHANGED,
                EVENT_OBJECT_TEXTSELECTIONCHANGED,
            ),
        ] {
            let hook = unsafe {
                SetWinEventHook(
                    first,
                    last,
                    null_mut(),
                    Some(changed),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                )
            };
            if hook.is_null() {
                return None;
            }
            observer.0.push(hook);
        }
        REVISION.fetch_add(1, Ordering::SeqCst);
        WATCHING.store(true, Ordering::SeqCst);
        Some(observer)
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        TRAY.with_borrow_mut(|current| {
            if let Some(watch) = std::mem::take(current).upgrade() {
                watch.valid.store(false, Ordering::Release);
            }
        });
        WATCHING.store(false, Ordering::SeqCst);
        REVISION.fetch_add(1, Ordering::SeqCst);
        for hook in self.0.drain(..) {
            unsafe { UnhookWinEvent(hook) };
        }
    }
}

unsafe extern "system" fn changed(
    _: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    _: i32,
    _: i32,
    _: u32,
    time: u32,
) {
    TRAY.with_borrow(|watch| {
        if let Some(watch) = watch.upgrade()
            && (time.wrapping_sub(watch.started) as i32) >= 0
        {
            watch.observe(event, hwnd);
        }
    });
    if matches!(event, EVENT_OBJECT_DESTROY | EVENT_OBJECT_VALUECHANGE) {
        return;
    }
    let mut foreground_pid = 0;
    let mut event_pid = 0;
    if event == EVENT_SYSTEM_FOREGROUND
        || unsafe {
            GetWindowThreadProcessId(GetForegroundWindow(), &mut foreground_pid) != 0
                && GetWindowThreadProcessId(hwnd, &mut event_pid) != 0
                && event_pid == foreground_pid
        }
    {
        REVISION.fetch_add(1, Ordering::SeqCst);
    }
}

/// Selection and element changes from the original application matter across a
/// tray menu. Normal menu keystrokes and the menu taking focus do not.
pub(super) struct TrayWatch {
    pub stamp: Stamp,
    valid: AtomicBool,
    native_range: NativeSelection,
    started: u32,
}

impl TrayWatch {
    pub fn start(stamp: Stamp) -> Arc<Self> {
        let started = unsafe { GetTickCount() };
        let native_range = native_edit_range(stamp.focus as HWND);
        let current = stamp.current();
        let watch = Arc::new(Self {
            stamp,
            valid: AtomicBool::new(current),
            native_range,
            started,
        });
        TRAY.with_borrow_mut(|current| {
            if let Some(old) = current.upgrade() {
                old.valid.store(false, Ordering::Release);
            }
            *current = Arc::downgrade(&watch);
        });
        watch
    }

    fn observe(&self, event: u32, hwnd: HWND) {
        let root = self.stamp.window as HWND;
        let focus = self.stamp.focus as HWND;
        let changed = match event {
            EVENT_SYSTEM_FOREGROUND => !self.permitted_foreground(hwnd),
            EVENT_OBJECT_DESTROY => hwnd == focus || hwnd == root,
            EVENT_OBJECT_FOCUS => hwnd != focus && unsafe { IsChild(root, hwnd) } != 0,
            // A provider can report a UIA child change against its native container.
            _ => hwnd == root || hwnd == focus || unsafe { IsChild(focus, hwnd) } != 0,
        };
        if changed {
            self.valid.store(false, Ordering::Release);
        }
    }

    fn permitted_foreground(&self, hwnd: HWND) -> bool {
        let mut pid = 0;
        hwnd as usize == self.stamp.window
            || (unsafe { GetWindowThreadProcessId(hwnd, &mut pid) } != 0
                && pid == std::process::id())
    }

    pub fn native_range(&self) -> NativeSelection {
        self.native_range
    }

    pub fn focus(&self) -> usize {
        self.stamp.focus
    }

    pub fn current(&self) -> bool {
        let mut pid = 0;
        let mut focus_pid = 0;
        let root = self.stamp.window as HWND;
        let focus = self.stamp.focus as HWND;
        self.valid.load(Ordering::Acquire)
            && WATCHING.load(Ordering::Acquire)
            && self.permitted_foreground(unsafe { GetForegroundWindow() })
            && unsafe { GetWindowThreadProcessId(root, &mut pid) } == self.stamp.thread
            && pid == self.stamp.pid
            && unsafe { GetWindowThreadProcessId(focus, &mut focus_pid) } != 0
            && focus_pid == pid
            && (focus == root || unsafe { IsChild(root, focus) } != 0)
            && match self.native_range {
                NativeSelection::Range(_) => native_edit_range(focus) == self.native_range,
                NativeSelection::Unavailable => true,
                NativeSelection::Protected => false,
            }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum NativeSelection {
    Protected,
    Range(u32),
    Unavailable,
}

fn is_native_edit(hwnd: HWND) -> bool {
    let mut name = [0_u16; 32];
    let len = unsafe { GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32) };
    let name = String::from_utf16_lossy(&name[..len.max(0) as usize]);
    [
        "Edit",
        "RichEdit",
        "RichEdit20A",
        "RichEdit20W",
        "RICHEDIT50W",
    ]
    .iter()
    .any(|class| name.eq_ignore_ascii_case(class))
}

fn native_edit_range(hwnd: HWND) -> NativeSelection {
    if !is_native_edit(hwnd) {
        return NativeSelection::Unavailable;
    }
    if unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } & ES_PASSWORD as isize != 0 {
        return NativeSelection::Protected;
    }
    // Passing no pointers asks for packed selection offsets, never the body.
    // Larger offsets have no lossless packed form and use the UIA range path.
    let mut offsets = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            hwnd,
            EM_GETSEL,
            0,
            0,
            SMTO_BLOCK | SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
            8,
            &mut offsets,
        )
    };
    let pair = offsets as u32;
    if ok != 0 && pair != u32::MAX && (pair >> 16) > (pair & 0xffff) {
        NativeSelection::Range(pair)
    } else {
        NativeSelection::Unavailable
    }
}

pub(super) fn hooks_running(running: bool) {
    HOOKS_RUNNING.store(running, Ordering::SeqCst);
    LEFT_HELD.store(false, Ordering::Relaxed);
    REVISION.fetch_add(1, Ordering::SeqCst);
}

pub(super) fn pointer_message(message: u32) {
    let changed = match message {
        WM_LBUTTONDOWN => {
            LEFT_HELD.store(true, Ordering::Relaxed);
            true
        }
        WM_LBUTTONUP => LEFT_HELD.swap(false, Ordering::Relaxed),
        WM_MOUSEMOVE => LEFT_HELD.load(Ordering::Relaxed),
        WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => true,
        _ => false,
    };
    if changed {
        note_input();
    }
}

pub(super) fn note_input() {
    if WATCHING.load(Ordering::Relaxed) {
        REVISION.fetch_add(1, Ordering::SeqCst);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Stamp {
    pub window: usize,
    pub pid: u32,
    thread: u32,
    focus: usize,
    caret: usize,
    caret_rect: [i32; 4],
    revision: u64,
    fallback_input: Option<u32>,
}

pub(super) fn revision() -> u64 {
    REVISION.load(Ordering::SeqCst)
}

impl Stamp {
    #[cfg(test)]
    pub(super) fn for_test_window(hwnd: HWND) -> Self {
        let mut pid = 0;
        let thread = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        assert_ne!(thread, 0);
        Self {
            window: hwnd as usize,
            pid,
            thread,
            focus: hwnd as usize,
            caret: 0,
            caret_rect: [0; 4],
            revision: revision(),
            fallback_input: None,
        }
    }

    pub(super) fn ensure_readable(self) -> Result<(), String> {
        let focus = self.focus as HWND;
        if unsafe { GetWindowLongPtrW(focus, GWL_STYLE) } & ES_PASSWORD as isize != 0
            && is_native_edit(focus)
        {
            return Err(lesportal_ui::zh!("context.protected").into());
        }
        Ok(())
    }

    pub(super) fn pin(window: usize, pid: u32, revision: u64) -> Option<Self> {
        if !WATCHING.load(Ordering::SeqCst) {
            return None;
        }
        let hwnd = window as HWND;
        let mut actual_pid = 0;
        let thread = unsafe { GetWindowThreadProcessId(hwnd, &mut actual_pid) };
        if thread == 0 || actual_pid != pid || unsafe { GetForegroundWindow() } != hwnd {
            return None;
        }
        let mut gui = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetGUIThreadInfo(thread, &mut gui) } == 0 || gui.hwndFocus.is_null() {
            return None;
        }
        let rect = gui.rcCaret;
        // The wheel's input hooks distinguish ordinary pointer travel from a selection drag.
        // When unavailable, reject any new input instead of trusting an unchecked selection.
        let fallback_input = if HOOKS_RUNNING.load(Ordering::SeqCst) {
            None
        } else {
            let mut last = LASTINPUTINFO {
                cbSize: size_of::<LASTINPUTINFO>() as u32,
                dwTime: 0,
            };
            if unsafe { GetLastInputInfo(&mut last) } == 0 {
                return None;
            }
            Some(last.dwTime)
        };
        (revision == REVISION.load(Ordering::SeqCst)).then_some(Self {
            window,
            pid,
            thread,
            focus: gui.hwndFocus as usize,
            caret: gui.hwndCaret as usize,
            caret_rect: [rect.left, rect.top, rect.right, rect.bottom],
            revision,
            fallback_input,
        })
    }

    // A low-level keyboard hook runs before Windows updates the last input time.
    pub(super) fn note_trigger_input(&mut self, time: u32) {
        if self.fallback_input.is_some() {
            self.fallback_input = Some(time);
        }
    }

    pub(super) fn current(self) -> bool {
        Self::pin(self.window, self.pid, self.revision) == Some(self)
    }
}
