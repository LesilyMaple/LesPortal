use super::{Target, last_code};
use crate::desktop::hotkey;
use lesportal_protocol::AppChord;
use std::{
    cell::RefCell,
    ptr::null_mut,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{LPARAM, LRESULT, SetLastError, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

type Failure = (&'static str, Option<u32>);
type Report = (&'static str, &'static str, Option<u32>);

struct Keys {
    chord: AppChord,
    trigger_key: Option<u16>,
}

impl Keys {
    fn released(&self) -> bool {
        [
            VK_CONTROL,
            VK_SHIFT,
            VK_MENU,
            VK_LWIN,
            VK_RWIN,
            self.chord.vk(),
        ]
        .into_iter()
        .chain(self.trigger_key)
        .all(|vk| unsafe { GetAsyncKeyState(i32::from(vk)) } >= 0)
    }

    fn modifiers(&self) -> impl Iterator<Item = (u16, u32)> {
        [
            (self.chord.ctrl(), VK_CONTROL, MOD_CONTROL),
            (self.chord.alt(), VK_MENU, MOD_ALT),
            (self.chord.shift(), VK_SHIFT, MOD_SHIFT),
        ]
        .into_iter()
        .filter_map(|(enabled, vk, modifier)| enabled.then_some((vk, modifier)))
    }

    fn input(&self, tag: usize) -> Vec<INPUT> {
        let keys: Vec<_> = self
            .modifiers()
            .map(|(vk, _)| vk)
            .chain([self.chord.vk()])
            .collect();
        keys.iter()
            .map(|&vk| (vk, 0))
            .chain(keys.iter().rev().map(|&vk| (vk, KEYEVENTF_KEYUP)))
            .map(|(vk, flags)| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk,
                        dwFlags: flags
                            | if matches!(
                                vk,
                                VK_LWIN
                                    | VK_HOME
                                    | VK_END
                                    | VK_LEFT
                                    | VK_RIGHT
                                    | VK_UP
                                    | VK_DOWN
                                    | VK_PRIOR
                                    | VK_NEXT
                                    | VK_INSERT
                                    | VK_DELETE
                                    | VK_DIVIDE
                                    | VK_NUMLOCK
                                    | VK_SNAPSHOT
                            ) {
                                KEYEVENTF_EXTENDEDKEY
                            } else {
                                0
                            },
                        dwExtraInfo: tag,
                        ..Default::default()
                    },
                },
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn application_key_batch_releases_modifiers_in_reverse_and_preserves_navigation_keys() {
        let keys = Keys {
            chord: "Ctrl+Alt+Shift+Home".parse().unwrap(),
            trigger_key: None,
        };
        let input = keys.input(42);
        let physical: Vec<_> = input
            .iter()
            .map(|event| {
                let key = unsafe { event.Anonymous.ki };
                assert_eq!(key.dwExtraInfo, 42);
                (key.wVk, key.dwFlags)
            })
            .collect();
        assert_eq!(
            physical,
            [
                (VK_CONTROL, 0),
                (VK_MENU, 0),
                (VK_SHIFT, 0),
                (VK_HOME, KEYEVENTF_EXTENDEDKEY),
                (VK_HOME, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP),
                (VK_SHIFT, KEYEVENTF_KEYUP),
                (VK_MENU, KEYEVENTF_KEYUP),
                (VK_CONTROL, KEYEVENTF_KEYUP)
            ]
        );
        let plain = Keys {
            chord: "F5".parse().unwrap(),
            trigger_key: None,
        };
        assert_eq!(plain.input(1).len(), 2);
    }

    #[test]
    fn system_keys_send_one_press_and_release_each_key() {
        for (name, expected) in [
            (
                "Win",
                vec![
                    (VK_LWIN, KEYEVENTF_EXTENDEDKEY),
                    (VK_LWIN, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP),
                ],
            ),
            (
                "Alt+Tab",
                vec![
                    (VK_MENU, 0),
                    (VK_TAB, 0),
                    (VK_TAB, KEYEVENTF_KEYUP),
                    (VK_MENU, KEYEVENTF_KEYUP),
                ],
            ),
        ] {
            let keys = Keys {
                chord: name.parse().unwrap(),
                trigger_key: None,
            };
            let events: Vec<_> = keys
                .input(42)
                .iter()
                .map(|event| {
                    let key = unsafe { event.Anonymous.ki };
                    (key.wVk, key.dwFlags)
                })
                .collect();
            assert_eq!(events, expected, "{name}");
        }
    }
}

#[derive(Default)]
struct Receipt {
    observed: usize,
    expected: Option<usize>,
    failure: Option<Failure>,
    // Synthetic key downs passed by the hook and still needing a release.
    down: [bool; 4],
    main_down: bool,
    retire_at: Option<Instant>,
}

impl Receipt {
    fn complete(&self) -> bool {
        self.expected.is_some_and(|n| self.observed >= n)
    }
}

struct Batch {
    target: Target,
    keys: Keys,
    // Windows can truncate dwExtraInfo to 32 bits.
    tag: usize,
    guard: Box<dyn Fn() -> Result<bool, &'static str> + Send + Sync>,
    receipt: Mutex<Receipt>,
    observed: Condvar,
}

impl Batch {
    // Release the receipt mutex before GetMessage dispatches callbacks on this thread.
    fn complete(&self) -> bool {
        self.receipt.lock().unwrap().complete()
    }

    fn verify(&self) -> Result<(), Failure> {
        let mods = self
            .keys
            .modifiers()
            .fold(0, |mask, (_, modifier)| mask | modifier);
        if hotkey::registered_chord(mods, self.keys.chord.vk()) {
            return Err(("OUTPUT_HOTKEY_REGISTERED", None));
        }
        if !(self.guard)().map_err(|step| (step, None))? {
            return Err(("TARGET_CHANGED", None));
        }
        self.target.0.verify()?;
        if unsafe { GetForegroundWindow() } as usize != self.target.0.window {
            return Err(("TARGET_CHANGED", None));
        }
        Ok(())
    }

    fn block(&self, info: &KBDLLHOOKSTRUCT) -> bool {
        if info.dwExtraInfo != self.tag || info.flags & LLKHF_INJECTED == 0 {
            return false;
        }
        let slot = match info.vkCode as u16 {
            VK_CONTROL | VK_LCONTROL | VK_RCONTROL => 0,
            VK_SHIFT | VK_LSHIFT | VK_RSHIFT => 1,
            VK_MENU | VK_LMENU | VK_RMENU => 2,
            vk if vk == self.keys.chord.vk() => 3,
            _ => return false,
        };
        let mut r = self.receipt.lock().unwrap();
        let allow = if info.flags & LLKHF_UP != 0 {
            std::mem::take(&mut r.down[slot])
        } else {
            if r.observed == 0 && !self.keys.released() {
                r.failure = Some(("WAIT_FOR_KEY_RELEASE", None));
            }
            if r.failure.is_none() {
                r.failure = self.verify().err();
            }
            let accepted = r.failure.is_none();
            r.down[slot] = accepted;
            r.main_down |= accepted && slot == 3;
            accepted
        };
        r.observed += 1;
        self.observed.notify_one();
        if r.complete() {
            unsafe { PostQuitMessage(0) };
        }
        !allow
    }
}

thread_local! { static CURRENT: RefCell<Option<Arc<Batch>>> = const { RefCell::new(None) }; }
static SENDING: AtomicBool = AtomicBool::new(false);
// The observer receives the same batch as the verifier. Ignore only our
// ordered Ctrl-down, C-down, C-up, Ctrl-up while this batch is in flight.
static COPY_STEP: AtomicU64 = AtomicU64::new(0);

pub(in crate::desktop) fn copy_event(info: &KBDLLHOOKSTRUCT) -> bool {
    if info.flags & LLKHF_INJECTED == 0 || info.dwExtraInfo == 0 {
        return false;
    }
    let step = match (info.vkCode as u16, info.flags & LLKHF_UP != 0) {
        (VK_CONTROL | VK_LCONTROL, false) => 0,
        (VK_C, false) => 1,
        (VK_C, true) => 2,
        (VK_CONTROL | VK_LCONTROL, true) => 3,
        _ => return false,
    };
    let expected = ((info.dwExtraInfo as u64) << 8) | step;
    COPY_STEP
        .compare_exchange(expected, expected + 1, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

struct Sending;
impl Drop for Sending {
    fn drop(&mut self) {
        COPY_STEP.store(0, Ordering::Release);
        SENDING.store(false, Ordering::Release);
    }
}

unsafe extern "system" fn verify_event(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32
        && l != 0
        && CURRENT.with_borrow(|b| {
            b.as_ref()
                .is_some_and(|b| b.block(unsafe { &*(l as *const KBDLLHOOKSTRUCT) }))
        })
    {
        return 1;
    }
    unsafe { CallNextHookEx(null_mut(), code, w, l) }
}

// Install a fresh hook for this submission. An old low-level hook can have been
// silently removed by Windows after a timeout. No probe keystrokes are emitted.
fn start_verifier(batch: Arc<Batch>, timeout: Duration) -> Result<u32, Failure> {
    if SENDING.swap(true, Ordering::AcqRel) {
        return Err(("INPUT_BUSY", None));
    }
    let sending = Sending;
    let (started, ready) = mpsc::sync_channel(0);
    std::thread::Builder::new()
        .name("foreground-keyboard".into())
        .spawn(move || {
            let _sending = sending;
            let mut msg = MSG::default();
            unsafe { PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE) };
            CURRENT.set(Some(batch.clone()));
            unsafe { SetLastError(0) };
            let hook = unsafe {
                SetWindowsHookExW(
                    WH_KEYBOARD_LL,
                    Some(verify_event),
                    GetModuleHandleW(std::ptr::null()),
                    0,
                )
            };
            if hook.is_null() {
                let _ = started.send(Err(("INSTALL_KEYBOARD_HOOK", last_code())));
                return;
            }
            unsafe { SetLastError(0) };
            let timer = unsafe { SetTimer(null_mut(), 0, 250, None) };
            if timer == 0 {
                let _ = started.send(Err(("START_KEYBOARD_TIMER", last_code())));
            } else if started.send(Ok(unsafe { GetCurrentThreadId() })).is_ok() {
                // If another hook swallowed an event, keep blocking late downs
                // for a short grace period and then admit new invocations.
                while !batch.complete() && unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } > 0 {
                    if msg.message == WM_TIMER
                        && msg.wParam == timer
                        && batch
                            .receipt
                            .lock()
                            .unwrap()
                            .retire_at
                            .is_some_and(|at| Instant::now() >= at)
                    {
                        break;
                    }
                    unsafe { DispatchMessageW(&msg) };
                }
            }
            if timer != 0 {
                unsafe { KillTimer(null_mut(), timer) };
            }
            unsafe { UnhookWindowsHookEx(hook) };
            CURRENT.set(None);
        })
        .map_err(|e| {
            (
                "START_KEYBOARD_THREAD",
                e.raw_os_error().map(|code| code as u32),
            )
        })?;
    ready
        .recv_timeout(timeout)
        .map_err(|_| ("START_KEYBOARD_THREAD", None))?
}

impl Target {
    pub(crate) fn send_chord(
        &self,
        chord: AppChord,
        trigger_key: Option<u16>,
        guard: impl Fn() -> Result<bool, &'static str> + Send + Sync + 'static,
        running: impl Fn() -> bool,
    ) -> Report {
        let Some(_output) = crate::desktop::context::copy::reserve_output() else {
            return ("cancelled", "INPUT_BUSY", None);
        };
        self.dispatch(Keys { chord, trigger_key }, guard, running, None)
    }

    // The caller already holds the shared output slot through restoration.
    pub(in crate::desktop) fn copy_chord(
        &self,
        deadline: Instant,
        guard: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Report {
        let keys = Keys {
            chord: "Ctrl+C".parse().expect("standard copy chord"),
            trigger_key: None,
        };
        self.dispatch(
            keys,
            move || guard().then_some(true).ok_or("TARGET_CHANGED"),
            || Instant::now() < deadline,
            Some(deadline),
        )
    }

    fn dispatch(
        &self,
        keys: Keys,
        guard: impl Fn() -> Result<bool, &'static str> + Send + Sync + 'static,
        running: impl Fn() -> bool,
        copy: Option<Instant>,
    ) -> Report {
        let remaining = |ms| {
            let limit = Duration::from_millis(ms);
            copy.map_or(limit, |deadline| {
                deadline
                    .saturating_duration_since(Instant::now())
                    .min(limit)
            })
        };
        let released = |k: &Keys| {
            k.released()
                && (copy.is_none() || (1..=254).all(|vk| unsafe { GetAsyncKeyState(vk) } >= 0))
        };
        let until = Instant::now() + remaining(if copy.is_some() { 48 } else { 500 });
        loop {
            if !running() {
                return ("cancelled", "EXECUTION_INACTIVE", None);
            }
            if let Err((step, code)) = self.0.verify() {
                return ("cancelled", step, code);
            }
            let wait_for = match guard() {
                Err(step) => return ("cancelled", step, None),
                Ok(false) => "WAIT_FOR_FOREGROUND",
                Ok(true) if !released(&keys) => "WAIT_FOR_KEY_RELEASE",
                Ok(true) => break,
            };
            if Instant::now() >= until {
                return ("cancelled", wait_for, None);
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        let batch = Arc::new(Batch {
            target: self.clone(),
            keys,
            tag: uuid::Uuid::new_v4().as_fields().0.max(1) as usize,
            guard: Box::new(guard),
            receipt: Default::default(),
            observed: Condvar::new(),
        });
        let input = batch.keys.input(batch.tag);
        let thread = match start_verifier(batch.clone(), remaining(500)) {
            Ok(thread) => thread,
            Err((step, code)) => return ("cancelled", step, code),
        };
        let mut expected = 0;
        // An A -> B -> A round trip may still be queued on the foreground
        // observer's UI thread even though GetForegroundWindow already reads A.
        let mut result = if let Err((step, code)) =
            crate::desktop::foreground::sync_chord_history(remaining(180))
        {
            ("cancelled", step, code)
        } else if !running() {
            ("cancelled", "EXECUTION_INACTIVE", None)
        } else if let Err((step, code)) = batch.verify() {
            ("cancelled", step, code)
        } else if !released(&batch.keys) {
            ("cancelled", "WAIT_FOR_KEY_RELEASE", None)
        } else {
            unsafe { SetLastError(0) };
            if copy.is_some() {
                COPY_STEP.store((batch.tag as u64) << 8, Ordering::Release);
            }
            let count = unsafe {
                SendInput(
                    input.len() as u32,
                    input.as_ptr(),
                    size_of::<INPUT>() as i32,
                )
            } as usize;
            let error = last_code();
            expected = count;
            if count == input.len() {
                ("sent", "SEND_INPUT", None)
            } else {
                // Only release our submitted downs that have no matching up.
                // A partial submission is never replayed.
                let cleanup = &input[count.max(input.len() - count)..];
                if !cleanup.is_empty() {
                    unsafe { SetLastError(0) };
                    let cleaned = unsafe {
                        SendInput(
                            cleanup.len() as u32,
                            cleanup.as_ptr(),
                            size_of::<INPUT>() as i32,
                        )
                    } as usize;
                    expected += cleaned;
                    if cleaned != cleanup.len()
                        && let Some(code) = last_code()
                    {
                        ("inputRejected", "RELEASE_INPUT", Some(code))
                    } else {
                        ("inputRejected", "SEND_INPUT", error)
                    }
                } else {
                    ("inputRejected", "SEND_INPUT", error)
                }
            }
        };
        let mut receipt = batch.receipt.lock().unwrap();
        receipt.expected = Some(expected);
        // Wake the pump even if all callbacks ran before SendInput returned.
        unsafe { PostThreadMessageW(thread, WM_NULL, 0, 0) };
        let (mut receipt, _) = batch
            .observed
            .wait_timeout_while(receipt, remaining(250), |r| !r.complete())
            .unwrap();
        if !receipt.complete() {
            receipt.failure = Some(("CONFIRM_INPUT_DISPATCH", None));
            receipt.retire_at = Some(Instant::now() + Duration::from_secs(2));
            if result.0 == "sent" {
                result = ("inputRejected", "CONFIRM_INPUT_DISPATCH", None);
            }
        } else if result.0 == "sent" {
            if let Some((step, code)) = receipt.failure {
                result = ("cancelled", step, code);
            } else if !receipt.main_down {
                result = ("inputRejected", "CONFIRM_INPUT_DISPATCH", None);
            }
        }
        result
    }
}
