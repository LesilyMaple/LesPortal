//! Device controls stay above the scrolling sessions. Names use the foreground
//! token, levels use secondary text, and a label accompanies the muted fill.
mod icon;

use crate::{
    audio::{AudioMixer, Change, Row, Snapshot, Target},
    diagnostics,
};
use gpui_kit::{
    component::{
        ActiveTheme, Disableable, Selectable,
        button::{Button, ButtonVariants},
        label::Label,
        slider::{Slider, SliderEvent, SliderState},
    },
    prelude::*,
    *,
};
use lesportal_ui::{RESULT_ROW_HEIGHT, ReadingSurface, SECONDARY_TEXT_SIZE, ScrollContainer};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

const DEVICE_HEIGHT: f32 = 76.;
const EMPTY_HEIGHT: f32 = 40.;
const LIST_MAX_HEIGHT: f32 = 440.;

struct Control {
    slider: Entity<SliderState>,
    _events: Subscription,
    held: bool,
    wheel_remainder: f32,
    notice: Option<&'static str>,
}

impl Control {
    fn status(&self, row: &Row) -> Option<&'static str> {
        self.notice
            .or(match (row.volume_writable, row.mute_writable, row.muted) {
                (false, false, _) => Some("控制不可用"),
                (false, _, _) => Some("音量不可用"),
                (_, false, _) => Some("静音不可用"),
                (_, _, true) => Some("已静音"),
                _ => None,
            })
    }
}

pub(crate) struct MixerView {
    execution: String,
    mixer: AudioMixer,
    snapshot: Snapshot,
    controls: HashMap<Target, Control>,
    icons: HashMap<PathBuf, Option<Arc<RenderImage>>>,
    _poll: Task<()>,
}

impl MixerView {
    pub(crate) fn new(execution: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let poll = cx.spawn_in(window, async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                if !matches!(
                    cx.update(|w, cx| view.update(cx, |v: &mut Self, cx| v.refresh(w, cx))),
                    Ok(Ok(()))
                ) {
                    break;
                }
            }
        });
        let mut view = Self {
            execution,
            mixer: AudioMixer::default(),
            snapshot: Snapshot::default(),
            controls: HashMap::new(),
            icons: HashMap::new(),
            _poll: poll,
        };
        view.refresh(window, cx);
        cx.on_release(|view, cx| {
            for image in view.icons.drain().filter_map(|(_, image)| image) {
                cx.drop_image(image, None);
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
        // Two border pixels, 12 DIP top/bottom padding and 8 DIP between sections.
        2. + 24. + DEVICE_HEIGHT + 8. + list_height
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

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let snapshot = self.mixer.refresh();
        self.record_issues();
        let mut changed = snapshot != self.snapshot;
        let mut live = HashSet::new();
        for row in snapshot.master.iter().chain(&snapshot.apps) {
            live.insert(row.target.clone());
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
                    wheel_remainder: 0.,
                    notice: None,
                }
            });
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
        self.controls.retain(|target, _| live.contains(target));
        if changed {
            self.update_icons(&snapshot, window, cx);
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
                let _ = window.drop_image(image);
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
                let icon = icon::load(&path);
                (path, icon)
            });
            cx.spawn(async move |view, cx| {
                let (path, result) = load.await;
                let _ = view.update(cx, |view, cx| {
                    let Some(entry) = view.icons.get_mut(&path) else {
                        return;
                    };
                    match result {
                        Ok(image) => {
                            *entry = Some(image);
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
            .find(|r| &r.target == target)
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
            self.refresh(window, cx);
        }
        let Some(control) = self.controls.get_mut(target) else {
            return;
        };
        if applied {
            control.notice = None;
            let Some(row) = self
                .snapshot
                .master
                .iter_mut()
                .chain(&mut self.snapshot.apps)
                .find(|r| &r.target == target)
            else {
                return;
            };
            match change {
                Change::Volume(level) => {
                    row.volume = level;
                    if control.slider.read(cx).value().end() != f32::from(level) {
                        control
                            .slider
                            .update(cx, |s, cx| s.set_value(f32::from(level), window, cx));
                    }
                }
                Change::Mute(muted) => row.muted = muted,
            }
        } else {
            let (step, notice) = match change {
                Change::Mute(_) => ("MUTE_NOT_APPLIED", "静音设置失败"),
                Change::Volume(_) => ("VOLUME_NOT_APPLIED", "音量设置失败"),
            };
            if control.notice != Some(notice) {
                diagnostics::record(Some(&self.execution), step, None);
                control.notice = Some(notice);
            }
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
                control.held = true;
                value
            }
            SliderEvent::Release(value) => {
                control.held = false;
                if self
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
        let wheel = canvas(
            |bounds, w, _| w.insert_hitbox(bounds, HitboxBehavior::Normal).id,
            move |_, hitbox, w, _| {
                // ScrollContainer routes wheel input in capture after painting its child.
                // Consume an adjustable slider's physical notches before the parent scrolls.
                w.on_mouse_event(move |event: &ScrollEvent, phase, w, cx| {
                    if enabled
                        && phase == DispatchPhase::Capture
                        && hitbox.should_handle_scroll(w)
                        && let Some(ticks) = ScrollContainer::vertical_wheel_ticks(event, w)
                    {
                        ScrollContainer::cancel(w, cx);
                        let _ = view.update(cx, |v, cx| v.wheel(&target, ticks, w, cx));
                        cx.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .size_full();
        let slider = Slider::new(&control.slider)
            .disabled(!enabled)
            .tab_stop(enabled)
            .accessibility_label(format!("{}音量", row.name))
            .bg(if row.muted || !enabled {
                cx.theme().muted_foreground
            } else {
                cx.theme().primary
            });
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
            img(image.clone()).size(px(20.)).into_any_element()
        } else if master || row.system {
            let glyph = match (row.muted, row.volume) {
                (true, _) => "\u{e74f}",
                (_, 0) => "\u{e992}",
                (_, 1..=33) => "\u{e993}",
                (_, 34..=66) => "\u{e994}",
                _ => "\u{e995}",
            };
            div()
                .font_family("Segoe MDL2 Assets")
                .text_size(px(16.))
                .child(glyph)
                .into_any_element()
        } else {
            div()
                .font_weight(FontWeight::SEMIBOLD)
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
        let action = if row.muted { "取消静音" } else { "静音" };
        let button = Button::new(("mute", control.slider.entity_id()))
            .ghost()
            .compact()
            .size(px(32.))
            .p_0()
            .selected(row.muted)
            .toggled(row.muted)
            .disabled(!row.mute_writable)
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
        let track = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(self.slider(row, control, cx))
            .child(
                Label::new(level)
                    .w(px(42.))
                    .text_right()
                    .text_size(SECONDARY_TEXT_SIZE)
                    .text_color(if row.muted {
                        cx.theme().danger
                    } else {
                        cx.theme().muted_foreground
                    }),
            );
        let mut details = div().flex_1().min_w_0().flex().flex_col();
        if !master {
            details = details.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Label::new(row.name.clone())
                            .truncate()
                            .min_w_0()
                            .flex_1()
                            .text_size(SECONDARY_TEXT_SIZE),
                    )
                    .when_some(control.status(row), |header, status| {
                        header.child(
                            Label::new(status)
                                .text_size(SECONDARY_TEXT_SIZE)
                                .text_color(cx.theme().muted_foreground),
                        )
                    }),
            );
        }
        div()
            .flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap(px(8.))
            .child(button)
            .child(details.child(track))
    }
}

impl Render for MixerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let surface = lesportal_ui::window_surface(window, cx);
        let mut device = div()
            .flex()
            .flex_col()
            .justify_center()
            .px(px(12.))
            .h(px(DEVICE_HEIGHT))
            .flex_shrink_0()
            .bg(cx.theme().popover)
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().border);
        let master_status = self
            .snapshot
            .master
            .as_ref()
            .and_then(|row| self.controls[&row.target].status(row));
        device = device.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    Label::new(self.snapshot.device_name.clone())
                        .font_weight(FontWeight::SEMIBOLD)
                        .flex_1()
                        .min_w_0()
                        .truncate(),
                )
                .when_some(master_status, |line, status| {
                    line.child(
                        Label::new(status)
                            .text_size(SECONDARY_TEXT_SIZE)
                            .text_color(cx.theme().muted_foreground),
                    )
                }),
        );
        device = if let Some(row) = &self.snapshot.master {
            device.child(self.controls(row, true, cx))
        } else {
            device.child(
                Label::new("主音量控制不可用")
                    .text_size(SECONDARY_TEXT_SIZE)
                    .text_color(cx.theme().muted_foreground),
            )
        };
        let mut list = div()
            .id("mixer-sessions")
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(ReadingSurface::List.color(window, cx))
            .rounded(cx.theme().radius)
            .px(px(8.));
        if self.snapshot.apps.is_empty() {
            let hint = if self.snapshot.sessions_available {
                "当前没有在发声的应用"
            } else {
                "无法读取音频会话"
            };
            list = list.child(
                div()
                    .h(px(EMPTY_HEIGHT))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Label::new(hint)
                            .text_size(SECONDARY_TEXT_SIZE)
                            .text_color(cx.theme().muted_foreground),
                    ),
            );
        } else {
            for row in &self.snapshot.apps {
                list = list.child(
                    div()
                        .h(RESULT_ROW_HEIGHT)
                        .flex()
                        .items_center()
                        .child(self.controls(row, false, cx)),
                );
            }
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .p(px(12.))
            .gap(px(8.))
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().window_radius)
            .bg(surface)
            .text_color(cx.theme().foreground)
            .child(device)
            .child(ScrollContainer::vertical(list))
    }
}
