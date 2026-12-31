use super::{KeyUse, hotkey::FallbackHook, parse_key};
use async_channel::{Receiver, Sender};
use lesportal_ui::zh;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::{Rc, Weak},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*};

type Outcome = Result<Option<String>, String>;

static WATCHING_KEYS: AtomicBool = AtomicBool::new(false);
static STATE: Mutex<State> = Mutex::new(State {
    observers: 0,
    session: None,
    cancelled: BTreeMap::new(),
});

struct State {
    observers: usize,
    session: Option<Session>,
    cancelled: BTreeMap<u32, CancelledKey>,
}

struct CancelledKey {
    owner: usize,
    started: u64,
    released: Option<u64>,
}

struct Session {
    owner: usize,
    mode: CaptureMode,
    started: u64,
    reply: Sender<Outcome>,
    held: BTreeSet<u32>,
    outcome: Option<Outcome>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CaptureMode {
    Trigger(KeyUse),
    Application,
    ApplicationWithSystemKeys,
}

impl State {
    fn update_watch(&self) {
        WATCHING_KEYS.store(
            self.session.is_some() || self.cancelled.values().any(|key| key.released.is_none()),
            Ordering::Release,
        );
    }

    fn finish(&mut self, outcome: Outcome) {
        if let Some(session) = self.session.take() {
            // A cancelled physical press can still auto-repeat after the UI lets go.
            for vk in session.held {
                self.cancelled.insert(
                    vk,
                    CancelledKey {
                        owner: session.owner,
                        started: session.started,
                        released: None,
                    },
                );
            }
            self.update_watch();
            let _ = session.reply.try_send(outcome);
        }
    }
}

pub(crate) struct ShortcutCapture {
    reply: Sender<Outcome>,
    // Fields drop after ShortcutCapture::drop releases STATE. Uninstalling the
    // hook drops its KeyboardObserver, which also locks STATE.
    _trace_hook: Option<Rc<FallbackHook>>,
}

impl ShortcutCapture {
    fn trace_hook() -> Result<Rc<FallbackHook>, String> {
        thread_local! {
            // Two controls can hand off recording before the previous guard
            // drops. Only the UI guards keep the shared hook alive.
            static HOOK: RefCell<Weak<FallbackHook>> = const { RefCell::new(Weak::new()) };
        }
        if let Some(hook) = HOOK.with_borrow(Weak::upgrade) {
            return Ok(hook);
        }
        let hook = Rc::new(
            FallbackHook::install().ok_or_else(|| zh!("keys.captureUnavailable").to_owned())?,
        );
        HOOK.set(Rc::downgrade(&hook));
        Ok(hook)
    }

    pub(crate) fn start(
        window: &gpui_kit::Window,
        usage: KeyUse,
    ) -> Result<(Self, Receiver<Outcome>), String> {
        Self::start_capture(window, CaptureMode::Trigger(usage))
    }

    pub(crate) fn start_app_chord(
        window: &gpui_kit::Window,
        supports_system_keys: bool,
    ) -> Result<(Self, Receiver<Outcome>), String> {
        let mode = if supports_system_keys {
            CaptureMode::ApplicationWithSystemKeys
        } else {
            CaptureMode::Application
        };
        Self::start_capture(window, mode)
    }

    fn start_capture(
        window: &gpui_kit::Window,
        mode: CaptureMode,
    ) -> Result<(Self, Receiver<Outcome>), String> {
        let Ok(RawWindowHandle::Win32(native)) =
            HasWindowHandle::window_handle(window).map(|h| h.as_raw())
        else {
            return Err(zh!("keys.captureInactive").into());
        };
        let owner = native.hwnd.get() as usize;
        // Installation also locks STATE. Acquire the guard first and recheck
        // the foreground below before admitting the new session.
        let trace_hook = if crate::installation::tracing_import() {
            if unsafe { GetForegroundWindow() } as usize != owner {
                return Err(zh!("keys.captureInactive").into());
            }
            Some(Self::trace_hook()?)
        } else {
            None
        };
        let mut state = STATE.lock().unwrap();
        if state.observers == 0 {
            return Err(zh!("keys.captureUnavailable").into());
        }
        if unsafe { GetForegroundWindow() } as usize != owner {
            return Err(zh!("keys.captureInactive").into());
        }
        state.finish(Ok(None));
        let (reply, received) = async_channel::bounded(1);
        state.session = Some(Session {
            owner,
            mode,
            started: unsafe { GetTickCount64() },
            reply: reply.clone(),
            held: BTreeSet::new(),
            outcome: None,
        });
        state.update_watch();
        Ok((
            Self {
                reply,
                _trace_hook: trace_hook,
            },
            received,
        ))
    }
}

impl Drop for ShortcutCapture {
    fn drop(&mut self) {
        let mut state = STATE.lock().unwrap();
        if state
            .session
            .as_ref()
            .is_some_and(|s| s.reply.same_channel(&self.reply))
        {
            state.finish(Ok(None));
        }
    }
}

/// Kept for the lifetime of either the wheel keyboard hook or its fallback.
pub(super) struct KeyboardObserver;

impl KeyboardObserver {
    pub(super) fn installed() -> Self {
        STATE.lock().unwrap().observers += 1;
        Self
    }
}

impl Drop for KeyboardObserver {
    fn drop(&mut self) {
        let mut state = STATE.lock().unwrap();
        state.observers -= 1;
        if state.observers == 0 {
            state.finish(Err(zh!("keys.captureUnavailable").into()));
            state.cancelled.clear();
            state.update_watch();
        }
    }
}

fn pressed(key: u16) -> bool {
    unsafe { GetAsyncKeyState(i32::from(key)) < 0 }
}

fn physical_chord(vk: u32, ctrl: bool, alt: bool, shift: bool, usage: KeyUse) -> Outcome {
    let key = match u16::try_from(vk).ok() {
        Some(key @ (VK_0..=VK_9 | VK_A..=VK_Z)) => char::from(key as u8).to_string(),
        Some(key @ VK_F1..=VK_F11) => format!("F{}", key - VK_F1 + 1),
        Some(VK_SPACE) => "Space".into(),
        Some(VK_RETURN) => "Enter".into(),
        Some(VK_ESCAPE) => "Escape".into(),
        Some(VK_UP) => "Up".into(),
        Some(VK_DOWN) => "Down".into(),
        Some(VK_LEFT) => "Left".into(),
        Some(VK_RIGHT) => "Right".into(),
        _ => return Err(zh!("keys.supportedKeys").into()),
    };
    let mut parts = Vec::new();
    for (down, label) in [(ctrl, "Ctrl"), (alt, "Alt"), (shift, "Shift")] {
        if down {
            parts.push(label);
        }
    }
    parts.push(&key);
    parse_key(&parts.join("+"), usage).map(|(name, _, _)| Some(name))
}

fn event_tick(time: u32) -> u64 {
    let now = unsafe { GetTickCount64() };
    now.saturating_sub(u64::from((now as u32).wrapping_sub(time)))
}

// A repeat forwarded to another foreground window may post our global WM_HOTKEY.
// Filter only this Host's route, including a notification dequeued after release.
pub(super) fn cancelled_hotkey(vk: u32, time: u32) -> bool {
    let mut state = STATE.lock().unwrap();
    let Some(key) = state.cancelled.get(&vk) else {
        return false;
    };
    let tick = event_tick(time);
    if key.released.is_some_and(|end| tick > end) {
        state.cancelled.remove(&vk);
        return false;
    }
    tick >= key.started
}

pub(super) fn key_event(message: u32, info: &KBDLLHOOKSTRUCT) -> bool {
    if !WATCHING_KEYS.load(Ordering::Acquire) || info.flags & LLKHF_INJECTED != 0 {
        return false;
    }
    let down = matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN);
    if !down && !matches!(message, WM_KEYUP | WM_SYSKEYUP) {
        return false;
    }
    let mut state = STATE.lock().unwrap();
    let vk = info.vkCode;
    if state.session.is_none()
        && !state
            .cancelled
            .get(&vk)
            .is_some_and(|key| key.released.is_none())
    {
        return false;
    }
    let foreground = unsafe { GetForegroundWindow() } as usize;
    if state
        .session
        .as_ref()
        .is_some_and(|s| foreground != s.owner)
    {
        state.finish(Ok(None));
    }
    if let Some(key) = state
        .cancelled
        .get_mut(&vk)
        .filter(|k| k.released.is_none())
    {
        let own_window = key.owner == foreground;
        if !down {
            key.released = Some(event_tick(info.time));
            state.update_watch();
        }
        // Outside the recording window the physical event belongs to its new recipient.
        return own_window && !(down && (pressed(VK_LWIN) || pressed(VK_RWIN)));
    }
    let Some(session) = state.session.as_mut() else {
        return false;
    };
    let system_keys = session.mode == CaptureMode::ApplicationWithSystemKeys;
    let holding_win =
        session.held.contains(&u32::from(VK_LWIN)) || session.held.contains(&u32::from(VK_RWIN));
    if matches!(
        vk as u16,
        VK_SHIFT
            | VK_LSHIFT
            | VK_RSHIFT
            | VK_CONTROL
            | VK_LCONTROL
            | VK_RCONTROL
            | VK_MENU
            | VK_LMENU
            | VK_RMENU
    ) {
        if holding_win && down {
            session.outcome = Some(Err("Win 只支持单独发送。".into()));
        }
        return false;
    }
    if matches!(vk as u16, VK_LWIN | VK_RWIN) && !system_keys {
        return false;
    }
    if !down {
        if !session.held.remove(&vk) {
            return false;
        }
        if session.held.is_empty() {
            let result = session.outcome.take().unwrap_or(Ok(None));
            state.finish(result);
        }
        return true;
    }
    let ctrl = pressed(VK_CONTROL);
    let alt = pressed(VK_MENU);
    let shift = pressed(VK_SHIFT);
    // Keep navigation available in trigger and older plugin recorders. A Win press
    // captured by this session must stay paired with its physical release.
    let forward_tab = vk == u32::from(VK_TAB)
        && (matches!(session.mode, CaptureMode::Trigger(_))
            || (alt && (!system_keys || ctrl || shift)));
    if !holding_win && (forward_tab || pressed(VK_LWIN) || pressed(VK_RWIN)) {
        state.finish(Ok(None));
        return false;
    }
    if session.outcome.is_some() {
        if session.held.insert(vk) {
            session.outcome = Some(Err(zh!("keys.singleKey").into()));
        }
        return true;
    }
    // The activating Enter/Space might still be repeating from the focused button.
    if pressed(vk as u16) {
        return true;
    }
    session.outcome = Some(if vk == u32::from(VK_ESCAPE) && !ctrl && !alt && !shift {
        Ok(None)
    } else if let CaptureMode::Trigger(usage) = session.mode {
        physical_chord(vk, ctrl, alt, shift, usage)
    } else {
        lesportal_protocol::AppChord::new(vk as u16, ctrl, alt, shift)
            .map(|chord| Some(chord.to_string()))
    });
    session.held.insert(vk);
    true
}
