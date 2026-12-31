//! Convert only an already verified physical press into a Windows hotkey.
//! A private posted message by itself carries no foreground permission.
use super::{Focus, Job, SERVICE, Service, Session, Trigger, blacklist, interaction, selection};
use crate::desktop::foreground::{SHELL_SELECTION, Source};
use std::{
    cell::{Cell, RefCell},
    sync::{Arc, Weak},
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::HWND,
    System::Threading::GetCurrentThreadId,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const TTL: u32 = 150;
thread_local! {
    static PENDING: RefCell<Option<Press>> = const { RefCell::new(None) };
    // Ordinary configured bindings use (vk << 3) | modifiers.
    static NEXT: Cell<i32> = const { Cell::new(0x8000) };
}

struct Press {
    key: Trigger,
    time: u32,
    session: Weak<Session>,
    registration: Registration,
}

struct Registration {
    hwnd: HWND,
    id: i32,
    timer: usize,
    registered: bool,
}

impl Registration {
    fn release(&mut self) {
        if self.registered && unsafe { UnregisterHotKey(self.hwnd, self.id) } != 0 {
            self.registered = false;
        }
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.release();
        unsafe { KillTimer(self.hwnd, self.timer) };
    }
}

pub(super) fn arm(service: &Service, key: Trigger, time: u32) -> bool {
    drop(PENDING.take());
    // The normal hook has a thread message pump. The fallback hook runs
    // on the desktop HWND's thread and receives messages via that HWND.
    let host = service.session.host as HWND;
    let hwnd = if unsafe {
        GetWindowThreadProcessId(host, std::ptr::null_mut()) == GetCurrentThreadId()
    } {
        host
    } else {
        std::ptr::null_mut()
    };
    let id = NEXT.replace(if NEXT.get() == 0xbfff {
        0x8000
    } else {
        NEXT.get() + 1
    });
    // If another hook consumes the press there may be no WM_HOTKEY.
    let timer = unsafe { SetTimer(hwnd, id as usize, TTL, None) };
    if timer == 0 {
        return false;
    }
    let mut registration = Registration {
        hwnd,
        id,
        timer: if hwnd.is_null() { timer } else { id as usize },
        registered: false,
    };
    if unsafe { RegisterHotKey(hwnd, id, MOD_NOREPEAT, VK_SPACE.into()) } == 0 {
        return false;
    }
    registration.registered = true;
    PENDING.set(Some(Press {
        key,
        time,
        session: Arc::downgrade(&service.session),
        registration,
    }));
    true
}

pub(super) fn released() {
    // The key-up can precede retrieval of an already posted WM_HOTKEY.
    let pending = PENDING.take();
    if let Some(mut press) = pending {
        press.registration.release();
        PENDING.set(Some(press));
    }
}

pub(in crate::desktop) fn native_message(
    hwnd: HWND,
    msg: u32,
    w: usize,
    l: isize,
    time: u32,
) -> bool {
    let Some(press) = PENDING.with_borrow_mut(|slot| {
        let r = &slot.as_ref()?.registration;
        if r.hwnd == hwnd
            && ((msg == WM_HOTKEY && w == r.id as usize)
                || (msg == WM_TIMER && w == r.timer && l == 0))
        {
            slot.take()
        } else {
            None
        }
    }) else {
        return false;
    };
    let Press {
        key,
        session,
        registration,
        time: down,
    } = press;
    drop(registration);
    if msg == WM_TIMER
        || (l as u32 >> 16) != u32::from(VK_SPACE)
        || (l as u32 & 0xffff & !MOD_NOREPEAT) != 0
        || time.wrapping_sub(down) > TTL
        || key.started.elapsed() > Duration::from_millis(TTL.into())
    {
        crate::platform_log::record("preview_hotkey_missed", None, None);
        return true;
    }
    let jobs = {
        let service = SERVICE.read().unwrap();
        let Some(service) = service.as_ref() else {
            return true;
        };
        if !session.ptr_eq(&Arc::downgrade(&service.session))
            || service
                .session
                .ime_owner
                .load(std::sync::atomic::Ordering::Acquire)
                == key.candidate.focus.root
        {
            return true;
        }
        service.jobs.clone()
    };
    if key.revision != selection::revision()
        || interaction::busy()
        || !blacklist::allows_preview()
        || Focus::current() != Some(key.candidate.focus)
        || !key.previous.still_foreground()
    {
        return true;
    }
    // Request delegation on the actual hotkey delivery, before looking
    // up neighboring files. The worker rechecks the original selection.
    let source = Source::direct(
        SHELL_SELECTION,
        crate::library::quick_preview::PLUGIN,
        key.previous,
        false,
    );
    if jobs.try_send(Job::Trigger(key, source)).is_err() {
        crate::platform_log::record("preview_queue_busy", None, None);
    }
    true
}
