//! Window-local notifications only. Fast owns SetCapture/ReleaseCapture. Its
//! element mouse-move callbacks stop at the hitbox, which small pins can
//! leave between two frames. Never move the window from a window procedure.
use crate::{geometry::Pt, native};
use async_channel::{Receiver, Sender};
use std::{cell::Cell, rc::Rc};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    UI::{
        Input::KeyboardAndMouse::{GetCapture, GetKeyState, VK_LBUTTON},
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{
            SPI_SETWORKAREA, WM_CANCELMODE, WM_CAPTURECHANGED, WM_DISPLAYCHANGE, WM_DPICHANGED,
            WM_KILLFOCUS, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCDESTROY, WM_SETTINGCHANGE,
        },
    },
};

type Origin = (f64, f64);

pub(super) struct PinInput {
    drag: Cell<Option<(Pt, Origin)>>,
    pending: Cell<Option<Origin>>,
    layout_changed: Cell<bool>,
    wake: Sender<()>,
}

impl PinInput {
    pub(super) fn new() -> (Rc<Self>, Receiver<()>) {
        let (wake, updates) = async_channel::bounded(1);
        let input = Self {
            drag: Cell::new(None),
            pending: Cell::new(None),
            layout_changed: Cell::new(false),
            wake,
        };
        (Rc::new(input), updates)
    }

    pub(super) fn attach(self: &Rc<Self>, hwnd: HWND) -> Result<(), String> {
        let data = Rc::into_raw(self.clone());
        // The subclass is installed once on this pin's UI thread. It owns
        // one reference until WM_NCDESTROY, or we reclaim it on failure.
        if unsafe { SetWindowSubclass(hwnd, Some(pin_proc), 1, data as usize) } == 0 {
            unsafe { drop(Rc::from_raw(data)) };
            return Err("无法跟踪钉图窗口".into());
        }
        Ok(())
    }

    pub(super) fn begin(&self, hwnd: HWND, origin: Origin) {
        if unsafe { GetCapture() } == hwnd {
            self.drag.set(Some((native::cursor(), origin)));
        }
    }

    pub(super) fn dragging(&self) -> bool {
        self.drag.get().is_some()
    }

    pub(super) fn take_position(&self) -> Option<Origin> {
        self.pending.take()
    }

    pub(super) fn take_layout_change(&self) -> bool {
        self.layout_changed.take()
    }

    pub(super) fn reset(&self) {
        self.drag.set(None);
        self.pending.set(None);
    }

    fn request_layout_check(&self) {
        self.layout_changed.set(true);
        let _ = self.wake.try_send(());
    }

    fn interrupt(&self) {
        if self.drag.take().is_some() {
            self.pending.set(None);
            // A drag may have crossed into a gap just before capture was lost.
            self.request_layout_check();
        }
    }

    fn motion(&self, hwnd: HWND, released: bool) {
        let Some((start, origin)) = self.drag.get() else {
            return;
        };
        if unsafe { GetCapture() != hwnd || (!released && GetKeyState(i32::from(VK_LBUTTON)) >= 0) }
        {
            self.interrupt();
            return;
        }
        let p = native::cursor();
        self.pending.set(Some((
            origin.0 + f64::from(p.x - start.x),
            origin.1 + f64::from(p.y - start.y),
        )));
        if released {
            // Fast will release capture before dispatching its MouseUp.
            // Keep this final sample through that WM_CAPTURECHANGED.
            self.drag.set(None);
        }
        let _ = self.wake.try_send(());
    }
}

unsafe extern "system" fn pin_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    let ptr = data as *const PinInput;
    if msg == WM_NCDESTROY {
        unsafe {
            RemoveWindowSubclass(hwnd, Some(pin_proc), id);
            drop(Rc::from_raw(ptr));
        }
    } else {
        // Only use this reference before forwarding the possibly reentrant message.
        let input = unsafe { &*ptr };
        match msg {
            WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE
                if msg != WM_SETTINGCHANGE || wparam == SPI_SETWORKAREA as usize =>
            {
                input.request_layout_check();
            }
            WM_MOUSEMOVE => input.motion(hwnd, false),
            WM_LBUTTONUP => input.motion(hwnd, true),
            WM_CAPTURECHANGED | WM_CANCELMODE | WM_KILLFOCUS => input.interrupt(),
            _ => {}
        }
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}
