//! Correlate a registered WM_HOTKEY with the foreground observed before that key was routed.
use super::selection::{self, Stamp};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Mutex,
    time::Instant,
};
use windows_sys::Win32::{
    Foundation::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

#[derive(Clone, Copy)]
pub(super) struct Target {
    pub window: usize,
    pub pid: u32,
    pub stamp: Option<Stamp>,
    pub captured: Instant,
}

impl Target {
    pub fn foreground() -> Option<Self> {
        let revision = selection::revision();
        let window = unsafe { GetForegroundWindow() };
        let mut pid = 0;
        if window.is_null()
            || unsafe { GetWindowThreadProcessId(window, &mut pid) } == 0
            || pid == std::process::id()
        {
            return None;
        }
        Some(Self {
            window: window as usize,
            pid,
            stamp: Stamp::pin(window as usize, pid, revision),
            captured: Instant::now(),
        })
    }
}

struct Press {
    registration: i32,
    time: u32,
    target: Option<Target>,
    chord: Option<super::foreground::ChordOrigin>,
    previous: super::foreground::Previous,
}

struct Registered {
    chords: BTreeMap<(u32, u32), i32>,
    chord_targets: BTreeSet<i32>,
    last: Option<Press>,
}

static REGISTERED: Mutex<Registered> = Mutex::new(Registered {
    chords: BTreeMap::new(),
    chord_targets: BTreeSet::new(),
    last: None,
});

pub(super) fn set_chord_targets(ids: BTreeSet<i32>) {
    REGISTERED.lock().unwrap().chord_targets = ids;
}

pub(super) fn registered_chord(modifiers: u32, vk: u16) -> bool {
    REGISTERED.try_lock().map_or(true, |keys| {
        keys.chords.contains_key(&(u32::from(vk), modifiers))
    })
}

pub(super) fn register(id: i32, modifiers: u32, vk: u32) {
    REGISTERED
        .lock()
        .unwrap()
        .chords
        .insert((vk, modifiers), id);
}

pub(super) fn unregister(ids: &BTreeSet<i32>) {
    if ids.is_empty() {
        return;
    }
    let mut keys = REGISTERED.lock().unwrap();
    keys.chords.retain(|_, current| !ids.contains(current));
    if keys
        .last
        .as_ref()
        .is_some_and(|p| ids.contains(&p.registration))
    {
        keys.last = None;
    }
}

pub(super) fn key_event(message: u32, info: &KBDLLHOOKSTRUCT) -> bool {
    if super::shortcut_capture::key_event(message, info) {
        if matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN) {
            selection::note_input();
        }
        return true;
    }
    if matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN) {
        key_down(info);
    }
    false
}

fn key_down(info: &KBDLLHOOKSTRUCT) {
    selection::note_input();
    let Ok(mut keys) = REGISTERED.try_lock() else {
        return;
    };
    let vk = info.vkCode;
    if keys.chords.range((vk, 0)..=(vk, u32::MAX)).next().is_none() {
        return;
    }
    let mut modifiers = 0;
    for (key, flag) in [
        (VK_CONTROL, MOD_CONTROL),
        (VK_MENU, MOD_ALT),
        (VK_SHIFT, MOD_SHIFT),
    ] {
        if unsafe { GetAsyncKeyState(key.into()) } < 0 {
            modifiers |= flag;
        }
    }
    let Some(&registration) = keys.chords.get(&(vk, modifiers)) else {
        return;
    };
    // A new press can supersede a queued one. Ambiguous timestamps never lend
    // one target to another activation. No text is read in the keyboard hook.
    let ambiguous = keys
        .last
        .as_ref()
        .is_some_and(|p| p.registration == registration && p.time == info.time);
    let previous = super::foreground::Previous::current();
    let chord = (!ambiguous && keys.chord_targets.contains(&registration))
        .then(|| super::foreground::ChordOrigin::for_hotkey(vk as u16));
    let target = if ambiguous {
        None
    } else {
        Target::foreground().map(|mut target| {
            if let Some(stamp) = &mut target.stamp {
                stamp.note_trigger_input(info.time);
            }
            target
        })
    };
    keys.last = Some(Press {
        registration,
        time: info.time,
        target,
        chord,
        previous,
    });
}

pub(super) fn take(id: i32, time: u32) -> (Option<Target>, Option<super::foreground::ChordOrigin>) {
    take_press(id, time).map_or((None, None), |press| (press.target, press.chord))
}

pub(super) fn take_panel(
    id: i32,
    time: u32,
) -> (
    Option<Target>,
    Option<super::foreground::ChordOrigin>,
    super::foreground::Previous,
) {
    take_press(id, time).map_or_else(
        || (None, None, super::foreground::Previous::current()),
        |press| (press.target, press.chord, press.previous),
    )
}

fn take_press(id: i32, time: u32) -> Option<Press> {
    let mut keys = REGISTERED.lock().unwrap();
    if keys
        .last
        .as_ref()
        .is_some_and(|p| p.registration == id && p.time == time)
    {
        keys.last.take()
    } else {
        None
    }
}

// Keep contextual hotkeys available if wheel initialization fails. In that mode
// Stamp also checks GetLastInputInfo because there is no wheel mouse hook.
pub(super) struct FallbackHook {
    hook: HHOOK,
    _capture: super::shortcut_capture::KeyboardObserver,
}

impl FallbackHook {
    pub fn install() -> Option<Self> {
        let hook = unsafe {
            SetWindowsHookExW(
                WH_KEYBOARD_LL,
                Some(observe_key),
                GetModuleHandleW(std::ptr::null()),
                0,
            )
        };
        (!hook.is_null()).then(|| Self {
            hook,
            _capture: super::shortcut_capture::KeyboardObserver::installed(),
        })
    }
}

impl Drop for FallbackHook {
    fn drop(&mut self) {
        unsafe { UnhookWindowsHookEx(self.hook) };
    }
}

unsafe extern "system" fn observe_key(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32
        && l != 0
        && key_event(w as u32, unsafe { &*(l as *const KBDLLHOOKSTRUCT) })
    {
        return 1;
    }
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, w, l) }
}
