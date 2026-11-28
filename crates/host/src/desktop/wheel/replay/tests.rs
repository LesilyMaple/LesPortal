use super::*;
use std::{cell::Cell, ptr::null_mut};

const ORIGINAL: MouseRecipient = MouseRecipient {
    root: 1,
    child: 2,
    pid: 3,
};

fn no_directed_up() -> Option<fn() -> bool> {
    panic!("unexpected directed UP")
}

#[test]
fn native_pair_waits_for_hook_and_rejects_a_new_native_press() {
    let stream = ButtonStream::default();
    let stop = AtomicBool::new(false);
    let (inserted, receive) = mpsc::sync_channel(0);
    thread::scope(|scope| {
        let replay = scope.spawn(|| {
            stream.insert_pair(
                11,
                ORIGINAL,
                &stop,
                || {
                    inserted.send(()).unwrap();
                    2
                },
                || panic!("duplicate UP"),
                no_directed_up,
            )
        });
        receive.recv().unwrap();
        // The worker stays alive across shutdown to receive the hook's decision.
        stop.store(true, Ordering::Release);
        assert!(!replay.is_finished());
        assert!(stream.route_native(11, true, Some(ORIGINAL)));
        assert!(!stream.route_native(10, false, Some(ORIGINAL)));
        assert!(stream.route_native(11, false, Some(ORIGINAL)));
        assert!(replay.join().unwrap());
    });
    assert!(!stream.insert_pair(
        12,
        ORIGINAL,
        &stop,
        || panic!("DOWN during shutdown"),
        || panic!(),
        no_directed_up
    ));

    stop.store(false, Ordering::Release);
    let delivered = stream.insert_pair(
        13,
        ORIGINAL,
        &stop,
        || {
            *stream.owner.lock().unwrap() = RightOwner::Native;
            assert!(!stream.route_native(13, true, Some(ORIGINAL)));
            assert!(!stream.route_native(13, false, Some(ORIGINAL)));
            2
        },
        || panic!("both events were already inserted"),
        no_directed_up,
    );
    assert!(!delivered);
    assert!(*stream.owner.lock().unwrap() == RightOwner::Native);
}

#[test]
fn partial_native_pair_retries_only_the_release_and_bounds_failure() {
    let stream = ButtonStream::default();
    let stop = AtomicBool::new(false);
    let attempts = Cell::new(0);
    let inserted = |id| {
        assert!(stream.route_native(id, true, Some(ORIGINAL)));
        1
    };
    assert!(stream.insert_pair(
        21,
        ORIGINAL,
        &stop,
        || inserted(21),
        || {
            attempts.set(attempts.get() + 1);
            if attempts.get() == 1 {
                return false;
            }
            assert!(stream.route_native(21, false, Some(ORIGINAL)));
            true
        },
        no_directed_up
    ));
    assert_eq!(attempts.get(), 2);
    assert!(!stream.route_native(21, false, Some(ORIGINAL)));
    attempts.set(0);
    assert!(!stream.insert_pair(
        22,
        ORIGINAL,
        &stop,
        || inserted(22),
        || {
            attempts.set(attempts.get() + 1);
            false
        },
        no_directed_up
    ));
    assert_eq!(attempts.get(), 4);
    *stream.owner.lock().unwrap() = RightOwner::Native;
    assert!(!stream.route_native(22, false, Some(ORIGINAL)));
    assert!(*stream.owner.lock().unwrap() == RightOwner::Native);
}

#[test]
fn partial_replay_never_releases_a_different_window_during_shutdown() {
    let stream = ButtonStream::default();
    let stop = AtomicBool::new(false);
    let next_window = MouseRecipient {
        child: 7,
        ..ORIGINAL
    };
    assert!(!stream.insert_pair(
        24,
        ORIGINAL,
        &stop,
        || {
            assert!(stream.route_native(24, true, Some(ORIGINAL)));
            stop.store(true, Ordering::Release);
            1
        },
        || {
            assert!(!stream.route_native(24, false, Some(next_window)));
            true
        },
        no_directed_up,
    ));
    // A callback arriving after the bounded wait must obey the same receiver check.
    assert!(!stream.route_native(24, false, None));
    assert!(!stream.route_native(24, false, Some(next_window)));
    assert!(stream.route_native(24, false, Some(ORIGINAL)));
    assert!(!stream.route_native(24, false, Some(ORIGINAL)));
}

fn receiver_queue() -> (
    MouseRecipient,
    mpsc::Sender<()>,
    thread::JoinHandle<Vec<u32>>,
) {
    let (ready, receive_hwnd) = mpsc::channel();
    let (finish, wait) = mpsc::channel();
    let worker = thread::spawn(move || {
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                windows_sys::w!("STATIC"),
                null_mut(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        assert!(!hwnd.is_null(), "{}", std::io::Error::last_os_error());
        ready.send(hwnd as usize).unwrap();
        let _ = wait.recv();
        let mut messages = Vec::new();
        let mut msg = MSG::default();
        while unsafe { PeekMessageW(&mut msg, hwnd, WM_RBUTTONDOWN, WM_RBUTTONUP, PM_REMOVE) } != 0
        {
            messages.push(msg.message);
        }
        assert_ne!(unsafe { DestroyWindow(hwnd) }, 0);
        messages
    });
    let hwnd = receive_hwnd.recv().unwrap();
    (
        MouseRecipient {
            root: hwnd,
            child: hwnd,
            pid: std::process::id(),
        },
        finish,
        worker,
    )
}

#[test]
fn rejected_native_up_completes_only_the_original_receiver_queue_even_while_stopping() {
    let (original, finish_a, queue_a) = receiver_queue();
    let (other, finish_b, queue_b) = receiver_queue();
    let post =
        |target: MouseRecipient, msg| unsafe { PostMessageW(target.child as _, msg, 0, 0) != 0 };
    let stream = ButtonStream::default();
    for inserted in [1, 2] {
        let id = 50 + inserted;
        let stop = AtomicBool::new(false);
        let route_up = || {
            if stream.route_native(id, false, Some(other)) {
                assert!(post(other, WM_RBUTTONUP));
            }
        };
        assert!(stream.insert_pair(
            id,
            original,
            &stop,
            || {
                assert!(stream.route_native(id, true, Some(original)));
                assert!(post(original, WM_RBUTTONDOWN));
                stream.acknowledge_down(id, true);
                stop.store(true, Ordering::Release);
                if inserted == 2 {
                    route_up();
                }
                inserted
            },
            || {
                assert_eq!(inserted, 1);
                route_up();
                true
            },
            || Some(|| post(original, WM_RBUTTONUP))
        ));
        assert!(!stream.route_native(id, false, Some(original)));
    }
    finish_a.send(()).unwrap();
    finish_b.send(()).unwrap();
    assert_eq!(
        queue_a.join().unwrap(),
        [WM_RBUTTONDOWN, WM_RBUTTONUP, WM_RBUTTONDOWN, WM_RBUTTONUP]
    );
    assert!(queue_b.join().unwrap().is_empty());
}

#[test]
fn missing_acknowledgement_or_new_owner_never_gets_a_directed_release() {
    let stream = ButtonStream::default();
    let stop = AtomicBool::new(false);
    let id = 61;
    for forwarded in [true, false] {
        assert!(!stream.insert_pair(
            id,
            ORIGINAL,
            &stop,
            || {
                assert!(stream.route_native(id, true, Some(ORIGINAL)));
                stream.acknowledge_down(id, forwarded);
                if !forwarded {
                    assert!(!stream.route_native(id, false, None));
                }
                2
            },
            || panic!("UP was already inserted"),
            no_directed_up
        ));
    }
    for original_live in [false, true] {
        assert!(!stream.insert_pair(
            id + 1,
            ORIGINAL,
            &stop,
            || {
                assert!(stream.route_native(id + 1, true, Some(ORIGINAL)));
                stream.acknowledge_down(id + 1, true);
                assert!(!stream.route_native(id + 1, false, None));
                2
            },
            || panic!("UP was already inserted"),
            || {
                if original_live {
                    *stream.owner.lock().unwrap() = RightOwner::Native;
                }
                original_live.then_some(|| panic!("new owner got the UP"))
            }
        ));
    }
}

#[test]
fn directed_pair_repairs_the_original_windows_message_queue_while_stopping() {
    // A message-only window belongs to this test's private thread queue; this never
    // moves the desktop pointer, installs a system hook, activates a window or sends input.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            windows_sys::w!("STATIC"),
            null_mut(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            null_mut(),
            null_mut(),
        )
    };
    assert!(!hwnd.is_null(), "{}", std::io::Error::last_os_error());
    let stream = ButtonStream::default();
    let stop = AtomicBool::new(false);
    let post = |msg| unsafe { PostMessageW(hwnd, msg, 0, 0) != 0 };
    let attempted = Cell::new(0);
    assert!(stream.post_pair(
        31,
        &stop,
        Some(|| {
            stop.store(true, Ordering::Release);
            post(WM_RBUTTONDOWN)
        }),
        || {
            attempted.set(attempted.get() + 1);
            attempted.get() >= 3 && post(WM_RBUTTONUP)
        },
        || unsafe { IsWindow(hwnd) != 0 }
    ));
    assert!(!stream.post_pair(
        32,
        &stop,
        Some(|| panic!("new DOWN during shutdown")),
        || panic!("unexpected UP"),
        || true
    ));
    let mut messages = Vec::new();
    let mut msg = MSG::default();
    while unsafe { PeekMessageW(&mut msg, hwnd, WM_RBUTTONDOWN, WM_RBUTTONUP, PM_REMOVE) } != 0 {
        messages.push(msg.message);
    }
    assert_ne!(unsafe { DestroyWindow(hwnd) }, 0);
    assert_eq!(messages, [WM_RBUTTONDOWN, WM_RBUTTONUP]);
    assert_eq!(attempted.get(), 3);
}

#[test]
fn failed_directed_release_never_releases_a_new_owner_or_an_invalid_recipient() {
    for recipient_valid in [true, false] {
        let stream = ButtonStream::default();
        let attempted = Cell::new(0);
        let stop = AtomicBool::new(false);
        assert!(!stream.post_pair(
            41,
            &stop,
            Some(|| true),
            || {
                attempted.set(attempted.get() + 1);
                false
            },
            || {
                if recipient_valid {
                    *stream.owner.lock().unwrap() = RightOwner::Native;
                }
                recipient_valid
            }
        ));
        assert_eq!(attempted.get(), 1);
    }
}
