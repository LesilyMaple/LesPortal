use super::*;

fn static_pair(token: u32) -> [INPUT; 2] {
    Click::native_events(Point(2, 3), Point(2, 3), token).unwrap()
}

fn accepted_down(tags: &mut Tags, generation: usize, activity: usize) -> (u32, u32) {
    let (token, time) = tags.normal(1, 0, generation, activity, 100);
    assert_eq!(
        tags.route(token, true, time, generation, activity),
        ButtonRoute::Forward
    );
    (token, time)
}

fn partial_events(state: &Mutex<ButtonStream>, activity: usize) -> [INPUT; 2] {
    let (token, time) = accepted_down(&mut state.lock().unwrap().tags, 0, activity);
    let mut events = static_pair(token);
    for event in &mut events {
        let mut mouse = unsafe { event.Anonymous.mi };
        mouse.time = time;
        event.Anonymous.mi = mouse;
    }
    events
}

#[test]
fn queued_click_survives_a_repeated_move_at_its_release_position_only() {
    let last = Cell::new(None);
    let down = Point(10, 20);
    let up = Point(11, 20);
    for (message, point, changed) in [
        (WM_RBUTTONDOWN, down, true),
        (WM_RBUTTONUP, up, true),
        (WM_MOUSEMOVE, up, false),
        (WM_MOUSEMOVE, down, true),
        (WM_MOUSEMOVE, up, true),
        (WM_MOUSEWHEEL, up, true),
    ] {
        assert_eq!(mouse_activity_changed(&last, message, point), changed);
    }
}

#[test]
fn input_after_release_is_visible_across_threads() {
    let at_release = input_activity();
    thread::spawn(note_input_activity).join().unwrap();
    assert_ne!(input_activity(), at_release);
}

#[test]
fn preempted_submission_cannot_move_click_or_issue_a_standalone_release() {
    for (generation, activity) in [(5, 9), (4, 10)] {
        for move_first in [true, false] {
            let mut tags = Tags::default();
            let (token, time) = tags.normal(24, 26, 4, 9, 1000);
            let stale = ButtonRoute::PairSuperseded(24);
            if move_first {
                assert_eq!(tags.move_route(token, time, generation, activity), stale);
            }
            assert_eq!(
                tags.route(token, true, time, generation, activity),
                if move_first {
                    ButtonRoute::Suppress
                } else {
                    stale
                }
            );
            assert_eq!(
                tags.move_route(token, time, generation, activity),
                ButtonRoute::Suppress
            );
            assert_eq!(
                tags.route(token, false, time, generation, activity),
                ButtonRoute::Suppress
            );
            let repair = tags
                .repair(24, 26, generation, Some(activity), time)
                .unwrap();
            assert_eq!(
                tags.route(repair, false, 0, generation, activity),
                ButtonRoute::Suppress
            );
            assert_eq!(
                tags.move_route(repair, 0, generation, activity),
                ButtonRoute::Suppress
            );
        }
    }
}

#[test]
fn missing_normal_callbacks_cannot_exhaust_or_borrow_the_next_click() {
    let mut tags = Tags::default();
    let tick = u64::from(u32::MAX) - 1;
    let (token, first) = tags.normal(24, 26, 4, 9, tick);
    let mut times = std::collections::BTreeSet::from([first]);
    let mut latest = first;
    for id in 25..300 {
        let (next, time) = tags.normal(id, 0, 4, 9, tick);
        assert_eq!(next, token);
        assert!(time != 0 && times.insert(time));
        latest = time;
    }
    assert_eq!(tags.trace_id(token, first), Some(0));
    assert_eq!(tags.route(token, true, first, 4, 9), ButtonRoute::Suppress);
    assert_eq!(tags.move_route(token, first, 4, 9), ButtonRoute::Suppress);
    assert_eq!(tags.route(token, true, latest, 4, 9), ButtonRoute::Forward);
    assert_eq!(tags.route(token, false, first, 4, 9), ButtonRoute::Suppress);
    assert_eq!(tags.route(token, false, latest, 4, 9), ButtonRoute::Forward);
}

#[test]
fn micro_movement_replays_each_physical_endpoint_and_finishes_at_release() {
    let (x, y, width, height) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    let down = Point(x, y);
    let up = Point(x + 1, y + 1);
    let events = Click::native_events(down, up, 6);
    if !(2..=65536).contains(&width) || !(2..=65536).contains(&height) {
        assert!(events.is_none());
        return;
    }
    let position = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
    for (input, (point, button)) in events
        .unwrap()
        .iter()
        .zip([(down, MOUSEEVENTF_RIGHTDOWN), (up, MOUSEEVENTF_RIGHTUP)])
    {
        let mouse = unsafe { input.Anonymous.mi };
        assert_eq!(mouse.dwFlags, position | button);
        assert_eq!(
            i64::from(x) + i64::from(mouse.dx) * i64::from(width) / 65536,
            i64::from(point.0)
        );
        assert_eq!(
            i64::from(y) + i64::from(mouse.dy) * i64::from(height) / 65536,
            i64::from(point.1)
        );
    }
    assert!(Click::native_events(Point(x - 1, y), up, 6).is_none());
}

#[test]
fn stationary_click_uses_two_buttons_without_moving_the_pointer() {
    let mut tags = Tags::default();
    let (token, time) = tags.normal(1, 74, 1, 7, 100);
    let events = static_pair(token);
    for (event, flag) in events
        .iter()
        .zip([MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP])
    {
        let mouse = unsafe { event.Anonymous.mi };
        assert_eq!(mouse.dwFlags, flag);
        assert_eq!(mouse.dwExtraInfo, token as usize);
        assert_eq!(tags.trace_id(mouse.dwExtraInfo as u32, time), Some(74));
    }
    // Capture can move from a menu to the taskbar, and UP can reenter before
    // CallNextHookEx returns for DOWN. Deliver the matching UP once.
    assert_eq!(tags.route(token, true, time, 1, 7), ButtonRoute::Forward);
    assert_eq!(tags.route(token, false, time, 2, 9), ButtonRoute::Forward);
    assert_eq!(tags.route(token, false, time, 2, 9), ButtonRoute::Suppress);
    assert_eq!(tags.trace_id(0, time), None);
}

#[test]
fn normal_click_commits_without_waiting_for_a_hook_receipt() {
    let right = Mutex::new(ButtonStream::default());
    let mut calls = 0;
    let result = submit_pair(
        &right,
        0,
        7,
        0,
        &static_pair(80),
        || None,
        |events| {
            calls += 1;
            assert_eq!(events.len(), 2);
            // Simulate another hook callback while SendInput is on the stack.
            right.lock().unwrap().generation += 1;
            (2, None)
        },
    );
    assert!(result.is_ok());
    assert_eq!(calls, 1);
}

#[test]
fn insertion_failure_preserves_the_count_and_error_without_repeating_the_pair() {
    let right = Mutex::new(ButtonStream::default());
    let failure = submit_pair(
        &right,
        0,
        7,
        0,
        &static_pair(80),
        || None,
        |events| {
            assert_eq!(events.len(), 2);
            (0, Some(5))
        },
    )
    .unwrap_err();
    assert_eq!(
        (failure.id, failure.stage, failure.inserted, failure.win32),
        (7, "send_input", Some(0), Some(5))
    );
    assert!(!failure.stale);
}

#[test]
fn one_inserted_event_repairs_only_up_once_even_when_it_fails() {
    for repair_succeeds in [true, false] {
        let right = Mutex::new(ButtonStream::default());
        let mut calls = 0;
        let result = submit_pair(
            &right,
            0,
            8,
            70,
            &partial_events(&right, 0),
            || None,
            |events| {
                calls += 1;
                match calls {
                    1 => {
                        assert_eq!(events.len(), 2);
                        (1, None)
                    }
                    2 => {
                        assert_eq!(events.len(), 1);
                        let mouse = unsafe { events[0].Anonymous.mi };
                        assert_eq!(mouse.dwFlags, MOUSEEVENTF_RIGHTUP);
                        let token = mouse.dwExtraInfo as u32;
                        let mut state = right.lock().unwrap();
                        assert_eq!(state.tags.trace_id(token, 0), Some(70));
                        if repair_succeeds {
                            assert_eq!(
                                state.tags.route(token, false, 0, 0, 0),
                                ButtonRoute::Forward
                            );
                            (1, None)
                        } else {
                            (0, Some(5))
                        }
                    }
                    _ => panic!("duplicate repair"),
                }
            },
        );
        assert_eq!(calls, 2);
        if repair_succeeds {
            result.unwrap();
        } else {
            let failure = result.unwrap_err();
            assert_eq!(
                (failure.stage, failure.inserted, failure.win32),
                ("partial_up_failed", Some(1), Some(5))
            );
        }
    }
}

#[test]
fn partial_pair_never_releases_a_new_physical_or_forwarded_owner() {
    let right = Mutex::new(ButtonStream::default());
    let result = submit_pair(
        &right,
        0,
        10,
        0,
        &static_pair(83),
        || None,
        |events| {
            assert_eq!(events.len(), 2);
            right.lock().unwrap().generation += 1;
            (1, None)
        },
    );
    let failure = result.unwrap_err();
    assert!(failure.stale);
    assert_eq!(failure.inserted, Some(1));

    let mut tags = Tags::default();
    let first = tags.repair(300, 4, 2, None, 99).unwrap();
    let (_, time) = accepted_down(&mut tags, 3, 0);
    let second = tags.repair(300, 6, 3, None, time).unwrap();
    assert_eq!(
        tags.route(first, false, 0, 3, 0),
        ButtonRoute::Superseded(300)
    );
    assert_eq!(tags.route(second, false, 0, 3, 0), ButtonRoute::Forward);
}

#[test]
fn partial_micro_movement_restores_only_an_unchanged_pointer_and_route() {
    let down = Point(7, 8);
    let up = Point(9, 10);
    for (cursor, activity, same_route, restore) in [
        (down, 5, true, true),
        (up, 5, true, false),
        (Point(8, 8), 5, true, false),
        (down, 6, true, false),
        (down, 5, false, false),
    ] {
        let state = Mutex::new(ButtonStream::default());
        let mut events = partial_events(&state, 5);
        let mut original_up = unsafe { events[1].Anonymous.mi };
        original_up.dwFlags |= MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
        original_up.dx = 893;
        original_up.dy = 1234;
        events[1].Anonymous.mi = original_up;
        let mut calls = 0;
        submit_pair(
            &state,
            0,
            15,
            0,
            &events,
            || repair_at_origin(down, cursor, 5, activity).filter(|_| same_route),
            |submitted| {
                calls += 1;
                if calls == 1 {
                    return (1, None);
                }
                assert_eq!(submitted.len(), 1);
                let mouse = unsafe { submitted[0].Anonymous.mi };
                let token = mouse.dwExtraInfo as u32;
                let mut state = state.lock().unwrap();
                if restore {
                    assert_eq!(
                        (mouse.dwFlags, mouse.dx, mouse.dy),
                        (original_up.dwFlags, 893, 1234)
                    );
                    assert_eq!(
                        state.tags.move_route(token, 0, 0, activity),
                        ButtonRoute::Forward
                    );
                } else {
                    assert_eq!(
                        (mouse.dwFlags, mouse.dx, mouse.dy),
                        (MOUSEEVENTF_RIGHTUP, 0, 0)
                    );
                }
                assert_eq!(
                    state.tags.route(token, false, 0, 0, activity),
                    ButtonRoute::Forward
                );
                (1, None)
            },
        )
        .unwrap();
        assert_eq!(calls, 2);
    }
}

#[test]
fn delayed_repair_movement_cannot_override_new_input_even_after_button_up() {
    for (generation, activity) in [(2, 24), (3, 23)] {
        let mut tags = Tags::default();
        let (_, time) = accepted_down(&mut tags, 2, 23);
        let repair = tags.repair(300, 5, 2, Some(23), time).unwrap();
        assert_eq!(tags.route(repair, false, 0, 2, 23), ButtonRoute::Forward);
        assert_eq!(tags.trace_id(repair, 0), Some(5));
        assert_eq!(
            tags.move_route(repair, 0, generation, activity),
            ButtonRoute::Suppress
        );
        assert_eq!(tags.trace_id(repair, 0), None);
    }
}

#[test]
fn regular_clicks_keep_working_when_repair_callbacks_are_missing() {
    let mut tags = Tags::default();
    let mut waiting = Vec::new();
    while let Some(repair) = tags.repair(300, 8, 1, None, 99) {
        waiting.push(repair);
    }
    let (normal, time) = accepted_down(&mut tags, 1, 0);
    assert_eq!(tags.route(normal, false, time, 1, 0), ButtonRoute::Forward);
    for repair in waiting {
        assert_eq!(
            tags.route(repair, false, 0, 2, 0),
            ButtonRoute::Superseded(300)
        );
    }
    assert!(tags.repair(300, 12, 2, None, time).is_some());
}

#[test]
fn directed_pair_completes_a_queued_down_during_shutdown_and_blocks_new_work() {
    // This uses only the calling thread's private message queue.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            windows_sys::w!("STATIC"),
            std::ptr::null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    };
    assert!(!hwnd.is_null());
    let post = |msg| {
        if unsafe { PostMessageW(hwnd, msg, 0, 0) } != 0 {
            Ok(())
        } else {
            Err(TargetError {
                stage: "post",
                win32: Some(unsafe { GetLastError() }),
                stale: false,
            })
        }
    };
    let right = Mutex::new(ButtonStream::default());
    let stopping = Cell::new(false);
    let attempts = Cell::new(0);
    post_directed(
        &right,
        0,
        || !stopping.get(),
        Some(|| {
            post(WM_RBUTTONDOWN)?;
            stopping.set(true);
            Ok(())
        }),
        || {
            attempts.set(attempts.get() + 1);
            if attempts.get() == 1 {
                Err(TargetError {
                    stage: "post_up",
                    win32: Some(1816),
                    stale: false,
                })
            } else {
                post(WM_RBUTTONUP)
            }
        },
        || unsafe { IsWindow(hwnd) != 0 },
    )
    .unwrap();
    let blocked = post_directed(
        &right,
        1,
        || !stopping.get(),
        Some(|| panic!("new DOWN during shutdown")),
        || panic!("unexpected UP"),
        || true,
    )
    .unwrap_err();
    assert_eq!((blocked.stale, blocked.stage), (true, "direct_superseded"));
    let mut observed = Vec::new();
    let mut msg = MSG::default();
    while unsafe { PeekMessageW(&mut msg, hwnd, WM_RBUTTONDOWN, WM_RBUTTONUP, PM_REMOVE) } != 0 {
        observed.push(msg.message);
    }
    assert_ne!(unsafe { DestroyWindow(hwnd) }, 0);
    assert_eq!(observed, [WM_RBUTTONDOWN, WM_RBUTTONUP]);
    assert_eq!(attempts.get(), 2);
}

#[test]
fn directed_repair_preserves_a_new_owner_and_stops_for_a_destroyed_receiver() {
    for recipient_alive in [true, false] {
        let state = Mutex::new(ButtonStream::default());
        let attempts = Cell::new(0);
        let result = post_directed(
            &state,
            0,
            || true,
            Some(|| Ok(())),
            || {
                attempts.set(attempts.get() + 1);
                Err(TargetError {
                    stage: "post_up",
                    win32: Some(1816),
                    stale: false,
                })
            },
            || {
                if recipient_alive {
                    state.lock().unwrap().generation += 1;
                }
                recipient_alive
            },
        );
        let failure = result.unwrap_err();
        assert!(failure.stale);
        assert_eq!(
            failure.stage,
            if recipient_alive {
                "direct_release_superseded"
            } else {
                "direct_release_target_lost"
            }
        );
        assert_eq!(attempts.get(), 1);
    }
}

#[test]
fn stale_directed_click_never_posts_either_endpoint() {
    let state = Mutex::new(ButtonStream::default());
    for (expected_generation, still_current) in [(1, true), (0, false)] {
        let issue = post_directed(
            &state,
            expected_generation,
            || still_current,
            Some(|| panic!("stale DOWN")),
            || panic!("stale UP"),
            || true,
        )
        .unwrap_err();
        assert_eq!((issue.stage, issue.stale), ("direct_superseded", true));
    }
}

#[test]
fn a_queued_repair_rejected_by_the_hook_reports_its_gesture_once_after_unlock() {
    let state = Mutex::new(ButtonStream::default());
    let mut queued_up = 0;
    let mut events = static_pair(81);
    events[1] = mouse_input(
        MOUSEEVENTF_RIGHTUP | MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE,
        81,
    );
    submit_pair(
        &state,
        0,
        912,
        6,
        &events,
        || Some(2),
        |events| {
            if events.len() == 1 {
                queued_up = unsafe { events[0].Anonymous.mi.dwExtraInfo } as u32;
            }
            (1, None)
        },
    )
    .unwrap();
    state.lock().unwrap().generation += 1;
    let mut observed = Vec::new();
    let mut report = |issue: &ReplayFailure| {
        assert!(state.try_lock().is_ok());
        observed.push(*issue);
    };
    // Neither an unrelated DOWN nor a repeated UP owns this diagnosis.
    assert!(!route_button(&state, queued_up, true, 0, &mut report));
    assert!(!route_button(&state, queued_up, false, 0, &mut report));
    assert!(!route_button(&state, queued_up, false, 0, &mut report));
    let [issue] = observed.as_slice() else {
        panic!("one rejection expected")
    };
    assert_eq!(issue.id, 912);
    assert_eq!(issue.stage, "partial_superseded");
    assert_eq!(
        (issue.inserted, issue.win32, issue.stale),
        (Some(1), None, true)
    );
}
