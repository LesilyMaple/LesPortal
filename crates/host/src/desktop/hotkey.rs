//! Correlate a registered WM_HOTKEY with the foreground observed before that key was routed.
use super::selection::{self, Stamp};
use std::{
    cell::Cell,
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
    foreground: Option<super::foreground::ForegroundTarget>,
    previous: super::foreground::Previous,
}

struct Registered {
    chords: BTreeMap<(u32, u32), i32>,
    foreground_targets: BTreeSet<i32>,
    last: Option<Press>,
}

static REGISTERED: Mutex<Registered> = Mutex::new(Registered {
    chords: BTreeMap::new(),
    foreground_targets: BTreeSet::new(),
    last: None,
});

pub(super) fn set_foreground_targets(ids: BTreeSet<i32>) {
    REGISTERED.lock().unwrap().foreground_targets = ids;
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

thread_local! {
    static LAUNCH_ESCAPE_DOWN: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn key_event(message: u32, info: &KBDLLHOOKSTRUCT) -> bool {
    if super::paste::chord::copy_event(info) {
        return false;
    }
    // If the launch was cancelled, consume only repeats and the matching
    // physical release, even if the plugin has since closed.
    if info.vkCode == u32::from(VK_ESCAPE)
        && info.flags & LLKHF_INJECTED == 0
        && LAUNCH_ESCAPE_DOWN.get()
    {
        if matches!(message, WM_KEYUP | WM_SYSKEYUP) {
            LAUNCH_ESCAPE_DOWN.set(false);
        }
        return true;
    }
    if super::shortcut_capture::key_event(message, info) {
        if matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN) {
            selection::note_input();
        }
        return true;
    }
    if info.vkCode == u32::from(VK_SPACE)
        && let Some(consume) = super::file_preview::space(message, info)
    {
        return consume;
    }
    if matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN) {
        key_down(info);
        // A registered shortcut has already pinned its target. Ordinary
        // keystrokes may clear a selection or change documents in one HWND.
        if !matches!(
            info.vkCode as u16,
            VK_CONTROL
                | VK_LCONTROL
                | VK_RCONTROL
                | VK_MENU
                | VK_LMENU
                | VK_RMENU
                | VK_SHIFT
                | VK_LSHIFT
                | VK_RSHIFT
                | VK_LWIN
                | VK_RWIN
        ) {
            selection::clear_drag();
        }
        if info.vkCode == u32::from(VK_SPACE) {
            // A transient loss of focus can clear the cached view. A later
            // press must be able to recover even without another focus event.
            super::file_preview::refresh(false);
        } else {
            super::file_preview::refresh_if_active();
        }
    }
    false
}

// Give shortcut capture and a live wheel gesture priority over a pending
// launch. Do not capture a modifier chord, injected input or an existing hold.
pub(super) fn launch_escape(message: u32, info: &KBDLLHOOKSTRUCT) -> bool {
    if message != WM_KEYDOWN
        || info.vkCode != u32::from(VK_ESCAPE)
        || info.flags & LLKHF_INJECTED != 0
        || [VK_ESCAPE, VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN]
            .into_iter()
            .any(|vk| unsafe { GetAsyncKeyState(i32::from(vk)) < 0 })
        || !super::foreground::cancel_cold_start(info.time)
    {
        return false;
    }
    LAUNCH_ESCAPE_DOWN.set(true);
    true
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
    let foreground = (!ambiguous && keys.foreground_targets.contains(&registration))
        .then(|| super::foreground::ForegroundTarget::for_hotkey(vk as u16));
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
        foreground,
        previous,
    });
}

pub(super) fn take(
    id: i32,
    time: u32,
) -> (
    Option<Target>,
    Option<super::foreground::ForegroundTarget>,
    super::foreground::Previous,
) {
    take_press(id, time).map_or_else(
        || (None, None, super::foreground::Previous::current()),
        |press| (press.target, press.foreground, press.previous),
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
    if code == HC_ACTION as i32 && l != 0 {
        let info = unsafe { &*(l as *const KBDLLHOOKSTRUCT) };
        if key_event(w as u32, info) || launch_escape(w as u32, info) {
            return 1;
        }
    }
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, w, l) }
}
