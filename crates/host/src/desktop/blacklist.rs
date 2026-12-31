//! The GUI thread resolves foreground changes. Input hooks only consult the
//! published snapshot, never the preferences database or another process.
use super::{AppRule, BlockedEntries, context, foreground};
use crate::catalog::wheel::app_key;
use std::{collections::BTreeMap, sync::RwLock};
use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

type Rules = BTreeMap<String, AppRule>;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Window {
    hwnd: usize,
    pid: u32,
}

impl Window {
    fn at(hwnd: usize) -> Self {
        let mut pid = 0;
        if hwnd != 0 {
            unsafe { GetWindowThreadProcessId(hwnd as _, &mut pid) };
        }
        Self { hwnd, pid }
    }

    fn resolve(self, rules: &Rules, unknown: BlockedEntries) -> BlockedEntries {
        // Do not activate a configured entrance over a protected foreground
        // that cannot be identified. Other entrances remain unaffected.
        let Some(name) = context::process_name(self.pid) else {
            return unknown;
        };
        rules
            .get(&app_key(&name))
            .map(|rule| rule.blocked)
            .unwrap_or_default()
    }
}

struct Snapshot {
    rules: BTreeMap<String, BlockedEntries>,
    used: BlockedEntries,
    window: Window,
    blocked: BlockedEntries,
    changes: async_channel::Sender<usize>,
}

static SNAPSHOT: RwLock<Option<Snapshot>> = RwLock::new(None);

pub(super) fn clear() {
    *SNAPSHOT.write().unwrap() = None;
}

pub(super) fn configure(rules: &Rules, changes: &async_channel::Sender<usize>) -> BlockedEntries {
    let mut used = BlockedEntries::default();
    let mut active = BTreeMap::new();
    for (exe, rule) in rules {
        if rule.blocked != BlockedEntries::default() {
            used.shortcuts |= rule.blocked.shortcuts;
            used.panel |= rule.blocked.panel;
            used.wheel |= rule.blocked.wheel;
            active.insert(exe.clone(), rule.blocked);
        }
    }
    if active.is_empty() {
        clear();
        return BlockedEntries::default();
    }
    let window = Window::at(foreground::front());
    let blocked = window.resolve(rules, used);
    *SNAPSHOT.write().unwrap() = Some(Snapshot {
        rules: active,
        used,
        window,
        blocked,
        changes: changes.clone(),
    });
    blocked
}

// Called by the WinEvent observer. Do not query processes or change
// registrations in a reentrant Windows callback.
pub(super) fn notify(hwnd: usize) {
    if let Some(snapshot) = SNAPSHOT.read().unwrap().as_ref() {
        let _ = snapshot.changes.force_send(hwnd);
    }
}

/// A queued event may refer to a window we already left. Remember a brief
/// visit for wheel cancellation, but only register keys for the live window.
pub(super) fn refresh(rules: &Rules, event: usize) -> Option<(BlockedEntries, bool)> {
    let (previous, was_blocked, used) = {
        let lock = SNAPSHOT.read().unwrap();
        let snapshot = lock.as_ref()?;
        (snapshot.window, snapshot.blocked, snapshot.used)
    };
    let window = Window::at(foreground::front());
    let visited = used.wheel
        && event != 0
        && event != window.hwnd
        && Window::at(event)
            .resolve(rules, BlockedEntries::default())
            .wheel;
    if window == previous && (event == 0 || event != window.hwnd) {
        return visited.then_some((was_blocked, true));
    }
    let blocked = window.resolve(rules, used);
    let mut lock = SNAPSHOT.write().unwrap();
    let snapshot = lock.as_mut()?;
    snapshot.window = window;
    snapshot.blocked = blocked;
    Some((blocked, visited || blocked.wheel))
}

pub(super) fn wheel_blocked(known_target: Option<u32>) -> bool {
    wheel_blocked_during(known_target, None)
}

pub(super) fn wheel_blocked_during(known_target: Option<u32>, canvas: Option<usize>) -> bool {
    let Ok(lock) = SNAPSHOT.try_read() else {
        return true;
    };
    lock.as_ref().is_some_and(|s| {
        if !s.used.wheel {
            return false;
        }
        let current = Window::at(foreground::front());
        // A verified native release can put our own canvas in front before
        // refresh() processes its WinEvent. Resolve that exact window only.
        if canvas == Some(current.hwnd)
            && current.pid == std::process::id()
            && s.window != current
            && !s.blocked.wheel
        {
            return context::process_name(current.pid)
                .is_none_or(|name| s.rules.get(&app_key(&name)).is_some_and(|rule| rule.wheel));
        }
        // A directed right-click can activate its own pinned recipient
        // before the WinEvent arrives. The caller checks that process by
        // name. Otherwise leave an uncertain first press to Windows.
        Some(current.pid) != known_target && (s.blocked.wheel || s.window != current)
    })
}

pub(super) fn blocks_wheel_for(exe: &str) -> bool {
    let Ok(lock) = SNAPSHOT.try_read() else {
        return true;
    };
    lock.as_ref()
        .is_some_and(|s| s.used.wheel && s.rules.get(&app_key(exe)).is_some_and(|rule| rule.wheel))
}

pub(super) fn allows_hotkey(previous: foreground::Previous, panel: bool) -> bool {
    let applies = |entries: BlockedEntries| {
        if panel {
            entries.panel
        } else {
            entries.shortcuts
        }
    };
    let (window, blocked) = {
        let lock = SNAPSHOT.read().unwrap();
        let Some(s) = lock.as_ref() else { return true };
        if !applies(s.used) {
            return true;
        }
        (s.window, applies(s.blocked))
    };
    if !previous.still_foreground() {
        return false;
    }
    let current = Window::at(foreground::front());
    if window == current {
        return !blocked;
    }
    // WM_HOTKEY can beat the queued WinEvent. This runs on the dispatch
    // thread, not in the keyboard hook, so we can verify a new PID here.
    let Some(exe) = context::process_name(current.pid) else {
        return false;
    };
    let blocked = SNAPSHOT
        .read()
        .unwrap()
        .as_ref()
        .and_then(|s| s.rules.get(&app_key(&exe)))
        .copied()
        .is_some_and(applies);
    !blocked && previous.still_foreground()
}

/// Keyboard hook fast path. A changed foreground with unresolved rules
/// keeps its own Space key until the normal WinEvent refresh catches up.
pub(super) fn allows_preview() -> bool {
    let Ok(lock) = SNAPSHOT.try_read() else {
        return false;
    };
    lock.as_ref().is_none_or(|s| {
        !s.used.shortcuts || (!s.blocked.shortcuts && s.window == Window::at(foreground::front()))
    })
}
