use super::*;
use crate::desktop::file_preview::Focus;
use std::cell::Cell;

thread_local! { static TRACE_CLICK: Cell<usize> = const { Cell::new(0) }; }

pub(super) unsafe extern "system" fn mouse_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && l != 0 {
        let info = unsafe { &*(l as *const MSLLHOOKSTRUCT) };
        let msg = w as u32;
        let right_button = matches!(msg, WM_RBUTTONDOWN | WM_RBUTTONUP);
        let injected = info.flags & LLMHF_INJECTED != 0;
        let tag = if injected && (right_button || msg == WM_MOUSEMOVE) {
            replay::tagged(info.dwExtraInfo, info.time)
        } else {
            None
        };
        if tag.is_none() {
            replay::note_mouse_activity(msg, Point(info.pt.x, info.pt.y));
            crate::desktop::selection::pointer_message(msg, info);
        } else if msg == WM_MOUSEMOVE && !replay::allow_tagged_move(info.dwExtraInfo, info.time) {
            return 1;
        }
        if injected
            && (tag.is_some()
                || !replay::external_input(info)
                || !state(|d| d.accepts_injected(msg)).unwrap_or(false))
        {
            if right_button {
                let down = msg == WM_RBUTTONDOWN;
                if let Some(trace_id) = tag {
                    if !replay::allow_tagged(info.dwExtraInfo, down, info.time) {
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
            if right_button {
                let down = msg == WM_RBUTTONDOWN;
                replay::note_trigger_right(down);
                let id = if down {
                    let id = if injected { 0 } else { timing::new_click() };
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
                        state(|d| d.begin(endpoint, id, injected)).unwrap_or(false)
                    } else {
                        state(|d| d.release(endpoint, info.time, id, injected)).unwrap_or(false)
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
        if crate::desktop::hotkey::key_event(w as u32, info) {
            return 1;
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
        if crate::desktop::hotkey::launch_escape(w as u32, info) {
            return 1;
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, w, l) }
}

impl Gesture {
    // Only the main hook sees both flags. Its input filter runs before either
    // endpoint reaches the gesture, using the preference pinned at DOWN.
    fn check_native_release(
        &self,
        latest: &Latest,
        ticket: &Relay,
        pick: &Slot,
        slot: u8,
        up_injected: Option<bool>,
    ) -> Result<super::super::foreground::Previous, &'static str> {
        let injected = up_injected.ok_or("up_unknown")?;
        if self.press_injected != injected {
            return Err("mixed_input");
        }
        if injected && self.inputs.skip_injected {
            return Err("injected_disabled");
        }
        let start = self.native_start.ok_or("press_not_external")?;
        if !pick.native_release {
            return Err("action_ineligible");
        }
        ticket
            .previous
            .check_native_owner(&pick.binding.target.plugin)?;
        if slot >= 16 {
            return Err("outside_disk");
        }
        let snapshot = latest.try_lock().map_err(|_| "snapshot_busy")?;
        let now = snapshot.as_ref().ok_or("snapshot_missing")?;
        if !now.enabled {
            return Err("wheel_disabled");
        }
        if !Arc::ptr_eq(&now.sources, &self.inputs.sources) {
            return Err("bindings_changed");
        }
        Ok(start)
    }
}

impl DriverState {
    fn accepts_injected(&self, msg: u32) -> bool {
        // Keep the policy from DOWN through UP even if settings change mid-drag.
        if let Some(inputs) = self
            .session
            .as_ref()
            .map(|g| &g.inputs)
            .or(self.drain_right.as_ref())
        {
            return !inputs.skip_injected;
        }
        if msg == WM_MOUSEMOVE && self.blocked.is_none() {
            return false;
        }
        self.latest
            .try_lock()
            .is_ok_and(|s| s.as_ref().is_some_and(|i| !i.skip_injected))
    }

    fn passthrough(&mut self, start: Point, threshold: Point, reason: target::TargetError) -> bool {
        self.blocked = Some(Blocked {
            start,
            threshold,
            reason: Some(reason),
        });
        false
    }
    fn begin(&mut self, press: replay::Endpoint, trace_id: usize, injected: bool) -> bool {
        if self.session.as_ref().is_some_and(|g| g.target.assisted) {
            return false;
        }
        self.begin_gesture(press, trace_id, None, injected)
    }

    pub(super) fn begin_gesture(
        &mut self,
        press: replay::Endpoint,
        trace_id: usize,
        assisted: Option<target::Target>,
        injected: bool,
    ) -> bool {
        if let Some(relay) = self.relay.upgrade() {
            relay.retire("wheel_superseded");
        }
        let p = press.point;
        let via_helper = assisted.is_some();
        if self.session.is_some() || self.drain_right.is_some() {
            return !via_helper;
        }
        if super::super::interaction::busy() || blacklist::wheel_blocked(None) {
            return false;
        }
        let inputs = self.latest.try_lock().ok().and_then(|s| s.clone());
        let Some(inputs) = inputs.filter(|s| {
            s.enabled && (!via_helper || s.elevated) && (!injected || !s.skip_injected)
        }) else {
            return false;
        };
        let revision = crate::desktop::selection::revision();
        // Pin the original input receiver before doing any gesture preparation.
        let original = assisted.map_or_else(|| target::Target::at(p, self.integrity, trace_id), Ok);
        timing::mark(trace_id, "press_target_checked");
        // Keyboard focus and the surface under the mouse can belong to different
        // applications. Let Windows route the entire press before starting a gesture.
        if original.as_ref().is_ok_and(|target| target.blacklisted()) {
            return false;
        }
        let foreground = inputs
            .needs_foreground_target
            .then(crate::desktop::foreground::ForegroundTarget::capture);
        let Some((geometry, threshold)) = target::screen(p, inputs.threshold, self.probe) else {
            if via_helper {
                return false;
            }
            return self.passthrough(
                p,
                Point(4, 4),
                target::TargetError::failure("wheel_passthrough_screen"),
            );
        };
        let mut target = match original {
            Ok(t) => t,
            Err(reason) => return self.passthrough(p, threshold, reason),
        };
        timing::mark(trace_id, "press_screen_checked");
        timing::target(trace_id, target.pid);
        let shell = target::shell_surface(target.hwnd(), target.pid);
        let tray_point = shell.may_contain_tray().then_some(p);
        match self.shell.press(tray_point) {
            ShellState::Native => return false,
            ShellState::Unavailable => {
                if via_helper {
                    return false;
                }
                return self.passthrough(
                    p,
                    threshold,
                    target::TargetError::failure("wheel_passthrough_shell"),
                );
            }
            ShellState::Available => {}
        }
        self.blocked = None;
        let app = shell
            .scene()
            .unwrap_or_else(|| inputs.layout.scene_for_app(&target.application))
            .to_owned();
        let stamp = if target.pid != std::process::id()
            && (inputs.selection_sources.contains("") || inputs.selection_sources.contains(&app))
        {
            Stamp::pin(target.hwnd() as usize, target.pid, revision)
        } else {
            None
        };
        let press_foreground = unsafe { GetForegroundWindow() };
        if tray_point.is_none() {
            target.shell = Focus::pin_wheel(
                press_foreground as usize,
                target.hwnd() as usize,
                target.pid,
            );
        }
        self.serial = self.serial.wrapping_add(1);
        self.session = Some(Gesture {
            observation: performance::Observation::default(),
            foreground,
            press_was_foreground: press_foreground == target.hwnd(),
            press_injected: injected,
            native_start: (!via_helper)
                .then(super::super::foreground::Previous::current)
                .filter(|p| p.external()),
            id: self.serial,
            phase: Phase::Pending,
            press,
            threshold,
            geometry,
            target: Arc::new(target),
            pointer: Arc::default(),
            tray_point,
            app,
            local: false,
            stamp,
            inputs,
            requested: false,
            wheel_delta: 0,
        });
        true
    }
    pub(super) fn motion(&mut self, p: Point, time: u32) {
        if let Some(b) = &mut self.blocked {
            if (p.0.abs_diff(b.start.0) > b.threshold.0 as u32
                || p.1.abs_diff(b.start.1) > b.threshold.1 as u32)
                && let Some(reason) = b.reason.take()
            {
                diagnostics::skipped(reason);
            }
            return;
        }
        let Some(g) = &mut self.session else { return };
        if g.phase.motion(p, g.press.point, g.threshold) {
            g.observation = performance::Observation::start(g.id, time, g.geometry.dpi);
            if !g.geometry.relocated {
                g.pointer.set(g.geometry.hit_with_progress(p));
            }
            post(OPEN, g.id);
        } else if (g.phase == Phase::Opening && !g.geometry.relocated)
            || g.phase == Phase::Switching
        {
            if g.pointer.changed(g.geometry.hit_with_progress(p)) {
                self.render.send(Request::Select(g.id));
            }
        } else if let Phase::Visible { since, .. } = g.phase
            && (after(time, since) || (!g.geometry.relocated && time == since))
        {
            g.phase.post_move(time, p, g.geometry.center);
            if g.pointer.changed(g.geometry.hit_with_progress(p)) {
                self.render.send(Request::Select(g.id));
            }
        }
    }
    fn cancel_key(&mut self, key: CancelKey, down: bool) -> bool {
        if super::super::interaction::busy() {
            return self.cancel.route(None, key, down).0;
        }
        if down {
            self.discard_early();
            self.cancel_blacklisted();
            // A fast first click can arrive after Windows switched to the
            // plugin, before the IPC receipt is processed. Let the plugin own it.
            if let Some(relay) = self.relay.upgrade()
                && (matches!(key, CancelKey::Escape)
                    || relay
                        .target
                        .get()
                        .is_none_or(|&target| target != super::super::foreground::front()))
            {
                relay.retire(match key {
                    CancelKey::Escape => "wheel_dismissed",
                    CancelKey::Left => "wheel_pointer_cancel",
                });
            }
        }
        let (consume, hide) =
            self.cancel
                .route(self.session.as_mut().map(|g| &mut g.phase), key, down);
        if hide {
            if let Some(g) = self.session.as_mut() {
                g.cancel("cancelled");
            }
            post(HIDE, self.serial)
        }
        consume
    }
    fn release(
        &mut self,
        release: replay::Endpoint,
        time: u32,
        trace_id: usize,
        injected: bool,
    ) -> bool {
        if self.session.as_ref().is_some_and(|g| g.target.assisted) {
            return false;
        }
        self.release_gesture(release, time, trace_id, Some(injected))
    }

    pub(super) fn release_gesture(
        &mut self,
        release: replay::Endpoint,
        time: u32,
        trace_id: usize,
        up_injected: Option<bool>,
    ) -> bool {
        let p = release.point;
        self.blocked = None;
        self.cancel_blacklisted();
        let Some(mut g) = self.session.take() else {
            return self.drain_right.take().is_some();
        };
        // An exclusive desktop lease can be acquired before its RETIRE message
        // reaches this loop. Consume the matching UP without dispatching a slot.
        if super::super::interaction::busy() {
            g.cancel("retired");
            self.render.send(Request::Hide(g.id));
            return true;
        }
        let first_crossing = g.phase.motion(p, g.press.point, g.threshold);
        if first_crossing {
            g.observation = performance::Observation::start(g.id, time, g.geometry.dpi);
        }
        if g.phase == Phase::Opening {
            let id = g.id;
            g.pointer.set(Default::default());
            self.early.push_back(g);
            if first_crossing {
                post(OPEN, id);
            }
            return true;
        }
        let decision = g.phase.release(time, p, g.geometry);
        let mut foreground = None;
        let mut relay = None;
        let mut wheel_input = crate::platform_log::WheelInput {
            down_injected: g.press_injected,
            up_injected,
            fallback: "",
        };
        if let Release::Slot(slot) = decision
            && let Some(pick) = g
                .active()
                .and_then(|source| source.slots[slot as usize].as_ref())
            && pick.fields.handoff
            && pick.contract.is_ok()
        {
            let previous = super::super::foreground::Previous::current();
            foreground = Some(previous);
            wheel_input.fallback = if g.target.assisted {
                "elevated_helper"
            } else if !pick.normal_window {
                "non_normal_window"
            } else if pick.fields.foreground_target {
                "foreground_target"
            } else if !previous.external() {
                "release_not_external"
            } else if pick.fields.needs_selection()
                && (!pick.native_release
                    || !g.press_was_foreground
                    || g.tray_point.is_some()
                    || !g.native_start.is_some_and(|start| start.still_foreground()))
            {
                "selection"
            } else {
                relay = Some(Relay::reserve(self, &g, previous, pick));
                ""
            };
        }
        if relay.is_none() {
            g.pointer.cancel();
            if matches!(decision, Release::Slot(_) | Release::Cancel) {
                post(HIDE, g.id);
            }
        }
        match decision {
            Release::Pass => return false,
            Release::Click if g.target.assisted => return true,
            Release::Click => {
                replay::Click::new(g.target, g.press, release, g.id, trace_id).queue(&self.replay);
            }
            Release::Cancel => {}
            Release::Slot(slot) => {
                if let Some(source) = g.active()
                    && let Some(pick) = &source.slots[slot as usize]
                {
                    if !g.target.valid() {
                        let _ = self.notices.try_send(WheelNotice::plugin(
                            pick.binding.target.clone(),
                            super::WheelFailure::TargetBlocked,
                            zh!("wheel.runtime.targetBlocked").into(),
                        ));
                        return true;
                    }
                    match pick.contract.clone() {
                        Err(reason) => {
                            let _ = self.notices.try_send(WheelNotice::plugin(
                                pick.binding.target.clone(),
                                super::WheelFailure::InvalidSlot,
                                format!(zh!("wheel.runtime.invalidSlot"), reason),
                            ));
                        }
                        Ok(contract) => {
                            let selected_at = Instant::now();
                            let shell_check = self.shell.request(g.tray_point);
                            // Prepare the match before allowing Windows to route this UP.
                            // Only the submit worker may wait for its receipt.
                            let mut native = None;
                            if let Some(ticket) = &relay {
                                let armed = g
                                    .check_native_release(
                                        &self.latest,
                                        ticket,
                                        pick,
                                        slot,
                                        up_injected,
                                    )
                                    .and_then(|start| {
                                        g.pointer.arm_release(
                                            ticket,
                                            start,
                                            slot,
                                            p,
                                            time,
                                            selected_at,
                                        )
                                    });
                                match armed {
                                    Ok(receipt) => native = Some(receipt),
                                    Err(reason) => wheel_input.fallback = reason,
                                }
                                if !self.render.send(Request::Hold(g.id, ticket.until)) {
                                    ticket.retire("wheel_hold_failed");
                                    return true;
                                }
                            }
                            let pass_up = native.is_some();
                            let request = Dispatch {
                                native,
                                wheel_input,
                                target: g.target.clone(),
                                foreground,
                                relay,
                                trigger: WheelTrigger {
                                    source: source.name.clone(),
                                    wheel_revision: g.inputs.layout.revision,
                                    slot,
                                    binding: pick.binding.clone(),
                                    contract,
                                },
                                shell_check,
                                context: TargetContext {
                                    windows: crate::desktop::WindowTargets {
                                        files: None,
                                        foreground: g
                                            .foreground
                                            .clone()
                                            .filter(|_| pick.fields.foreground_target),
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
                                    unavailable: None,
                                },
                                selection: context::SelectionPlan::focused(
                                    pick.fields,
                                    g.stamp.filter(|_| {
                                        g.press_was_foreground && g.tray_point.is_none()
                                    }),
                                    g.target.shell.filter(|focus| {
                                        pick.fields.files
                                            && Focus::pin_wheel(
                                                focus.root,
                                                g.target.hwnd() as usize,
                                                g.target.pid,
                                            ) == Some(*focus)
                                    }),
                                ),
                                selected_at: if pass_up { selected_at } else { Instant::now() },
                            };
                            if self.dispatch.send(request).is_err() {
                                let _ = self
                                    .notices
                                    .try_send(WheelNotice::platform(zh!("wheel.runtime.stopped")));
                            } else if pass_up {
                                return false;
                            }
                        }
                    }
                }
            }
        }
        true
    }
    fn mouse(&mut self, msg: u32, m: &MSLLHOOKSTRUCT) -> bool {
        // Pointer motion is still passed to Windows by the helper. Only its
        // authenticated stream can advance or finish an assisted gesture.
        if self.session.as_ref().is_some_and(|g| g.target.assisted) {
            return false;
        }
        let at = Point(m.pt.x, m.pt.y);
        match msg {
            WM_MOUSEMOVE => {
                self.motion(at, m.time);
                false
            }
            WM_LBUTTONDOWN => self.cancel_key(CancelKey::Left, true),
            WM_LBUTTONUP => self.cancel_key(CancelKey::Left, false),
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                self.cancel_blacklisted();
                if let Some(g) = &mut self.session
                    && !matches!(g.phase, Phase::Pending | Phase::Idle)
                {
                    if msg == WM_MOUSEWHEEL
                        && let Phase::Visible { since, .. } = g.phase
                        && after(m.time, since)
                    {
                        g.switch(i32::from((m.mouseData >> 16) as i16), at, &self.render);
                    }
                    return true;
                }
                false
            }
            _ => false,
        }
    }
}
