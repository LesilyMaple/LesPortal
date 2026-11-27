use super::*;
use std::{cell::Cell, ptr::null_mut};

#[test]
fn native_pair_waits_for_hook_and_rejects_a_new_native_press() {
    let stream = ButtonStream::default();
    let stop = AtomicBool::new(false);
    let (inserted, receive) = mpsc::sync_channel(0);
    thread::scope(|scope| {
        let replay = scope.spawn(|| {
            stream.insert_pair(
                11,
                &stop,
                || {
                    inserted.send(()).unwrap();
                    2
                },
                || panic!("duplicate UP"),
            )
        });
        receive.recv().unwrap();
        // The worker stays alive across shutdown to receive the hook's decision.
        stop.store(true, Ordering::Release);
        assert!(!replay.is_finished());
        assert!(stream.route_native(11, true));
        assert!(!stream.route_native(10, false));
        assert!(stream.route_native(11, false));
        assert!(replay.join().unwrap());
    });
    assert!(!stream.insert_pair(12, &stop, || panic!("DOWN during shutdown"), || panic!()));

    stop.store(false, Ordering::Release);
    let delivered = stream.insert_pair(
        13,
        &stop,
        || {
            *stream.owner.lock().unwrap() = RightOwner::Native;
            assert!(!stream.route_native(13, true));
            assert!(!stream.route_native(13, false));
            2
        },
        || panic!("both events were already inserted"),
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
        assert!(stream.route_native(id, true));
        1
    };
    assert!(stream.insert_pair(
        21,
        &stop,
        || inserted(21),
        || {
            attempts.set(attempts.get() + 1);
            if attempts.get() == 1 {
                return false;
            }
            assert!(stream.route_native(21, false));
            true
        }
    ));
    assert_eq!(attempts.get(), 2);
    assert!(!stream.route_native(21, false));
    attempts.set(0);
    assert!(!stream.insert_pair(
        22,
        &stop,
        || inserted(22),
        || {
            attempts.set(attempts.get() + 1);
            false
        }
    ));
    assert_eq!(attempts.get(), 4);
    *stream.owner.lock().unwrap() = RightOwner::Native;
    assert!(!stream.route_native(22, false));
    assert!(*stream.owner.lock().unwrap() == RightOwner::Native);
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
