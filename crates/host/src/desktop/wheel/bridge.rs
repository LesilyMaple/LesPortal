//! One direction of the input/render bridge. Only the receiver pumps Win32 messages.
use std::{
    cell::Cell,
    io,
    marker::PhantomData,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
    rc::Rc,
    sync::{Arc, mpsc},
};
use windows_sys::Win32::{
    Foundation::{WAIT_FAILED, WAIT_TIMEOUT},
    System::Threading::{CreateEventW, SetEvent},
    UI::WindowsAndMessaging::{
        MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_NOREMOVE, PM_REMOVE,
        PeekMessageW, QS_ALLINPUT, WM_QUIT,
    },
};

pub(super) struct Sender<T> {
    tx: Option<mpsc::Sender<T>>,
    wake: Arc<OwnedHandle>,
}

pub(super) struct Receiver<T> {
    rx: mpsc::Receiver<T>,
    wake: Arc<OwnedHandle>,
    native_next: Cell<bool>,
    _thread: PhantomData<Rc<()>>,
}

pub(super) enum Next<T> {
    Item(T),
    Message,
    Idle,
    Quit,
}

pub(super) fn channel<T>() -> Result<(Sender<T>, Receiver<T>), String> {
    // Ensure the creating thread can receive native messages before it advertises readiness.
    unsafe { PeekMessageW(&mut MSG::default(), null_mut(), 0, 0, PM_NOREMOVE) };
    let event = unsafe { CreateEventW(null(), 0, 0, null()) };
    if event.is_null() {
        return Err(io::Error::last_os_error().to_string());
    }
    let wake = Arc::new(unsafe { OwnedHandle::from_raw_handle(event) });
    let (tx, rx) = mpsc::channel();
    Ok((
        Sender {
            tx: Some(tx),
            wake: wake.clone(),
        },
        Receiver {
            rx,
            wake,
            native_next: Cell::new(true),
            _thread: PhantomData,
        },
    ))
}

impl<T> Sender<T> {
    pub(super) fn send(&self, message: T) -> bool {
        self.tx.as_ref().is_some_and(|tx| tx.send(message).is_ok())
            && unsafe { SetEvent(self.wake.as_raw_handle()) != 0 }
    }
}

impl<T> Drop for Sender<T> {
    fn drop(&mut self) {
        // Disconnect before waking so an empty receiver cannot sleep through shutdown.
        drop(self.tx.take());
        unsafe { SetEvent(self.wake.as_raw_handle()) };
    }
}

impl<T> Receiver<T> {
    pub(super) fn next(&self, msg: &mut MSG, timeout_ms: u32) -> Result<Next<T>, String> {
        loop {
            // Alternate priority so sustained pointer traffic cannot starve either queue.
            for _ in 0..2 {
                let native = self.native_next.get();
                self.native_next.set(!native);
                if native {
                    if unsafe { PeekMessageW(msg, null_mut(), 0, 0, PM_REMOVE) } != 0 {
                        return Ok(if msg.message == WM_QUIT {
                            Next::Quit
                        } else {
                            Next::Message
                        });
                    }
                } else {
                    match self.rx.try_recv() {
                        Ok(item) => return Ok(Next::Item(item)),
                        Err(mpsc::TryRecvError::Disconnected) => return Ok(Next::Quit),
                        Err(mpsc::TryRecvError::Empty) => {}
                    }
                }
            }
            // The auto-reset event can coalesce sends. Always inspect both queues before
            // sleeping again, including after a nested native loop consumed a message.
            let event = self.wake.as_raw_handle();
            let result = unsafe {
                MsgWaitForMultipleObjectsEx(1, &event, timeout_ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
            };
            match result {
                WAIT_TIMEOUT => return Ok(Next::Idle),
                WAIT_FAILED => return Err(io::Error::last_os_error().to_string()),
                _ => {}
            }
        }
    }
}
