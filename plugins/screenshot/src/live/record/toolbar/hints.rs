//! Kit tooltips paint inside their window. Give the two icon buttons a native
//! tooltip outside the 38-DIP bar, using their actual GPUI hit rectangles.
use crate::{geometry::Area, native};
use gpui_kit::{Bounds, Pixels, Window};
use std::ptr::null_mut;
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    UI::{Controls::*, WindowsAndMessaging::*},
};

#[derive(PartialEq)]
struct Buttons {
    pause: Option<Area>,
    stop: Option<Area>,
    paused: bool,
}

#[derive(Default)]
pub(in crate::live::record) struct ToolbarHints {
    buttons: Option<Buttons>,
    owned: Option<(HWND, HWND)>,
}

impl ToolbarHints {
    pub(super) fn set(
        &mut self,
        w: &Window,
        pause: Bounds<Pixels>,
        stop: Bounds<Pixels>,
        paused: bool,
        can_pause: bool,
        can_stop: bool,
    ) {
        let physical = |r: Bounds<Pixels>| {
            let r = r.to_device_pixels(w.scale_factor());
            Area::new(r.origin.x.0, r.origin.y.0, r.size.width.0, r.size.height.0)
        };
        let buttons = Buttons {
            pause: can_pause.then(|| physical(pause)),
            stop: can_stop.then(|| physical(stop)),
            paused,
        };
        if self.buttons.as_ref() == Some(&buttons) {
            return;
        }
        self.clear();
        if can_stop {
            let owner = native::hwnd(w);
            self.owned = create(owner, &buttons).map(|tip| (owner, tip));
        }
        self.buttons = Some(buttons);
    }

    pub(super) fn clear(&mut self) {
        self.buttons = None;
        if let Some((owner, tip)) = self.owned.take() {
            // Windows can already have destroyed this owned popup with its bar.
            unsafe {
                if GetWindow(tip, GW_OWNER) == owner {
                    DestroyWindow(tip);
                }
            }
        }
    }
}

impl Drop for ToolbarHints {
    fn drop(&mut self) {
        self.clear();
    }
}

fn create(owner: HWND, buttons: &Buttons) -> Option<HWND> {
    unsafe {
        let classes = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_BAR_CLASSES,
        };
        if InitCommonControlsEx(&classes) == 0 {
            return None;
        }
        let tip = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            TOOLTIPS_CLASSW,
            null_mut(),
            WS_POPUP | TTS_ALWAYSTIP | TTS_NOPREFIX,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            owner,
            null_mut(),
            null_mut(),
            null_mut(),
        );
        if tip.is_null() {
            return None;
        }
        // System placement can flip into the recording near a screen edge.
        // Only expose this extra HWND when Windows can exclude it from capture.
        native::protect(tip);
        if !crate::live::excluded_from_capture(tip) {
            DestroyWindow(tip);
            return None;
        }
        let pause = if buttons.paused {
            windows_sys::w!("继续")
        } else {
            windows_sys::w!("暂停")
        };
        for (id, rect, text) in [
            (1, buttons.pause, pause),
            (2, buttons.stop, windows_sys::w!("停止")),
        ] {
            let Some(rect) = rect else { continue };
            let info = TTTOOLINFOW {
                // Both the inbox (v5) and themed (v6) common controls accept
                // the V2 size. This plugin does not require a v6 manifest.
                cbSize: std::mem::offset_of!(TTTOOLINFOW, lpReserved) as u32,
                uFlags: TTF_SUBCLASS | TTF_CENTERTIP | TTF_TRANSPARENT,
                hwnd: owner,
                uId: id,
                rect: RECT {
                    left: rect.x,
                    top: rect.y,
                    right: rect.right(),
                    bottom: rect.bottom(),
                },
                lpszText: text.cast_mut(),
                ..Default::default()
            };
            if SendMessageW(tip, TTM_ADDTOOLW, 0, (&raw const info) as isize) == 0 {
                DestroyWindow(tip);
                return None;
            }
        }
        Some(tip)
    }
}
