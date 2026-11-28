use super::*;
use std::{cell::Cell, ptr::null_mut};

const ORIGINAL: MouseRecipient = MouseRecipient {
    root: 1,
    root_pid: 3,
    child: 2,
    child_pid: 3,
};

fn no_directed_up() -> Option<fn() -> bool> {
    Some(|| panic!("unexpected directed UP"))
}

#[test]
fn stable_click_round_trips_a_32_bit_token_and_preserves_its_trace_id() {
    let stream = RIGHT.with(Arc::clone);
    let token = 0xe314_725a;
    let point = Point(1, 2);
    let events = Click::native_events(point, point, token).unwrap();
    let route = |event: &INPUT, down| {
        let mouse = unsafe { event.Anonymous.mi };
        assert_eq!(
            mouse.dwFlags,
            if down {
                MOUSEEVENTF_RIGHTDOWN
            } else {
                MOUSEEVENTF_RIGHTUP
            }
        );
        // The Win10 mouse stack retains just the DWORD from dwExtraInfo.
        let received = mouse.dwExtraInfo as u32 as usize;
        assert_eq!(mouse.dwExtraInfo, received);
        let (wire_token, trace_id) = tagged(received).unwrap();
        assert_eq!((wire_token, trace_id), (token, 74));
        assert!(stream.route_native(wire_token, down, Some(ORIGINAL)));
        if down {
            stream.acknowledge_down(wire_token, true);
        }
    };
    for inserted in [1, 2] {
        assert!(stream.insert_pair(
            token,
            74,
            ORIGINAL,
            &AtomicBool::new(false),
            || {
                assert_eq!(tagged(0), None);
                assert_eq!(tagged(token as usize - 1), None);
                route(&events[0], true);
                if inserted == 2 {
                    route(&events[1], false);
                }
                inserted
            },
            || {
                assert_eq!(inserted, 1);
                route(&repair_release(token), false);
                true
            },
            no_directed_up
        ));
    }
    assert_eq!(tagged(token as usize), None);
}

fn unobserved_pair(token: u32) -> NativePair {
    NativePair {
        token,
        trace_id: token as usize + 100,
        recipient: ORIGINAL,
        down: None,
        forwarded_down: false,
        up: None,
    }
}

#[test]
fn missing_callbacks_keep_exact_tokens_and_bound_native_replay() {
    let stream = ButtonStream::default();
    let limit = tokens::MAX_OUTSTANDING as u32;
    {
        let mut queue = stream.native.lock().unwrap();
        for token in 1..=limit {
            assert!(queue.can_insert());
            queue.active = Some(unobserved_pair(token));
            queue.retire(2, true, &mut None);
        }
    }
    assert_eq!(
        stream.native_token(|| panic!("full queue must go directed")),
        None
    );
    assert!(!stream.route_native(1, true, Some(ORIGINAL)));
    assert_eq!(stream.native.lock().unwrap().trace_id(1), Some(101));
    assert!(!stream.route_native(1, false, Some(ORIGINAL)));
    let mut candidates = [0, 0xff51_5705, 2, 67].into_iter();
    assert_eq!(stream.native_token(|| candidates.next().unwrap()), Some(67));
    let queue = stream.native.lock().unwrap();
    assert_eq!(queue.trace_id(1), None);
    assert_eq!(queue.trace_id(2), Some(102));
}

#[test]
fn partial_insert_reserves_only_endpoints_accepted_by_windows() {
    let stream = ButtonStream::default();
    {
        let mut queue = stream.native.lock().unwrap();
        queue.active = Some(unobserved_pair(1));
        queue.retire(0, false, &mut None);
        assert_eq!(queue.trace_id(1), None);
        queue.active = Some(unobserved_pair(2));
        queue.retire(1, false, &mut None);
    }
    assert!(!stream.route_native(2, false, Some(ORIGINAL)));
    assert_eq!(stream.native.lock().unwrap().trace_id(2), Some(102));
    assert!(!stream.route_native(2, true, Some(ORIGINAL)));
    assert_eq!(stream.native.lock().unwrap().trace_id(2), None);
}

#[test]
fn late_up_belongs_only_to_the_original_receiver_and_owner() {
    let other = MouseRecipient {
        child: 9,
        ..ORIGINAL
    };
    for (owner, receiver, allow) in [
        (RightOwner::Replay(5, ORIGINAL), ORIGINAL, true),
        (RightOwner::Replay(5, ORIGINAL), other, false),
        (RightOwner::Native, ORIGINAL, false),
        (RightOwner::Replay(6, ORIGINAL), ORIGINAL, false),
    ] {
        let stream = ButtonStream::default();
        {
            let mut queue = stream.native.lock().unwrap();
            queue.active = Some(NativePair {
                down: Some(true),
                forwarded_down: true,
                ..unobserved_pair(5)
            });
            queue.retire(2, true, &mut None);
        }
        *stream.owner.lock().unwrap() = owner;
        assert_eq!(stream.route_native(5, false, Some(receiver)), allow);
        assert_eq!(stream.native.lock().unwrap().trace_id(5), None);
    }
}

#[test]
fn pending_down_ack_suppresses_early_up_and_repairs_only_confirmed_missing_releases() {
    for (up_enqueued, forwarded, still_owner) in [
        (true, true, true),
        (true, false, true),
        (false, true, true),
        (false, false, true),
        (false, true, false),
    ] {
        let stream = ButtonStream::default();
        let posted = Arc::new(AtomicUsize::new(0));
        let count = posted.clone();
        assert!(!stream.insert_pair(
            9,
            81,
            ORIGINAL,
            &AtomicBool::new(false),
            || {
                assert!(stream.route_native(9, true, Some(ORIGINAL)));
                if up_enqueued { 2 } else { 1 }
            },
            || false,
            || Some(move || {
                count.fetch_add(1, Ordering::Relaxed);
                true
            })
        ));
        assert_eq!(stream.native.lock().unwrap().trace_id(9), Some(81));
        if up_enqueued {
            // A nested UP reaches the hook before CallNextHookEx returns for DOWN.
            assert!(!stream.route_native(9, false, Some(ORIGINAL)));
        }
        if !still_owner {
            *stream.owner.lock().unwrap() = RightOwner::Native;
        }
        assert_eq!(posted.load(Ordering::Relaxed), 0);
        stream.acknowledge_down(9, forwarded);
        stream.acknowledge_down(9, forwarded);
        assert_eq!(
            posted.load(Ordering::Relaxed),
            usize::from(forwarded && still_owner)
        );
        assert_eq!(stream.native.lock().unwrap().trace_id(9), None);
    }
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
                0,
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
        stream.acknowledge_down(11, true);
        assert!(!stream.route_native(10, false, Some(ORIGINAL)));
        assert!(stream.route_native(11, false, Some(ORIGINAL)));
        assert!(replay.join().unwrap());
    });
    assert!(!stream.insert_pair(
        12,
        0,
        ORIGINAL,
        &stop,
        || panic!("DOWN during shutdown"),
        || panic!(),
        no_directed_up
    ));

    stop.store(false, Ordering::Release);
    let delivered = stream.insert_pair(
        13,
        0,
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
        stream.acknowledge_down(id, true);
        1
    };
    assert!(stream.insert_pair(
        21,
        0,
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
        0,
        ORIGINAL,
        &stop,
        || inserted(22),
        || {
            attempts.set(attempts.get() + 1);
            false
        },
        || None::<fn() -> bool>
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
        0,
        ORIGINAL,
        &stop,
        || {
            assert!(stream.route_native(24, true, Some(ORIGINAL)));
            stream.acknowledge_down(24, true);
            stop.store(true, Ordering::Release);
            1
        },
        || {
            assert!(!stream.route_native(24, false, Some(next_window)));
            true
        },
        || None::<fn() -> bool>,
    ));
    // The only inserted UP was already rejected. A later event with this tag
    // cannot stand in for it.
    assert!(!stream.route_native(24, false, Some(ORIGINAL)));
    assert_eq!(stream.native.lock().unwrap().trace_id(24), None);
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
            root_pid: std::process::id(),
            child: hwnd,
            child_pid: std::process::id(),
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
            0,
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
            || Some(move || post(original, WM_RBUTTONUP))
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
    for (token, forwarded) in [(id, true), (id + 2, false)] {
        assert!(!stream.insert_pair(
            token,
            0,
            ORIGINAL,
            &stop,
            || {
                assert!(stream.route_native(token, true, Some(ORIGINAL)));
                stream.acknowledge_down(token, forwarded);
                if !forwarded {
                    assert!(!stream.route_native(token, false, None));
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
            0,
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
