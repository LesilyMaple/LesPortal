use super::{Previous, front, observe, observe::Stamp};
use crate::desktop::paste::Target;
use std::sync::{Arc, Mutex};

/// Kept in the Host from the physical trigger through the current user action.
/// The window property pins the external HWND; the observer also catches a
/// trip to another window followed by a return to exactly the same HWND.
#[derive(Clone, Debug)]
pub(crate) struct ForegroundTarget {
    previous: Previous,
    target: Result<Target, (&'static str, Option<u32>)>,
    surface: Arc<Mutex<Surface>>,
    trigger_key: Option<u16>,
}

#[derive(Debug, Default)]
struct Surface {
    tray: Option<(usize, Stamp)>,
    hwnd: usize,
    released: Option<Stamp>,
    retired: bool,
    lost: bool,
}

impl ForegroundTarget {
    pub(crate) fn capture() -> Self {
        let previous = Previous::current();
        Self {
            target: if observe::observable(previous.stamp) {
                Target::pin_foreground(previous.hwnd, previous.pid)
            } else {
                Err(("HISTORY_LOST", None))
            },
            previous,
            surface: Default::default(),
            trigger_key: None,
        }
    }

    pub(crate) fn for_hotkey(key: u16) -> Self {
        Self {
            trigger_key: Some(key),
            ..Self::capture()
        }
    }

    pub(crate) fn trigger_key(&self) -> Option<u16> {
        self.trigger_key
    }

    pub(crate) fn target(&self) -> Result<&Target, (&'static str, Option<u32>)> {
        self.target.as_ref().map_err(|err| *err)
    }

    pub(crate) fn present(&self, hwnd: usize) {
        let mut surface = self.surface.lock().unwrap();
        surface.lost |= hwnd == 0 || surface.hwnd != 0;
        surface.hwnd = hwnd;
    }

    /// TrackPopupMenu explicitly foregrounds its owner before opening the
    /// palette. Only that HWND is part of this tray invocation.
    pub(crate) fn open_tray(&self, hwnd: usize) {
        self.surface.lock().unwrap().tray = Some((hwnd, Stamp::now()));
    }

    pub(crate) fn release(&self, hwnd: usize) {
        let mut surface = self.surface.lock().unwrap();
        surface.lost |= surface.hwnd != hwnd || hwnd == 0 || front() != hwnd;
        surface.released = Some(Stamp::now());
    }

    pub(crate) fn retire(&self) {
        self.surface.lock().unwrap().retired = true;
    }

    pub(crate) fn guard(&self) -> Result<bool, &'static str> {
        let previous = self.previous;
        if !observe::observable(previous.stamp) {
            return Err("HISTORY_LOST");
        }
        let mut surface = self.surface.lock().unwrap();
        let current = front();
        let mut saw_tray = false;
        let mut saw_surface = false;
        let mut returned = false;
        let retained = observe::all_since(previous.stamp, |event| {
            if event.hwnd == surface.hwnd && surface.hwnd != 0 && !returned {
                saw_surface = true;
                return true;
            }
            if !saw_surface
                && surface
                    .tray
                    .is_some_and(|(hwnd, start)| event.hwnd == hwnd && event.follows(start))
            {
                saw_tray = true;
                return true;
            }
            if event.hwnd != previous.hwnd || event.thread != previous.thread {
                return false;
            }
            if saw_surface {
                returned = true;
                return surface.released.is_some_and(|stamp| event.follows(stamp));
            }
            !saw_tray
        });
        if surface.lost || !retained {
            return Err("TARGET_CHANGED");
        }
        if surface.hwnd == 0 {
            if previous.matches(current) {
                return Ok(true);
            }
        } else if current == surface.hwnd && !returned || current == 0 && surface.released.is_some()
        {
            return Ok(false);
        } else if previous.matches(current) && surface.released.is_some() {
            // Wait for the event hook to corroborate both transitions. A
            // foreground read alone can race an out-of-context notification.
            return Ok(surface.retired && returned);
        }
        surface.lost = true;
        Err("TARGET_CHANGED")
    }
}
