//! A private WinEvent reaches the same observer callback as foreground changes.
//! Its receipt lets a worker check the history after preceding events have run.
use std::{
    ptr::null_mut,
    sync::{Mutex, mpsc},
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{GetLastError, HWND, SetLastError},
    System::{
        DataExchange::{GlobalAddAtomW, GlobalDeleteAtom},
        Threading::GetCurrentThreadId,
    },
    UI::{
        Accessibility::{HWINEVENTHOOK, NotifyWinEvent, SetWinEventHook, UnhookWinEvent},
        WindowsAndMessaging::WINEVENT_OUTOFCONTEXT,
    },
};

type Failure = (&'static str, Option<u32>);
const UNAVAILABLE: Failure = ("HISTORY_SYNC_UNAVAILABLE", None);
const TIMEOUT: Duration = Duration::from_millis(180);

struct Marker {
    hook: usize,
    event: u32,
    host: usize,
    ui_thread: u32,
    next: i32,
    notify: mpsc::SyncSender<i32>,
    pending: Option<(i32, mpsc::SyncSender<()>)>,
}
static MARKER: Mutex<Result<Marker, Failure>> = Mutex::new(Err(UNAVAILABLE));

struct Atom(u16);
impl Drop for Atom {
    fn drop(&mut self) {
        unsafe { GlobalDeleteAtom(self.0) };
    }
}

pub(super) struct Hook(HWINEVENTHOOK);
impl Hook {
    pub(super) fn install(host: usize) -> Option<Self> {
        match Self::new(host) {
            Ok((hook, marker)) => {
                *MARKER.lock().unwrap() = Ok(marker);
                Some(hook)
            }
            Err(error) => {
                *MARKER.lock().unwrap() = Err(error);
                None
            }
        }
    }

    fn new(host: usize) -> Result<(Self, Marker), Failure> {
        let name: Vec<_> = uuid::Uuid::new_v4()
            .to_string()
            .encode_utf16()
            .chain(Some(0))
            .collect();
        unsafe { SetLastError(0) };
        let atom = unsafe { GlobalAddAtomW(name.as_ptr()) };
        if atom == 0 {
            return Err(("REGISTER_HISTORY_EVENT", last_code()));
        }
        let atom = Atom(atom);
        let event = u32::from(atom.0);
        unsafe { SetLastError(0) };
        let hook = unsafe {
            SetWinEventHook(
                event,
                event,
                null_mut(),
                Some(super::changed),
                std::process::id(),
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        if hook.is_null() {
            return Err(("INSTALL_HISTORY_EVENT", last_code()));
        }
        let hook = Self(hook);
        let (notify, requests) = mpsc::sync_channel(1);
        // NotifyWinEvent can synchronously enter another accessibility client.
        // One worker keeps both the IPC deadline and the UI thread independent.
        std::thread::Builder::new()
            .name("foreground-watermark".into())
            .spawn(move || {
                let _atom = atom;
                for token in requests {
                    unsafe { NotifyWinEvent(event, host as HWND, token, 0) };
                }
            })
            .map_err(|e| ("START_HISTORY_NOTIFIER", e.raw_os_error().map(|c| c as u32)))?;
        let marker = Marker {
            hook: hook.0 as usize,
            event,
            host,
            ui_thread: unsafe { GetCurrentThreadId() },
            next: 0,
            notify,
            pending: None,
        };
        Ok((hook, marker))
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        *MARKER.lock().unwrap() = Err(UNAVAILABLE);
        unsafe { UnhookWinEvent(self.0) };
    }
}

fn last_code() -> Option<u32> {
    let code = unsafe { GetLastError() };
    (code != 0).then_some(code)
}

pub(super) fn acknowledge(hook: HWINEVENTHOOK, event: u32, hwnd: HWND, token: i32, child: i32) {
    let mut state = MARKER.lock().unwrap();
    if let Ok(marker) = state.as_mut()
        && marker.hook == hook as usize
        && marker.event == event
        && marker.host == hwnd as usize
        && child == 0
        && let Some((_, ack)) = marker.pending.take_if(|(id, _)| *id == token)
    {
        let _ = ack.try_send(());
    }
}

pub(crate) fn sync_chord_history(limit: Duration) -> Result<(), Failure> {
    let (ack, receipt) = mpsc::sync_channel(1);
    let (token, event) = {
        let mut state = MARKER.lock().unwrap();
        let marker = state.as_mut().map_err(|error| *error)?;
        if marker.ui_thread == unsafe { GetCurrentThreadId() } {
            return Err(("HISTORY_SYNC_ON_UI_THREAD", None));
        }
        if marker.pending.is_some() {
            return Err(("HISTORY_SYNC_BUSY", None));
        }
        marker.next = marker.next.checked_add(1).ok_or(UNAVAILABLE)?;
        let token = marker.next;
        marker.notify.try_send(token).map_err(|_| UNAVAILABLE)?;
        marker.pending = Some((token, ack));
        (token, marker.event)
    };
    let result = receipt.recv_timeout(TIMEOUT.min(limit));
    if result.is_err()
        && let Ok(marker) = MARKER.lock().unwrap().as_mut()
        && marker.event == event
    {
        let _ = marker.pending.take_if(|(id, _)| *id == token);
    }
    result.map_err(|e| match e {
        mpsc::RecvTimeoutError::Timeout => ("HISTORY_SYNC_TIMEOUT", None),
        mpsc::RecvTimeoutError::Disconnected => UNAVAILABLE,
    })
}
