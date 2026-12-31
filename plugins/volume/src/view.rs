//! Device controls stay above the scrolling sessions. Names use the foreground
//! token, levels use secondary text, and a label accompanies the muted fill.
use lesportal_ui::application_icon;

use crate::{
    audio::{AudioMixer, Change, Row, Snapshot, Target},
    diagnostics,
    window::Event,
};
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme, Selectable,
        label::Label,
        slider::{SliderEvent, SliderState},
    },
    prelude::*,
    *,
};
use lesportal_ui::design::Disableable;
use lesportal_ui::{RESULT_ROW_HEIGHT, ScrollContainer, design};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    rc::Rc,
    sync::Arc,
};

const DEVICE_HEIGHT: f32 = 76.;
const EMPTY_HEIGHT: f32 = 40.;
const LIST_MAX_HEIGHT: f32 = 440.;

struct Control {
    slider: Entity<SliderState>,
    _events: Subscription,
    held: bool,
    drag_applied: Option<u8>,
    drag_deferred: bool,
    wheel_remainder: f32,
    failed_volume: Option<u8>,
    failed_mute: Option<bool>,
}

impl Control {
    fn status(row: &Row) -> Option<&'static str> {
        match (row.volume_writable, row.mute_writable, row.muted) {
            (false, false, _) => Some("控制不可用"),
            (false, true, true) => Some("音量不可用 · 已静音"),
            (false, _, _) => Some("音量不可用"),
            (_, false, _) => Some("静音不可用"),
            (_, _, true) => Some("已静音"),
            _ => None,
        }
    }

    fn reconcile(&mut self, row: &Row) -> bool {
        let mut changed = false;
        if row.volume_consistent && self.failed_volume == Some(row.volume) {
            self.failed_volume = None;
            changed = true;
        }
        if row.mute_consistent && self.failed_mute == Some(row.muted) {
            self.failed_mute = None;
            changed = true;
        }
        changed
    }

    fn header(&self, title: &str, name: Label, row: &Row, cx: &App) -> Stateful<Div> {
        // One trailing status keeps the fixed-height row legible. Preserve both
        // the current restrictions and any outstanding writes in the full hint.
        let error = match (self.failed_volume.is_some(), self.failed_mute.is_some()) {
            (true, true) => Some("音量和静音未完成"),
            (true, false) => Some("音量未完成"),
            (false, true) => Some("静音切换未完成"),
            _ => None,
        };
        let status = Self::status(row);
        let full = [Some(title), status, error]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        let mut line = design::inline_row()
            .w_full()
            .child(name.truncate().min_w_0().flex_1());
        if let Some(error) = error {
            if row.muted {
                line = line.child(design::hint("已静音", cx).flex_none());
            }
            line = line.child(design::error(error, 1., cx).flex_none());
        } else if let Some(status) = status {
            line = line.child(design::hint(status, cx).flex_none());
        }
        line.id(("audio-state", self.slider.entity_id()))
            .tooltip(move |w, cx| design::tooltip(full.clone(), w, cx))
    }
}

pub(crate) struct MixerView {
    execution: String,
    mixer: AudioMixer,
    snapshot: Snapshot,
    controls: HashMap<Rc<Target>, Control>,
    icons: HashMap<Arc<Path>, Option<application_icon::ApplicationIcon>>,
    queue: async_channel::Sender<Event>,
}

impl MixerView {
    pub(crate) fn new(
        execution: String,
        queue: async_channel::Sender<Event>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self {
            execution,
            mixer: AudioMixer::default(),
            snapshot: Snapshot::default(),
            controls: HashMap::new(),
            icons: HashMap::new(),
            queue,
        };
        view.refresh(window, cx);
        cx.on_release(|view, cx| {
            for image in view.icons.drain().filter_map(|(_, image)| image) {
                cx.drop_image(image.into_image(), None);
            }
        })
        .detach();
        view
    }

    pub(crate) fn preferred_height(&self) -> f32 {
        let list_height = if self.snapshot.apps.is_empty() {
            EMPTY_HEIGHT
        } else {
            (self.snapshot.apps.len() as f32 * f32::from(RESULT_ROW_HEIGHT)).min(LIST_MAX_HEIGHT)
        };
        // Keep the native popup and its GPUI content on the same height budget.
        f32::from(design::COMPACT_PADDING.pixels()) * 2.
            + DEVICE_HEIGHT
            + f32::from(design::ROW_GAP.pixels())
            + list_height
    }

    fn record_issues(&mut self) {
        for issue in self.mixer.take_issues() {
            diagnostics::record(
                Some(&self.execution),
                issue.step,
                Some(issue.hresult as u32),
            );
        }
    }

    pub(crate) fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let snapshot = self.mixer.refresh(&self.execution, &self.snapshot);
        self.record_issues();
        let mut changed = snapshot != self.snapshot;
        for row in snapshot.master.iter().chain(&snapshot.apps) {
            let control = self.controls.entry(row.target.clone()).or_insert_with(|| {
                let slider = cx.new(|_| SliderState::new().default_value(f32::from(row.volume)));
                let key = row.target.clone();
                let events =
                    cx.subscribe_in(&slider, window, move |view: &mut Self, _, event, w, cx| {
                        view.slider_changed(&key, event, w, cx)
                    });
                Control {
                    slider,
                    _events: events,
                    held: false,
                    drag_applied: None,
                    drag_deferred: false,
                    wheel_remainder: 0.,
                    failed_volume: None,
                    failed_mute: None,
                }
            });
            changed |= control.reconcile(row);
            control.drag_applied = None;
            // A fresh, consistent reading lets Release use the usual comparison.
            // A single stream's level cannot confirm a mixed group.
            if row.volume_consistent || !row.volume_writable {
                control.drag_deferred = false;
            }
            if !row.volume_writable {
                control.held = false;
            }
            if !control.held && control.slider.read(cx).value().end() != f32::from(row.volume) {
                control
                    .slider
                    .update(cx, |s, cx| s.set_value(f32::from(row.volume), window, cx));
                changed = true;
            }
        }
        // Every current row has a control now. Only a removal or replacement
        // can leave the map with more entries than the snapshot.
        if self.controls.len() > snapshot.apps.len() + snapshot.master.iter().len() {
            let live: HashSet<_> = snapshot
                .master
                .iter()
                .chain(&snapshot.apps)
                .map(|r| &r.target)
                .collect();
            self.controls.retain(|target, _| live.contains(target));
        }
        if changed {
            if snapshot.apps.iter().map(|r| &r.exe_path).ne(self
                .snapshot
                .apps
                .iter()
                .map(|r| &r.exe_path))
            {
                self.update_icons(&snapshot, window, cx);
            }
            cx.notify();
        }
        self.snapshot = snapshot;
    }

    fn update_icons(&mut self, snapshot: &Snapshot, window: &mut Window, cx: &mut Context<Self>) {
        let paths: HashSet<_> = snapshot
            .apps
            .iter()
            .filter_map(|r| r.exe_path.as_ref())
            .collect();
        self.icons.retain(|path, image| {
            if paths.contains(path) {
                return true;
            }
            if let Some(image) = image.take() {
                let _ = window.drop_image(image.into_image());
            }
            false
        });
        for path in paths {
            if self.icons.contains_key(path) {
                continue;
            }
            self.icons.insert(path.clone(), None);
            let path = path.clone();
            let load = cx.background_executor().spawn(async move {
                let icon = application_icon::load(&path);
                (path, icon)
            });
            cx.spawn(async move |view, cx| {
                let (path, result) = load.await;
                let _ = view.update(cx, |view, cx| {
                    let std::collections::hash_map::Entry::Occupied(mut entry) =
                        view.icons.entry(path.clone())
                    else {
                        return;
                    };
                    // A process can leave and reappear at the same path while
                    // the shell is loading its icon. Only fill the original slot.
                    if !Arc::ptr_eq(entry.key(), &path) {
                        return;
                    }
                    match result {
                        Ok(image) => {
                            entry.insert(Some(image));
                            cx.notify();
                        }
                        Err((step, code)) => diagnostics::record(Some(&view.execution), step, code),
                    }
                });
            })
            .detach();
        }
    }

    fn row(&self, target: &Target) -> Option<&Row> {
        self.snapshot
            .master
            .iter()
            .chain(&self.snapshot.apps)
            .find(|r| r.target.as_ref() == target)
    }

    fn write(
        &mut self,
        target: &Target,
        change: Change,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.row(target) else { return };
        let writable = match change {
            Change::Volume(_) => row.volume_writable,
            Change::Mute(_) => row.mute_writable,
        };
        if !writable {
            return;
        }
        let applied = self.mixer.write(target, change);
        self.record_issues();
        if !applied {
            // The target may have disappeared. Reconcile the controls and
            // the popup height together, outside this input dispatch.
            let _ = self.queue.try_send(Event::Inspect {
                id: self.execution.clone(),
                refresh_audio: true,
            });
        }
        let Some(control) = self.controls.get_mut(target) else {
            return;
        };
        control.drag_applied = None;
        if matches!(change, Change::Volume(_)) {
            control.drag_deferred = false;
        }
        if applied {
            let Some(row) = self
                .snapshot
                .master
                .iter_mut()
                .chain(&mut self.snapshot.apps)
                .find(|r| r.target.as_ref() == target)
            else {
                return;
            };
            match change {
                Change::Volume(level) => {
                    control.failed_volume = None;
                    control.drag_applied = control.held.then_some(level);
                    row.volume = level;
                    if control.slider.read(cx).value().end() != f32::from(level) {
                        control
                            .slider
                            .update(cx, |s, cx| s.set_value(f32::from(level), window, cx));
                    }
                }
                Change::Mute(muted) => {
                    control.failed_mute = None;
                    row.muted = muted;
                }
            }
        } else {
            let (step, first) = match change {
                Change::Mute(muted) => (
                    "MUTE_NOT_APPLIED",
                    control.failed_mute.replace(muted).is_none(),
                ),
                Change::Volume(level) => (
                    "VOLUME_NOT_APPLIED",
                    control.failed_volume.replace(level).is_none(),
                ),
            };
            if first {
                diagnostics::record(Some(&self.execution), step, None);
            }
            // Only the queued refresh can reconcile a failed write against
            // a fresh system reading. This snapshot predates the attempt.
        }
        cx.notify();
    }

    fn slider_changed(
        &mut self,
        target: &Target,
        event: &SliderEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(control) = self.controls.get_mut(target) else {
            return;
        };
        let value = match event {
            SliderEvent::Change(value) => {
                // Kit emits for every drag position, even after snapping to
                // the same step. Reuse only a complete write since the last poll.
                if control.held && control.drag_applied == Some(value.end().round() as u8) {
                    control.drag_deferred = true;
                    return;
                }
                control.held = true;
                value
            }
            SliderEvent::Release(value) => {
                control.held = false;
                control.drag_applied = None;
                // A stream may have joined (or changed its level) after the last
                // write. Flush coalesced input once through the normal target checks.
                if !std::mem::take(&mut control.drag_deferred)
                    && self
                        .row(target)
                        .is_some_and(|r| f32::from(r.volume) == value.end())
                {
                    return;
                }
                value
            }
        };
        self.write(
            target,
            Change::Volume(value.end().round() as u8),
            window,
            cx,
        );
    }

    fn wheel(&mut self, target: &Target, ticks: f32, w: &mut Window, cx: &mut Context<Self>) {
        let Some(control) = self.controls.get_mut(target) else {
            return;
        };
        control.wheel_remainder += ticks;
        let steps = control.wheel_remainder.trunc();
        if steps == 0. {
            return;
        }
        control.wheel_remainder -= steps;
        let value = control.slider.read(cx).value().end();
        let next = (value + steps * 2.).clamp(0., 100.);
        if next != value {
            self.write(target, Change::Volume(next as u8), w, cx);
        }
    }

    fn slider(&self, row: &Row, control: &Control, cx: &mut Context<Self>) -> Div {
        let target = row.target.clone();
        let view = cx.weak_entity();
        let enabled = row.volume_writable;
        let wheel = design::slider_wheel(enabled, move |ticks, w, cx| {
            let _ = view.update(cx, |v, cx| v.wheel(&target, ticks, w, cx));
        });
        let slider = design::level_slider(
            &control.slider,
            format!("{}音量", row.name),
            enabled,
            row.muted,
            cx,
        );
        let down = row.target.clone();
        let up = row.target.clone();
        let outside = row.target.clone();
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .capture_any_mouse_down(cx.listener(move |v, e: &MouseDownEvent, _, _| {
                if enabled
                    && e.button == MouseButton::Left
                    && let Some(c) = v.controls.get_mut(&down)
                {
                    c.held = true;
                    c.drag_applied = None;
                    c.drag_deferred = false;
                }
            }))
            .capture_any_mouse_up(cx.listener(move |v, e: &MouseUpEvent, _, _| {
                if e.button == MouseButton::Left
                    && let Some(c) = v.controls.get_mut(&up)
                {
                    c.held = false;
                }
            }))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |v, _, _, _| {
                    if let Some(c) = v.controls.get_mut(&outside) {
                        c.held = false;
                    }
                }),
            )
            .child(slider)
            .child(wheel)
    }

    fn controls(&self, row: &Row, master: bool, cx: &mut Context<Self>) -> Div {
        let control = &self.controls[&row.target];
        let target = row.target.clone();
        let image = row
            .exe_path
            .as_ref()
            .and_then(|p| self.icons.get(p))
            .and_then(Option::as_ref);
        let graphic = if let Some(image) = image {
            design::app_icon(Some(image.clone())).into_any_element()
        } else if master || row.system {
            let glyph = match (row.muted, row.volume) {
                (true, _) => "\u{e74f}",
                (_, 0) => "\u{e992}",
                (_, 1..=33) => "\u{e993}",
                (_, 34..=66) => "\u{e994}",
                _ => "\u{e995}",
            };
            lesportal_ui::IconView::windows_symbol(glyph).into_any_element()
        } else {
            design::emphasized_auxiliary(div(), 1.)
                .child(
                    row.name
                        .chars()
                        .next()
                        .unwrap_or('?')
                        .to_uppercase()
                        .to_string(),
                )
                .into_any_element()
        };
        let action = if !row.mute_writable {
            "静音不可用"
        } else if row.muted {
            "取消静音"
        } else {
            "静音"
        };
        let button = design::icon_button(("mute", control.slider.entity_id()))
            .selected(row.muted)
            .toggled(row.muted)
            .disabled(!row.mute_writable)
            .tab_stop(row.mute_writable)
            .accessibility_label(format!("{}，{action}", row.name))
            .tooltip(format!("{} · {action}", row.name))
            .child(graphic)
            .on_click(cx.listener(move |v, _, w, cx| {
                if let Some(row) = v.row(&target) {
                    v.write(&target, Change::Mute(!row.muted), w, cx);
                }
            }));
        let level = if row.volume_writable {
            format!("{:.0}%", control.slider.read(cx).value().end())
        } else {
            "—".into()
        };
        let track = design::inline_row()
            .w_full()
            .child(self.slider(row, control, cx))
            .child(design::hint(level, cx).w(px(42.)).text_right().flex_none());
        let mut details = design::field().gap_0().flex_1().min_w_0();
        if !master {
            details = details.child(control.header(
                &row.name,
                design::caption(Label::new(row.name.clone()), 1.),
                row,
                cx,
            ));
        }
        design::inline_row()
            .w_full()
            .child(button)
            .child(details.child(track))
    }
}

impl Render for MixerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let name = self.snapshot.device_name.clone();
        let title = design::section_title(name.clone(), 1.);
        let heading = if let Some(row) = &self.snapshot.master {
            self.controls[&row.target].header(&name, title, row, cx)
        } else {
            div()
                .id("device-name")
                .child(title.truncate())
                .tooltip(move |w, cx| design::tooltip(name.clone(), w, cx))
        };
        // Keep the close action and the entire slider row outside native caption hit testing.
        let header = design::inline_row()
            .flex_none()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(lesportal_ui::floating_header(heading, window, cx)),
            )
            .child(
                design::icon_button("mixer-close")
                    .icon(lesportal_ui::kit_icon(IconName::Close))
                    .accessibility_label("关闭音量混音器")
                    .tooltip("关闭音量混音器  Esc")
                    .tab_stop(true)
                    .on_click(cx.listener(|view, _, _, _| {
                        let _ = view.queue.try_send(Event::Dismiss(view.execution.clone()));
                    })),
            );
        let device = design::card(
            design::ColorToken::popup(cx),
            design::ColorToken::outline(cx),
        )
        .justify_center()
        .gap_0()
        .py_0()
        .px(design::LIST_INSET)
        .h(px(DEVICE_HEIGHT))
        .flex_shrink_0()
        .child(header);
        let device = if let Some(row) = &self.snapshot.master {
            device.child(self.controls(row, true, cx))
        } else {
            device.child(design::hint("主音量控制不可用", cx))
        };
        let mut list = design::list_background(window, cx)
            .id("mixer-sessions")
            .flex_1()
            // The 32 DIP button in a 48 DIP row already leaves 8 DIP at both ends.
            .px(design::LIST_INSET);
        if self.snapshot.apps.is_empty() {
            let hint = if self.snapshot.sessions_available {
                "当前没有在发声的应用"
            } else {
                "无法读取音频会话"
            };
            list = list.child(
                design::inline_row()
                    .h(px(EMPTY_HEIGHT))
                    .justify_center()
                    .child(design::hint(hint, cx)),
            );
        } else {
            for row in &self.snapshot.apps {
                list = list.child(self.controls(row, false, cx).h(RESULT_ROW_HEIGHT));
            }
        }
        design::compact_page()
            .overflow_hidden()
            .gap(design::ROW_GAP)
            .text_color(cx.theme().foreground)
            .child(device)
            .child(ScrollContainer::vertical(list).with_subtle_scrollbar())
    }
}
