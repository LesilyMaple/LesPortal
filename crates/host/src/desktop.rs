mod blacklist;
mod clipboard;
mod context;
pub(crate) mod file_preview;
pub(crate) mod foreground;
mod hotkey;
pub(crate) mod interaction;
mod panel_activation;
pub(crate) mod paste;
mod preferences;
mod selection;
mod shortcut_capture;
mod wheel;
use crate::catalog::activity::Binding;
use crate::library::{
    ActivityCommand, Command, CommandSender, ContextFields, LibraryState, SelectionTrigger,
};
pub(crate) use clipboard::{CopyError, copy_result};
pub(crate) use context::copy::history as copy_history;
pub(crate) use context::{PanelRequest, TargetContext, WindowTargets};
pub(crate) use panel_activation::{PanelActivation, PanelActivationError};
pub(crate) use preferences::{
    AppRule, BlacklistChange, BlacklistField, BlockedEntries, Change, CloseMode, HomeOrder,
    Navigation, Preferences, load_preferences, migrate, probe_system_chord, save_change,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
pub(crate) use shortcut_capture::ShortcutCapture;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};
pub(crate) use wheel::elevated::wheel_helper;
pub(crate) use wheel::geometry::{Geometry as WheelGeometry, Point as WheelPoint};
use windows_sys::Win32::{
    Foundation::*,
    System::{LibraryLoader::GetModuleHandleW, SystemInformation::GetTickCount64},
    UI::{
        HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
        Input::KeyboardAndMouse::*,
        Shell::*,
        WindowsAndMessaging::*,
    },
};

const CALLBACK: u32 = WM_APP + 51;
const HOST_ICON: windows_sys::core::PCWSTR = std::ptr::without_provenance(1);
const TRAY_ICON_ID: u32 = 1;
const OPEN_TRAY_MENU: u32 = WM_APP + 52;
const OPEN_FILE_PREVIEW: u32 = WM_APP + 53;
const TRAY_LIBRARY: usize = 1;
const TRAY_QUIT: usize = 2;
const TRAY_PANEL: usize = 3;
const SUBCLASS: usize = 0x4c50;
#[derive(Clone, PartialEq, Eq)]
enum Destination {
    Panel,
    Action(Binding, String, ContextFields),
}

struct RegisteredKey {
    chord: String,
    destination: Destination,
    since: u64,
    panel: Option<panel_activation::PanelHotkey>,
}

impl RegisteredKey {
    fn accepts(&self, message_time: u32) -> bool {
        registered_at(self.since, message_time)
    }
}

fn registered_at(since: u64, message_time: u32) -> bool {
    // WM_HOTKEY carries a 32-bit uptime timestamp. A message from the same
    // tick as a rebinding is ambiguous and must not invoke the new route.
    let now = unsafe { GetTickCount64() };
    let age = u64::from((now as u32).wrapping_sub(message_time));
    now.checked_sub(age).is_some_and(|time| time > since)
}

pub(crate) enum TrayCommand {
    Manage,
    Quit,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WheelFailure {
    Platform,
    Elevated,
    Replay,
    TargetBlocked,
    ContextPending,
    ContextInterrupted,
    InvalidSlot,
    Submit(crate::library::SubmissionFailure),
}

pub(crate) struct WheelNotice {
    /// Internal identity for notification consent and grouping only.
    pub plugin: Option<crate::catalog::TargetId>,
    pub kind: WheelFailure,
    pub reason: String,
}

impl WheelNotice {
    fn platform(reason: impl Into<String>) -> Self {
        Self::system(WheelFailure::Platform, reason)
    }

    fn system(kind: WheelFailure, reason: impl Into<String>) -> Self {
        Self {
            plugin: None,
            kind,
            reason: reason.into(),
        }
    }

    fn plugin(target: crate::catalog::TargetId, kind: WheelFailure, reason: String) -> Self {
        Self {
            plugin: Some(target),
            kind,
            reason,
        }
    }
}

struct Registration {
    tray: TrayGesture,
    open_panel: async_channel::Sender<PanelRequest>,
    prefs: Preferences,
    missing_keys: BTreeMap<String, Destination>,
    paused_keys: BTreeMap<String, Destination>,
    registration_failures: BTreeMap<String, Option<i32>>,
    key_errors: Vec<String>,
    commands: CommandSender,
    tray_commands: async_channel::Sender<TrayCommand>,
    keys: BTreeMap<i32, RegisteredKey>,
    icon: bool,
    explorer_restart: u32,
}

#[derive(Default)]
struct TrayGesture {
    pressed: Option<PanelRequest>,
    pending: Option<(POINT, PanelRequest)>,
    sequence: usize,
}

impl TrayGesture {
    fn press(&mut self, context: PanelRequest) {
        self.pending = None;
        self.pressed = Some(context);
    }

    fn queue(&mut self, point: POINT) -> Option<usize> {
        let context = self.pressed.take()?;
        self.sequence = self.sequence.wrapping_add(1);
        self.pending = Some((point, context));
        Some(self.sequence)
    }

    fn open(&mut self, sequence: usize) -> Option<(POINT, PanelRequest)> {
        if sequence != self.sequence {
            return None;
        }
        self.pending.take()
    }

    fn cancel(&mut self) {
        self.pressed = None;
        self.pending = None;
    }
}

thread_local! { static WINDOWS:RefCell<BTreeMap<usize,Registration>>=const {RefCell::new(BTreeMap::new())}; }

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyUse {
    Panel,
    Action,
    Navigation,
}

pub(crate) fn parse_key(value: &str, usage: KeyUse) -> Result<(String, u32, u32), String> {
    let mut modifiers = 0;
    let mut key = None;
    let mut name = String::new();
    for word in value.trim().to_ascii_uppercase().split('+').map(str::trim) {
        let modifier = match word {
            "CTRL" => MOD_CONTROL,
            "ALT" => MOD_ALT,
            "SHIFT" => MOD_SHIFT,
            _ => 0,
        };
        if modifier != 0 {
            if modifiers & modifier != 0 {
                return Err(lesportal_ui::zh!("keys.duplicateModifier").into());
            }
            modifiers |= modifier;
            continue;
        }
        let vk = if word.len() == 1 && word.as_bytes()[0].is_ascii_alphanumeric() {
            u32::from(word.as_bytes()[0])
        } else if let Some(n) = word
            .strip_prefix('F')
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|n| (1..=11).contains(n))
        {
            0x70 + n - 1
        } else {
            match word {
                "SPACE" => VK_SPACE.into(),
                "ENTER" => VK_RETURN.into(),
                "ESC" | "ESCAPE" => VK_ESCAPE.into(),
                "UP" => VK_UP.into(),
                "DOWN" => VK_DOWN.into(),
                "LEFT" => VK_LEFT.into(),
                "RIGHT" => VK_RIGHT.into(),
                _ => return Err(lesportal_ui::zh!("keys.supportedKeys").into()),
            }
        };
        if key.replace(vk).is_some() {
            return Err(lesportal_ui::zh!("keys.singleKey").into());
        }
        if (u32::from(VK_F1)..=u32::from(VK_F11)).contains(&vk) {
            name = format!("F{}", vk - u32::from(VK_F1) + 1);
            continue;
        }
        name = match word {
            "SPACE" => "Space",
            "ENTER" => "Enter",
            "ESC" | "ESCAPE" => "Escape",
            "UP" => "Up",
            "DOWN" => "Down",
            "LEFT" => "Left",
            "RIGHT" => "Right",
            other => other,
        }
        .into();
    }
    let key = key.ok_or(lesportal_ui::zh!("keys.missingKey"))?;
    // Only an explicit panel binding may replace the active window's Alt+Space menu.
    if (modifiers == MOD_ALT
        && (key == u32::from(VK_F4) || (key == u32::from(VK_SPACE) && usage != KeyUse::Panel)))
        || (modifiers == MOD_CONTROL && key == u32::from(VK_ESCAPE))
    {
        return Err(lesportal_ui::zh!("keys.reservedKey").into());
    }
    if usage != KeyUse::Navigation && modifiers & (MOD_CONTROL | MOD_ALT) == 0 {
        return Err(lesportal_ui::zh!("keys.modifierRequired").into());
    }
    let mut parts = Vec::new();
    for (flag, s) in [
        (MOD_CONTROL, "Ctrl"),
        (MOD_ALT, "Alt"),
        (MOD_SHIFT, "Shift"),
    ] {
        if modifiers & flag != 0 {
            parts.push(s)
        }
    }
    parts.push(&name);
    Ok((parts.join("+"), modifiers, key))
}

#[derive(Clone, Copy)]
struct PromptWindow {
    hwnd: usize,
    thread: u32,
    process: u32,
}

impl PromptWindow {
    fn capture(hwnd: HWND) -> Self {
        let mut process = 0;
        let thread = unsafe { GetWindowThreadProcessId(hwnd, &mut process) };
        Self {
            hwnd: hwnd as usize,
            thread,
            process,
        }
    }

    fn current(self) -> Option<HWND> {
        let hwnd = self.hwnd as HWND;
        let current = Self::capture(hwnd);
        (self.thread != 0 && current.thread == self.thread && current.process == self.process)
            .then_some(hwnd)
    }
}

pub(crate) struct PromptPresentation {
    target: Option<foreground::ForegroundTarget>,
    previous: PromptWindow,
    above: PromptWindow,
    hidden: bool,
    minimized: bool,
}
impl PromptPresentation {
    pub(crate) fn previous(&self) -> foreground::Previous {
        foreground::Previous::from_hwnd(
            self.previous.current().unwrap_or(std::ptr::null_mut()) as usize
        )
    }
}

pub(crate) struct Desktop {
    window: usize,
    wheel: Option<wheel::Driver>,
    _hotkey_fallback: Option<hotkey::FallbackHook>,
    foreground_observer: Option<foreground::Observer>,
    foreground_changes: (async_channel::Sender<usize>, async_channel::Receiver<usize>),
    blocked: std::cell::Cell<BlockedEntries>,
    selection_events: RefCell<Option<selection::Observer>>,
}
impl Desktop {
    pub(crate) fn install(
        window: &gpui_kit::Window,
        commands: CommandSender,
        tray_commands: async_channel::Sender<TrayCommand>,
        open_panel: async_channel::Sender<PanelRequest>,
        wheel_notices: async_channel::Sender<WheelNotice>,
        platform_dir: PathBuf,
    ) -> Option<Self> {
        let RawWindowHandle::Win32(native) = HasWindowHandle::window_handle(window).ok()?.as_raw()
        else {
            return None;
        };
        let hwnd = native.hwnd.get() as HWND;
        if unsafe { SetWindowSubclass(hwnd, Some(window_proc), SUBCLASS, 0) } == 0 {
            return None;
        }
        queue_window_icons(hwnd, unsafe { GetDpiForWindow(hwnd) });
        let observer = foreground::Observer::start(hwnd as usize);
        if observer.is_none() {
            let code = std::io::Error::last_os_error().raw_os_error();
            crate::plugin_process::host_log(format_args!(
                "event=foreground_observer_install_failed system_error={code:?}"
            ));
            crate::platform_log::record("foreground_observer_install_failed", None, code);
        }
        let msg: Vec<_> = "TaskbarCreated\0".encode_utf16().collect();
        let trace = crate::installation::tracing_import();
        let wheel = if trace {
            None
        } else {
            match wheel::Driver::start(
                hwnd as usize,
                commands.clone(),
                wheel_notices.clone(),
                platform_dir,
            ) {
                Ok(driver) => Some(driver),
                Err(reason) => {
                    let _ = wheel_notices.try_send(WheelNotice::platform(format!(
                        lesportal_ui::zh!("wheel.runtime.unavailable"),
                        reason
                    )));
                    None
                }
            }
        };
        let reg = Registration {
            tray: TrayGesture::default(),
            commands,
            tray_commands,
            open_panel,
            prefs: Preferences::default(),
            missing_keys: BTreeMap::new(),
            paused_keys: BTreeMap::new(),
            registration_failures: BTreeMap::new(),
            key_errors: Vec::new(),
            keys: BTreeMap::new(),
            icon: add_icon(hwnd),
            explorer_restart: unsafe { RegisterWindowMessageW(msg.as_ptr()) },
        };
        WINDOWS.with_borrow_mut(|m| m.insert(hwnd as usize, reg));
        interaction::set_desktop(true);
        Some(Self {
            window: hwnd as usize,
            _hotkey_fallback: if !trace && wheel.is_none() {
                hotkey::FallbackHook::install()
            } else {
                None
            },
            wheel,
            foreground_observer: observer,
            foreground_changes: async_channel::bounded(128),
            blocked: std::cell::Cell::default(),
            selection_events: RefCell::new(None),
        })
    }
    pub(crate) fn update_theme(&self, state: &LibraryState, theme: &gpui_kit::component::Theme) {
        if let Some(wheel) = &self.wheel {
            wheel.update(state, false, theme);
        }
    }

    pub(crate) fn sync(
        &self,
        state: &LibraryState,
        previous: &LibraryState,
        theme: &gpui_kit::component::Theme,
    ) -> Option<Vec<String>> {
        let blacklist_changed = previous.revision == 0
            || state.activity.desktop.app_blacklist != previous.activity.desktop.app_blacklist;
        if blacklist_changed {
            let blocked = blacklist::configure(
                &state.activity.desktop.app_blacklist,
                &self.foreground_changes.0,
            );
            self.blocked.set(blocked);
            if let Some(wheel) = &self.wheel {
                wheel.blacklist_changed(blocked.wheel);
            }
        }
        let catalog_changed = previous.revision == 0 || state.panel_index_changed(previous);
        let artwork_changed = !std::sync::Arc::ptr_eq(&previous.icons, &state.icons);
        let routes_changed = catalog_changed
            || !std::sync::Arc::ptr_eq(&previous.activity.prefs, &state.activity.prefs);
        if routes_changed {
            let fields = state.panel_context_fields();
            context::set_panel_fields(fields);
        }
        if let Some(wheel) = &self.wheel
            && (routes_changed
                || artwork_changed
                || !std::sync::Arc::ptr_eq(&previous.wheel, &state.wheel)
                || previous.writable != state.writable
                || previous.activity.closing != state.activity.closing
                || previous.activity.desktop.elevated_wheel
                    != state.activity.desktop.elevated_wheel
                || previous.activity.desktop.wheel_skip_injected
                    != state.activity.desktop.wheel_skip_injected
                || previous.activity.desktop.wheel_threshold
                    != state.activity.desktop.wheel_threshold)
        {
            wheel.update(state, routes_changed || artwork_changed, theme);
        }
        let prefs = &state.activity.desktop;
        context::copy::configure(self.window, prefs.selection_copy);
        if previous.revision == 0 || prefs != &previous.activity.desktop {
            WINDOWS.with_borrow_mut(|map| {
                if let Some(r) = map.get_mut(&self.window) {
                    r.prefs = prefs.clone();
                }
            });
        }
        let key_errors = (routes_changed
            || blacklist_changed
            || prefs.panel_key != previous.activity.desktop.panel_key
            || !std::sync::Arc::ptr_eq(&state.activity.bindings, &previous.activity.bindings))
        .then(|| self.sync_keys(state));
        // Wheel-only and shortcut-only actions still need selection identity
        // tracking. The palette's own capture fields remain limited to its entries.
        let preview = crate::library::quick_preview::enabled(state).filter(|_| {
            self.foreground_observer.is_some()
                && (self.wheel.is_some() || self._hotkey_fallback.is_some())
        });
        let needs_selection = preview.is_some()
            || context::needs_selection()
            || self
                .wheel
                .as_ref()
                .is_some_and(wheel::Driver::needs_selection)
            || WINDOWS.with_borrow(|windows| {
                windows
                    .get(&self.window)
                    .is_some_and(Registration::needs_selection)
            });
        let mut events = self.selection_events.borrow_mut();
        if needs_selection {
            if events.is_none() {
                *events = selection::Observer::start();
            }
        } else {
            events.take();
        }
        file_preview::configure(
            self.window,
            preview.filter(|_| events.is_some()),
            blacklist_changed,
        );
        key_errors
    }

    pub(crate) fn foreground_events(&self) -> Option<async_channel::Receiver<usize>> {
        self.foreground_observer
            .as_ref()
            .map(|_| self.foreground_changes.1.clone())
    }

    pub(crate) fn foreground_changed(
        &self,
        state: &LibraryState,
        hwnd: usize,
    ) -> Option<Vec<String>> {
        let (blocked, entered) = blacklist::refresh(&state.activity.desktop.app_blacklist, hwnd)?;
        let previous = self.blocked.replace(blocked);
        if entered && let Some(wheel) = &self.wheel {
            wheel.blacklist_changed(true);
        }
        (blocked.shortcuts != previous.shortcuts || blocked.panel != previous.panel)
            .then(|| self.sync_keys(state))
    }

    pub(crate) fn key_paused(&self, chord: &str) -> bool {
        WINDOWS.with_borrow(|m| {
            m.get(&self.window)
                .is_some_and(|r| r.paused_keys.contains_key(chord))
        })
    }

    pub(crate) fn apply_close_policy(&self) -> bool {
        match WINDOWS.with_borrow(|r| r.get(&self.window).map(|v| v.prefs.close_mode)) {
            Some(CloseMode::Tray) => self.hide(),
            Some(CloseMode::Minimize) => {
                unsafe {
                    ShowWindow(self.window as HWND, SW_MINIMIZE);
                }
                true
            }
            _ => false,
        }
    }
    pub(crate) fn registered_keys(&self) -> std::collections::BTreeSet<String> {
        WINDOWS.with_borrow(|m| {
            m.get(&self.window).map_or_else(Default::default, |r| {
                r.keys.values().map(|key| key.chord.clone()).collect()
            })
        })
    }
    pub(crate) fn show_notification(&self, title: &str, body: &str) -> bool {
        let mut data = icon_data(self.window as HWND);
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = NIIF_INFO;
        fn copy_wide(dst: &mut [u16], src: &str) {
            let mut n = 0;
            for ch in src.chars().take_while(|c| *c != '\0') {
                if n + ch.len_utf16() >= dst.len() {
                    break;
                }
                n += ch.encode_utf16(&mut dst[n..]).len();
            }
        }
        copy_wide(&mut data.szInfoTitle, title);
        copy_wide(&mut data.szInfo, body);
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) != 0 }
    }
    pub(crate) fn hide(&self) -> bool {
        let available = WINDOWS.with_borrow(|r| r.get(&self.window).is_some_and(|e| e.icon));
        if available {
            unsafe {
                ShowWindow(self.window as HWND, SW_HIDE);
            }
        }
        available
    }
    pub(crate) fn before_prompt(
        &self,
        target: Option<foreground::ForegroundTarget>,
    ) -> PromptPresentation {
        let hwnd = self.window as HWND;
        if let Some(target) = &target {
            target.present(self.window);
        }
        unsafe {
            PromptPresentation {
                target,
                previous: PromptWindow::capture(GetForegroundWindow()),
                above: PromptWindow::capture(GetWindow(hwnd, GW_HWNDPREV)),
                hidden: IsWindowVisible(hwnd) == 0,
                minimized: IsIconic(hwnd) != 0,
            }
        }
    }

    pub(crate) fn dismiss_prompt(&self, previous: PromptPresentation) {
        let hwnd = self.window as HWND;
        if let Some(target) = &previous.target {
            target.release(self.window);
        }
        unsafe {
            let owns_focus = GetForegroundWindow() == hwnd;
            if previous.hidden {
                ShowWindow(hwnd, SW_HIDE);
            } else if previous.minimized {
                ShowWindow(hwnd, SW_SHOWMINNOACTIVE);
            } else if owns_focus
                && previous.previous.hwnd != self.window
                && let Some(above) = previous.above.current()
            {
                SetWindowPos(
                    hwnd,
                    if GetWindowLongPtrW(above, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0 {
                        HWND_TOP
                    } else {
                        above
                    },
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER,
                );
            }
            if owns_focus
                && let Some(before) = previous.previous.current()
                && before != hwnd
                && IsWindowVisible(before) != 0
            {
                SetForegroundWindow(before);
            }
        }
        if let Some(target) = &previous.target {
            target.retire();
        }
    }

    pub(crate) fn reveal(&self) {
        show(self.window as HWND);
    }
    fn sync_keys(&self, state: &LibraryState) -> Vec<String> {
        if crate::installation::tracing_import() {
            return Vec::new();
        }
        WINDOWS.with_borrow_mut(|m| {
            let Some(r) = m.get_mut(&self.window) else {
                return Vec::new();
            };
            let hwnd = self.window as HWND;
            let mut wanted: BTreeMap<_, _> = state
                .activity
                .bindings
                .iter()
                .filter_map(|b| {
                    state.binding_context(b).map(|(contract, fields)| {
                        (
                            b.key.clone(),
                            Destination::Action(b.clone(), contract, fields),
                        )
                    })
                })
                .collect();
            r.key_errors.clear();
            if wanted.remove(&r.prefs.panel_key).is_some() {
                r.key_errors.push(format!(
                    lesportal_ui::zh!("keys.duplicateOwner"),
                    r.prefs.panel_key
                ));
            } else {
                wanted.insert(r.prefs.panel_key.clone(), Destination::Panel);
            }
            // Keep disabled routes out of automatic registration retries. A
            // foreground switch never changes bindings or conflict ownership.
            let blocked = self.blocked.get();
            r.paused_keys = wanted
                .extract_if(.., |_, destination| match destination {
                    Destination::Panel => blocked.panel,
                    Destination::Action(..) => blocked.shortcuts,
                })
                .collect();
            let mut removed = BTreeSet::new();
            r.keys.retain(|id, registration| {
                let same_owner_thread = wanted.get(&registration.chord).is_some_and(|next| {
                    matches!(next, Destination::Panel) == registration.panel.is_some()
                });
                if same_owner_thread {
                    let next = wanted.remove(&registration.chord).unwrap();
                    if registration.destination != next {
                        registration.destination = next;
                        registration.since = unsafe { GetTickCount64() };
                    }
                    true
                } else {
                    if registration.panel.is_none() {
                        unsafe { UnregisterHotKey(hwnd, *id) };
                    }
                    removed.insert(*id);
                    false
                }
            });
            hotkey::unregister(&removed);
            r.missing_keys = wanted;
            r.register_missing(hwnd)
        })
    }

    pub(crate) fn has_missing_keys(&self) -> bool {
        WINDOWS.with_borrow(|m| {
            m.get(&self.window)
                .is_some_and(|r| !r.missing_keys.is_empty())
        })
    }

    pub(crate) fn retry_missing_keys(&self) -> Vec<String> {
        WINDOWS.with_borrow_mut(|m| {
            m.get_mut(&self.window)
                .map_or_else(Vec::new, |r| r.register_missing(self.window as HWND))
        })
    }
}

impl Registration {
    fn needs_selection(&self) -> bool {
        self.keys
            .values()
            .map(|key| &key.destination)
            .chain(self.missing_keys.values())
            .chain(self.paused_keys.values())
            .any(|destination| matches!(destination, Destination::Action(_, _, fields) if fields.needs_selection()))
    }

    fn register_missing(&mut self, hwnd: HWND) -> Vec<String> {
        let mut transient_errors = Vec::new();
        // Automatic retries should only add a diagnostic when the failure changes.
        let previous_failures = std::mem::take(&mut self.registration_failures);
        for (key, binding) in std::mem::take(&mut self.missing_keys) {
            let usage = match binding {
                Destination::Panel => KeyUse::Panel,
                Destination::Action(..) => KeyUse::Action,
            };
            let (_, mods, vk) = match parse_key(&key, usage) {
                Ok(k) => k,
                Err(e) => {
                    self.key_errors.push(format!("{key} · {e}"));
                    continue;
                }
            };
            // The supported modifiers occupy three bits (Alt, Ctrl, Shift).
            // Each supported VK therefore has its own stable ID below 0xc000.
            let id = ((vk << 3) | mods) as i32;
            let registered = if usage == KeyUse::Panel {
                panel_activation::PanelHotkey::register(
                    id,
                    mods,
                    vk,
                    self.open_panel.clone(),
                    self.commands.clone(),
                )
                .map(Some)
            } else if unsafe { RegisterHotKey(hwnd, id, mods | MOD_NOREPEAT, vk) } == 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(None)
            };
            if let Err(error) = registered {
                let code = error.raw_os_error();
                if previous_failures.get(&key) != Some(&code) {
                    crate::platform_log::record("shortcut_registration_failed", None, code);
                }
                self.registration_failures.insert(key.clone(), code);
                transient_errors.push(format!(lesportal_ui::zh!("keys.osRejected"), key = key));
                self.missing_keys.insert(key, binding);
            } else {
                hotkey::register(id, mods, vk);
                self.keys.insert(
                    id,
                    RegisteredKey {
                        chord: key,
                        destination: binding,
                        since: unsafe { GetTickCount64() },
                        panel: registered.unwrap(),
                    },
                );
            }
        }
        hotkey::set_foreground_targets(
            self.keys
                .iter()
                .filter_map(|(id, key)| {
                    let required = match &key.destination {
                        Destination::Panel => context::needs_foreground_target(),
                        Destination::Action(_, _, fields) => fields.foreground_target,
                    };
                    required.then_some(*id)
                })
                .collect(),
        );
        let mut errors = self.key_errors.clone();
        errors.extend(transient_errors);
        errors
    }
}

fn queue_window_icons(hwnd: HWND, dpi: u32) {
    // GPUI sets only the class icon. Give the taskbar explicit window icons
    // after GPUI releases the window borrow. The module owns both shared handles.
    let module = unsafe { GetModuleHandleW(std::ptr::null()) };
    for (kind, x, y) in [
        (ICON_BIG, SM_CXICON, SM_CYICON),
        (ICON_SMALL, SM_CXSMICON, SM_CYSMICON),
    ] {
        let icon = unsafe {
            LoadImageW(
                module,
                HOST_ICON,
                IMAGE_ICON,
                GetSystemMetricsForDpi(x, dpi),
                GetSystemMetricsForDpi(y, dpi),
                LR_SHARED,
            )
        };
        if icon.is_null()
            || unsafe { PostMessageW(hwnd, WM_SETICON, kind as WPARAM, icon as LPARAM) } == 0
        {
            let code = std::io::Error::last_os_error().raw_os_error();
            crate::platform_log::record("main_window_icon_failed", None, code);
        }
    }
}

fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        ..Default::default()
    }
}
fn add_icon(hwnd: HWND) -> bool {
    let mut data = icon_data(hwnd);
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    data.uCallbackMessage = CALLBACK;
    data.hIcon = unsafe { LoadIconW(GetModuleHandleW(std::ptr::null()), HOST_ICON) };
    if data.hIcon.is_null() {
        data.hIcon = unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) };
    }
    let title = if crate::installation::is_fast() {
        crate::fast_title()
    } else {
        lesportal_ui::zh!("keys.trayTitle")
    };
    let tip: Vec<_> = title.encode_utf16().collect();
    data.szTip[..tip.len()].copy_from_slice(&tip);
    unsafe { Shell_NotifyIconW(NIM_ADD, &data) != 0 }
}
pub(crate) fn show(hwnd: HWND) {
    unsafe {
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        } else if IsWindowVisible(hwnd) == 0 {
            ShowWindow(hwnd, SW_SHOW);
        }
        SetForegroundWindow(hwnd);
    }
}

fn track_tray_menu(hwnd: HWND, x: i32, y: i32) -> usize {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return 0;
        }
        for (id, label) in [
            (TRAY_PANEL, lesportal_ui::zh!("keys.trayPalette")),
            (TRAY_LIBRARY, lesportal_ui::zh!("host.shell.trayManage")),
            (TRAY_QUIT, lesportal_ui::zh!("keys.trayExit")),
        ] {
            let label: Vec<_> = label.encode_utf16().collect();
            AppendMenuW(menu, MF_STRING, id, label.as_ptr());
        }
        SetForegroundWindow(hwnd);
        let selected = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            x,
            y,
            0,
            hwnd,
            std::ptr::null(),
        );
        DestroyMenu(menu);
        // Complete the tray menu's foreground transition before the next invocation.
        PostMessageW(hwnd, WM_NULL, 0, 0);
        selected as usize
    }
}

static SYSTEM_ENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn system_ending() -> bool {
    SYSTEM_ENDING.load(std::sync::atomic::Ordering::Acquire)
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    let key = hwnd as usize;
    if msg == WM_DPICHANGED {
        queue_window_icons(hwnd, (w & 0xffff) as u32);
    }
    if msg == WM_QUERYENDSESSION {
        return 1;
    }
    if msg == WM_ENDSESSION && w != 0 {
        SYSTEM_ENDING.store(true, std::sync::atomic::Ordering::Release);
        WINDOWS.with_borrow(|r| {
            if let Some(v) = r.get(&key) {
                let _ = v.commands.send(Command::SystemEnding);
            }
        });
    }
    if msg == CALLBACK {
        match l as u32 {
            WM_LBUTTONUP | WM_LBUTTONDBLCLK => show(hwnd),
            WM_RBUTTONDOWN => {
                // Keep the original target across the menu; only Open can request text.
                let context = PanelRequest::tray();
                WINDOWS.with_borrow_mut(|map| {
                    if let Some(r) = map.get_mut(&key) {
                        r.tray.press(context);
                    }
                });
            }
            WM_RBUTTONUP => {
                let mut pt = POINT::default();
                unsafe { GetCursorPos(&mut pt) };
                WINDOWS.with_borrow_mut(|map| {
                    let Some(r) = map.get_mut(&key) else { return };
                    let Some(sequence) = r.tray.queue(pt) else {
                        return;
                    };
                    // Return to Explorer before entering TrackPopupMenu's modal loop.
                    if unsafe { PostMessageW(hwnd, OPEN_TRAY_MENU, sequence, 0) } == 0 {
                        r.tray.cancel();
                    }
                });
            }
            _ => {}
        }
        return 0;
    }
    if msg == OPEN_TRAY_MENU {
        let route = WINDOWS.with_borrow_mut(|map| {
            let r = map.get_mut(&key)?;
            let (point, context) = r.tray.open(w)?;
            Some((
                point,
                context,
                r.open_panel.clone(),
                r.tray_commands.clone(),
            ))
        });
        if let Some((point, context, open_panel, commands)) = route {
            let mut context = context
                .menu_opened()
                .unwrap_or_else(|| PanelRequest::pinned(None, None));
            context.open_tray(key);
            match track_tray_menu(hwnd, point.x, point.y) {
                TRAY_LIBRARY => {
                    let _ = commands.try_send(TrayCommand::Manage);
                    show(hwnd);
                }
                TRAY_QUIT => {
                    let _ = commands.try_send(TrayCommand::Quit);
                }
                TRAY_PANEL => {
                    let activation = PanelActivation::tray(context.previous(), key);
                    context.arm(activation.clone());
                    let host_commands =
                        WINDOWS.with_borrow(|m| m.get(&key).map(|r| r.commands.clone()));
                    if let Some(host_commands) = host_commands {
                        activation.deliver(&open_panel, &host_commands, context);
                    }
                }
                _ => {}
            }
        }
        return 0;
    }
    if matches!(msg, WM_HOTKEY | WM_TIMER)
        && file_preview::native_message(hwnd, msg, w, l, unsafe { GetMessageTime() } as u32)
    {
        return 0;
    }
    if msg == OPEN_FILE_PREVIEW {
        let commands = WINDOWS.with_borrow(|m| m.get(&key).map(|r| r.commands.clone()));
        if let Some(commands) = commands
            && let Some(request) = file_preview::take(key, w)
        {
            let source = request.source.clone();
            let command = Command::Activity(ActivityCommand::QuickPreview(request));
            let _ = commands.send(Command::from_desktop(Some(source), command));
        }
        return 0;
    }
    if msg == WM_HOTKEY {
        // Release the callback registry borrow before asking an external window for context.
        let time = unsafe { GetMessageTime() } as u32;
        let vk = (l as u32 >> 16) & 0xffff;
        if shortcut_capture::cancelled_hotkey(vk, time) {
            return 0;
        }
        let route = WINDOWS.with_borrow(|m| {
            let r = m.get(&key)?;
            let route = r.keys.get(&(w as i32))?;
            route
                .accepts(time)
                .then(|| (route.destination.clone(), r.commands.clone()))
        });
        if let Some((route, commands)) = route {
            let (target, foreground, previous) = hotkey::take(w as i32, time);
            if !blacklist::allows_hotkey(previous, false) {
                return 0;
            }
            match route {
                Destination::Panel => {}
                Destination::Action(binding, contract, mut fields) => {
                    let host_page = crate::catalog::TargetId::is_script_settings(
                        &binding.plugin,
                        &binding.action,
                        binding.config.is_some(),
                    );
                    let mut pinned = None;
                    // Acquire the registered hotkey's foreground right on its own message thread.
                    // Pin the paste destination before the plugin can take focus.
                    let immediate = if fields.handoff && !fields.needs_selection() {
                        if fields.paste {
                            pinned = target
                                .filter(|t| t.captured.elapsed() < context::CAPTURE_BUDGET)
                                .and_then(|t| paste::Target::pin(t.window, t.pid));
                            fields.paste = false;
                        }
                        Some(foreground::Source::direct(
                            "hotkey",
                            &binding.plugin,
                            previous,
                            host_page,
                        ))
                    } else {
                        None
                    };
                    let authority = context::SelectionAuthority::new(
                        commands.clone(),
                        SelectionTrigger::Hotkey(binding.clone(), contract.clone()),
                    );
                    TargetContext::at_trigger(fields, target, authority, move |mut target| {
                        if !blacklist::allows_hotkey(previous, false) {
                            return;
                        }
                        target.windows.foreground = foreground.filter(|_| fields.foreground_target);
                        if pinned.is_some() {
                            target.windows.paste = pinned;
                        }
                        // Selection is read from the original control before granting focus.
                        let src = immediate.or_else(|| {
                            fields.handoff.then(|| {
                                foreground::Source::direct(
                                    "hotkey",
                                    &binding.plugin,
                                    previous,
                                    host_page,
                                )
                            })
                        });
                        let command = Command::Activity(ActivityCommand::HotkeyWithContext(
                            binding,
                            contract,
                            target.into(),
                        ));
                        let _ = commands.send(Command::from_desktop(src, command));
                    });
                }
            }
        }
        return 0;
    }
    if matches!(msg, WM_CANCELMODE | WM_CAPTURECHANGED) {
        WINDOWS.with_borrow_mut(|map| {
            if let Some(r) = map.get_mut(&key) {
                r.tray.cancel();
            }
        });
    }
    if msg == WM_NCDESTROY {
        file_preview::configure(key, None, false);
        interaction::set_desktop(false);
        blacklist::clear();
        WINDOWS.with_borrow_mut(|m| {
            if let Some(r) = m.remove(&key) {
                hotkey::unregister(&r.keys.keys().copied().collect());
                for (id, registration) in &r.keys {
                    if registration.panel.is_none() {
                        unsafe {
                            UnregisterHotKey(hwnd, *id);
                        }
                    }
                }
                if r.icon {
                    unsafe {
                        Shell_NotifyIconW(NIM_DELETE, &icon_data(hwnd));
                    }
                }
            }
        });
        unsafe {
            RemoveWindowSubclass(hwnd, Some(window_proc), SUBCLASS);
        }
    } else if msg >= 0xc000
        && WINDOWS.with_borrow(|m| m.get(&key).is_some_and(|r| r.explorer_restart == msg))
    {
        let available = add_icon(hwnd);
        WINDOWS.with_borrow_mut(|m| {
            if let Some(r) = m.get_mut(&key) {
                r.tray.cancel();
                r.icon = available;
            }
        });
        if !available {
            show(hwnd);
        }
    }
    unsafe { DefSubclassProc(hwnd, msg, w, l) }
}
