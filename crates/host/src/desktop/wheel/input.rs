use super::*;
use std::cell::Cell;

thread_local! { static TRACE_CLICK: Cell<usize> = const { Cell::new(0) }; }

enum RightRelease {
    Pass,
    Consumed,
    Click {
        click: replay::Click,
        worker: mpsc::Sender<replay::Click>,
        stopping: Arc<AtomicBool>,
    },
}

impl RightRelease {
    fn consume(self, trace_id: usize) -> bool {
        match self {
            Self::Pass => false,
            Self::Consumed => true,
            Self::Click {
                click,
                worker,
                stopping,
            } => {
                // SendInput can re-enter the hook. The gesture and DRIVER borrow are gone.
                if let Err(issue) = click.submit(&worker, &stopping) {
                    timing::mark(
                        trace_id,
                        if issue.stale {
                            "replay_superseded"
                        } else {
                            "replay_failed"
                        },
                    );
                    diagnostics::report_from_hook(&issue);
                }
                true
            }
        }
    }
}

pub(super) unsafe extern "system" fn mouse_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && l != 0 {
        let info = unsafe { &*(l as *const MSLLHOOKSTRUCT) };
        let msg = w as u32;
        let right_button = matches!(msg, WM_RBUTTONDOWN | WM_RBUTTONUP);
        let injected = info.flags & LLMHF_INJECTED != 0;
        let tag = if injected && (right_button || msg == WM_MOUSEMOVE) {
            replay::tagged(info.dwExtraInfo)
        } else {
            None
        };
        if tag.is_none() {
            replay::note_input_activity();
            crate::desktop::selection::pointer_message(msg);
        } else if msg == WM_MOUSEMOVE && !replay::allow_tagged_move(info.dwExtraInfo) {
            return 1;
        }
        if injected {
            if right_button {
                let down = msg == WM_RBUTTONDOWN;
                if let Some(trace_id) = tag {
                    if !replay::allow_tagged(info.dwExtraInfo, down) {
                        return 1;
                    }
                    timing::mouse(
                        trace_id,
                        if down { "injected_down" } else { "injected_up" },
                        info.time,
                    );
                    let result = unsafe { CallNextHookEx(null_mut(), code, w, l) };
                    timing::mark(
                        trace_id,
                        if down {
                            "injected_down_forwarded"
                        } else {
                            "injected_up_forwarded"
                        },
                    );
                    return result;
                }
                replay::note_forwarded_right(down);
            }
        } else {
            if matches!(
                msg,
                WM_RBUTTONDOWN | WM_LBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
            ) {
                replay::note_physical_press();
            }
            if right_button {
                let down = msg == WM_RBUTTONDOWN;
                replay::note_physical_right(down);
                let id = if down {
                    let id = timing::new_click();
                    TRACE_CLICK.set(id);
                    id
                } else {
                    TRACE_CLICK.replace(0)
                };
                timing::mouse(
                    id,
                    if down { "physical_down" } else { "physical_up" },
                    info.time,
                );
                // Only the opt-in diagnostic run reserves odd clicks as native controls.
                if id % 2 == 0 {
                    let p = Point(info.pt.x, info.pt.y);
                    let endpoint = replay::Endpoint::capture(p);
                    let consumed = if down {
                        state(|d| d.begin(endpoint, id)).unwrap_or(false)
                    } else {
                        state(|d| d.release(endpoint, info.time, id))
                            .is_some_and(|release| release.consume(id))
                    };
                    if consumed {
                        timing::mark(id, if down { "down_consumed" } else { "up_consumed" });
                        return 1;
                    }
                }
                replay::note_forwarded_right(down);
                timing::mark(id, if down { "native_down" } else { "native_up" });
                let result = unsafe { CallNextHookEx(null_mut(), code, w, l) };
                timing::mark(
                    id,
                    if down {
                        "native_down_forwarded"
                    } else {
                        "native_up_forwarded"
                    },
                );
                return result;
            }
            if state(|d| d.mouse(msg, info)).unwrap_or(false) {
                return 1;
            }
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, w, l) }
}
pub(super) unsafe extern "system" fn key_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && l != 0 {
        replay::note_input_activity();
        let info = unsafe { &*(l as *const KBDLLHOOKSTRUCT) };
        if matches!(w as u32, WM_KEYDOWN | WM_SYSKEYDOWN) {
            crate::desktop::hotkey::key_down(info);
        }
        if info.flags & LLKHF_INJECTED == 0 && matches!(w as u32, WM_KEYDOWN | WM_SYSKEYDOWN) {
            replay::note_physical_press();
        }
        if info.vkCode == u32::from(VK_ESCAPE)
            && info.flags & LLKHF_INJECTED == 0
            && state(|d| match w as u32 {
                WM_KEYDOWN | WM_SYSKEYDOWN => d.cancel_key(CancelKey::Escape, true),
                WM_KEYUP | WM_SYSKEYUP => d.cancel_key(CancelKey::Escape, false),
                _ => false,
            })
            .unwrap_or(false)
        {
            return 1;
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, w, l) }
}

impl DriverState {
    fn passthrough(&mut self, start: Point, threshold: Point, reason: String) -> bool {
        self.blocked = Some(Blocked {
            start,
            threshold,
            reason: Some(reason),
        });
        false
    }
    fn begin(&mut self, press: replay::Endpoint, trace_id: usize) -> bool {
        let p = press.point;
        if self.session.is_some() {
            return true;
        }
        if super::super::interaction::active() {
            return false;
        }
        let inputs = self.latest.try_lock().ok().and_then(|s| s.clone());
        let Some(inputs) = inputs.filter(|s| s.enabled) else {
            return false;
        };
        // A gesture can begin over a different window from the one with keyboard focus.
        let chord = inputs
            .has_chords
            .then(crate::desktop::foreground::ChordOrigin::capture);
        let revision = crate::desktop::selection::revision();
        // Pin the original input receiver before doing any gesture preparation.
        let original = target::Target::at(p, self.integrity, trace_id);
        timing::mark(trace_id, "press_target_checked");
        let Some((geometry, threshold)) = target::screen(p, inputs.threshold, self.probe) else {
            return self.passthrough(p, Point(4, 4), zh!("wheel.runtime.screen").into());
        };
        let target = match original {
            Ok(t) => t,
            Err(reason) => return self.passthrough(p, threshold, reason),
        };
        timing::mark(trace_id, "press_screen_checked");
        timing::target(trace_id, target.pid);
        let tray_surface =
            target::tray_surface(target.hwnd(), target.pid).then_some(target.hwnd() as usize);
        match self.shell.press(tray_surface, p) {
            ShellState::Native => return false,
            ShellState::Unavailable => {
                return self.passthrough(p, threshold, zh!("wheel.runtime.fullscreen").into());
            }
            ShellState::Available => {}
        }
        self.blocked = None;
        let app = app_key(&target.application);
        let tray_point = tray_surface.map(|_| p);
        let stamp = if target.pid != std::process::id()
            && (inputs.selection_sources.contains("") || inputs.selection_sources.contains(&app))
        {
            Stamp::pin(target.hwnd() as usize, target.pid, revision)
        } else {
            None
        };
        self.serial = self.serial.wrapping_add(1);
        self.session = Some(Gesture {
            chord,
            press_was_foreground: unsafe { GetForegroundWindow() } == target.hwnd(),
            id: self.serial,
            phase: Phase::Pending,
            press,
            threshold,
            geometry,
            target,
            tray_point,
            app,
            local: false,
            stamp,
            inputs,
            sources: None,
            wheel_delta: 0,
        });
        true
    }
    fn motion(&mut self, p: Point, time: u32) {
        if let Some(b) = &mut self.blocked {
            if (p.0.abs_diff(b.start.0) > b.threshold.0 as u32
                || p.1.abs_diff(b.start.1) > b.threshold.1 as u32)
                && let Some(reason) = b.reason.take()
            {
                let _ = self.notices.try_send(WheelNotice::platform(reason));
            }
            return;
        }
        let Some(g) = &mut self.session else { return };
        if g.phase.motion(p, g.press.point, g.threshold) {
            post(OPEN, g.id);
        } else if let Phase::Visible { since, .. } = g.phase
            && after(time, since)
        {
            g.phase.post_move(time, p, g.geometry.center);
            if overlay::select(g.geometry.hit(p)) {
                post(REPAINT_SELECTION, g.id);
            }
        }
    }
    fn cancel_key(&mut self, key: CancelKey, down: bool) -> bool {
        if super::super::interaction::active() {
            return self.cancel.route(None, key, down).0;
        }
        if down {
            self.discard_early();
        }
        let (consume, hide) =
            self.cancel
                .route(self.session.as_mut().map(|g| &mut g.phase), key, down);
        if hide {
            post(HIDE, self.serial)
        }
        consume
    }
    fn release(&mut self, release: replay::Endpoint, time: u32, trace_id: usize) -> RightRelease {
        let p = release.point;
        self.blocked = None;
        let Some(mut g) = self.session.take() else {
            return RightRelease::Pass;
        };
        let first_crossing = g.phase.motion(p, g.press.point, g.threshold);
        if g.phase == Phase::Opening {
            let id = g.id;
            self.early.push_back(g);
            if first_crossing {
                post(OPEN, id);
            }
            return RightRelease::Consumed;
        }
        match g.phase.release(time, p, g.geometry) {
            Release::Pass => return RightRelease::Pass,
            Release::Click => {
                return RightRelease::Click {
                    click: replay::Click::new(g.target, g.press, release, g.id, trace_id),
                    worker: self.replay.clone(),
                    stopping: self.stopping.clone(),
                };
            }
            Release::Cancel => post(HIDE, g.id),
            Release::Slot(slot) => {
                post(HIDE, g.id);
                let source = g.active();
                if !g.target.valid() {
                    let plugin = source
                        .and_then(|s| s.slots[slot as usize].as_ref())
                        .map(|pick| pick.binding.target.plugin.clone());
                    let _ = self.notices.try_send(WheelNotice {
                        plugin,
                        reason: zh!("wheel.runtime.targetBlocked").into(),
                    });
                    return RightRelease::Consumed;
                }
                if let Some(source) = source
                    && let Some(pick) = &source.slots[slot as usize]
                {
                    match pick.contract.clone() {
                        Err(reason) => {
                            let _ = self.notices.try_send(WheelNotice::plugin(
                                pick.binding.target.plugin.clone(),
                                format!(zh!("wheel.runtime.invalidSlot"), reason),
                            ));
                        }
                        Ok(contract) => {
                            let request = Dispatch {
                                foreground: pick
                                    .fields
                                    .handoff
                                    .then(crate::desktop::foreground::Previous::current),
                                trigger: WheelTrigger {
                                    source: source.name.clone(),
                                    slot,
                                    binding: pick.binding.clone(),
                                    contract,
                                },
                                shell_check: self.shell.request(g.tray_point),
                                context: TargetContext {
                                    windows: crate::desktop::WindowTargets {
                                        chord: g.chord.clone().filter(|_| pick.fields.chord),
                                        paste: (pick.fields.paste
                                            && g.press_was_foreground
                                            && g.tray_point.is_none())
                                        .then(|| {
                                            crate::desktop::paste::Target::pin(
                                                g.target.hwnd() as usize,
                                                g.target.pid,
                                            )
                                        })
                                        .flatten(),
                                    },
                                    application: pick
                                        .fields
                                        .app
                                        .then(|| g.target.application.clone()),
                                    selected_text: None,
                                    unavailable: (pick.fields.selection && g.stamp.is_none())
                                        .then(|| zh!("context.selectionUnverified").into()),
                                },
                                stamp: if pick.fields.selection { g.stamp } else { None },
                                selected_at: Instant::now(),
                            };
                            if self.dispatch.send(request).is_err() {
                                let _ = self.notices.try_send(WheelNotice::platform(
                                    zh!("wheel.runtime.stopped"),
                                ));
                            }
                        }
                    }
                }
            }
        }
        RightRelease::Consumed
    }
    fn mouse(&mut self, msg: u32, m: &MSLLHOOKSTRUCT) -> bool {
        let at = Point(m.pt.x, m.pt.y);
        match msg {
            WM_MOUSEMOVE => {
                self.motion(at, m.time);
                false
            }
            WM_LBUTTONDOWN => self.cancel_key(CancelKey::Left, true),
            WM_LBUTTONUP => self.cancel_key(CancelKey::Left, false),
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                if let Some(g) = &mut self.session
                    && !matches!(g.phase, Phase::Pending | Phase::Idle)
                {
                    if msg == WM_MOUSEWHEEL
                        && let Phase::Visible { since, .. } = g.phase
                        && after(m.time, since)
                    {
                        g.switch(i32::from((m.mouseData >> 16) as i16), at);
                    }
                    return true;
                }
                false
            }
            _ => false,
        }
    }
}
