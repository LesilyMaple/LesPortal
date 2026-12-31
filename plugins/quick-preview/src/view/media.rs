use super::*;
use crate::content::media::{Action, Control, Kind, MediaFile, Progress};
use gpui_kit::{
    assets::IconName,
    component::slider::{SliderEvent, SliderState},
};
use lesportal_ui::kit_icon;

pub(super) struct PlayerView {
    kind: Kind,
    control: Control,
    progress: Option<Progress>,
    image: Option<Raster>,
    slider: Entity<SliderState>,
    slider_focus: FocusHandle,
    dragging: bool,
    _slider_events: Subscription,
    _updates: Task<()>,
}

fn timestamp(seconds: f64, duration: f64) -> String {
    let n = seconds.max(0.) as u64;
    let hours = n.max(duration as u64) / 3600;
    if hours > 0 {
        // Keep both clocks the same width as playback crosses an hour boundary.
        let width = (hours.ilog10() + 1).max(2) as usize;
        format!("{:0width$}:{:02}:{:02}", n / 3600, n / 60 % 60, n % 60)
    } else {
        format!("{:02}:{:02}", n / 60, n % 60)
    }
}

impl PlayerView {
    pub(super) fn start(
        input: MediaFile,
        generation: u64,
        w: &mut Window,
        cx: &mut Context<Preview>,
    ) -> Self {
        let kind = input.kind;
        let (control, rx) = input.start(|pixels| Raster::prepare(content::Picture::still(pixels)));
        let slider = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(1.)
                .step(0.1)
                .default_value(0.)
        });
        let slider_focus = cx.focus_handle();
        let slider_events =
            cx.subscribe_in(&slider, w, move |view, _, event: &SliderEvent, _, cx| {
                if generation != view.generation {
                    return;
                }
                let Body::Media(player) = &mut view.body else {
                    return;
                };
                if !player.progress.is_some_and(|p| p.seekable) {
                    return;
                }
                match event {
                    SliderEvent::Change(_) => player.dragging = true,
                    SliderEvent::Release(value) => {
                        player.dragging = false;
                        player.control.send(Action::Seek(f64::from(value.end())));
                    }
                }
                cx.notify();
            });
        let updates = cx.spawn_in(w, async move |preview, cx| {
            while let Ok(update) = rx.recv().await {
                let active = preview.update_in(cx, |this, w, cx| {
                    if generation != this.generation {
                        return false;
                    }
                    let Body::Media(player) = &mut this.body else {
                        return false;
                    };
                    let status = update.progress;
                    if let Some(frame) = update.frame
                        && let Some(old) = player.image.replace(frame)
                    {
                        old.release(cx);
                    }
                    if !player.dragging
                        && player.progress.is_none_or(|old| {
                            old.position != status.position || old.duration != status.duration
                        })
                    {
                        player.slider.update(cx, |slider, cx| {
                            if player
                                .progress
                                .is_none_or(|old| old.duration != status.duration)
                            {
                                slider.set_max(status.duration.max(0.1) as f32, w, cx);
                            }
                            slider.set_value(status.position as f32, w, cx);
                        });
                    }
                    player.progress = Some(status);
                    cx.notify();
                    true
                });
                if !matches!(active, Ok(true)) {
                    return;
                }
            }
            let _ = preview.update_in(cx, |this, _, cx| {
                if generation == this.generation && matches!(this.body, Body::Media(_)) {
                    this.release(cx);
                    this.body = Body::Failed(if kind.video() {
                        "无法解码视频画面，请检查本地解码器或用关联应用打开。"
                    } else {
                        "无法播放此文件，请检查文件是否完整，或用关联应用打开。"
                    });
                    cx.notify();
                }
            });
        });
        Self {
            kind,
            control,
            progress: None,
            image: None,
            slider,
            slider_focus,
            dragging: false,
            _slider_events: slider_events,
            _updates: updates,
        }
    }

    pub(super) fn release(mut self, cx: &mut App) {
        if let Some(frame) = self.image.take() {
            frame.release(cx);
        }
    }

    pub(super) fn status(&self) -> String {
        let label = self.kind.label();
        let Some(p) = self.progress else {
            return format!("{label} · 正在载入…");
        };
        let state = if p.ended {
            "已结束"
        } else if p.playing {
            "播放中"
        } else if p.position > 0. {
            "已暂停"
        } else {
            "待播放"
        };
        let sound = if p.video_only {
            " · 仅画面"
        } else if p.muted {
            " · 静音"
        } else {
            ""
        };
        let decoder = if p.external { " · FFmpeg" } else { "" };
        match p.size {
            (0, _) => format!("{label} · {state}{sound}"),
            (w, h) => format!("{label} · {w} × {h}{decoder} · {state}{sound}"),
        }
    }

    pub(super) fn key(&self, event: &KeyDownEvent) -> bool {
        let Some(p) = self.progress else { return false };
        if event.keystroke.modifiers.modified() {
            return false;
        }
        let action = match event.keystroke.key.as_str() {
            "k" if !event.is_held => Action::Toggle,
            "m" if !p.video_only && !event.is_held => Action::Mute,
            "j" if p.seekable => Action::Skip(-5.),
            "l" if p.seekable => Action::Skip(5.),
            _ => return false,
        };
        self.control.send(action);
        true
    }
}

impl Preview {
    pub fn timeline_focused(&self, w: &Window, cx: &App) -> bool {
        matches!(&self.body, Body::Media(player) if player.slider_focus.contains_focused(w, cx))
    }

    pub(super) fn media_view(&self, cx: &mut Context<Self>) -> (Div, AnyElement) {
        let Body::Media(player) = &self.body else {
            unreachable!()
        };
        let ready = player.progress.is_some();
        let p = player.progress.unwrap_or_default();
        let (play_icon, play_label) = if p.playing {
            (IconName::Pause, "暂停")
        } else if p.ended {
            (IconName::RotateCcw, "重播")
        } else {
            (IconName::Play, "播放")
        };
        let position = if player.dragging {
            f64::from(player.slider.read(cx).value().end())
        } else {
            p.position
        };
        let play = design::icon_button("media-play")
            .primary()
            .icon(kit_icon(play_icon))
            .accessibility_label(play_label)
            .tooltip(format!("{play_label}  K"))
            .disabled(!ready)
            .tab_stop(ready)
            .on_click(cx.listener(|this, _, _, _| {
                if let Body::Media(v) = &this.body {
                    v.control.send(Action::Toggle);
                }
            }));
        let (sound_icon, sound_label, sound_tip) = if p.video_only {
            (
                IconName::VolumeX,
                "音轨不可用",
                "仅显示画面，系统无法播放音轨",
            )
        } else if p.muted || (!ready && player.kind.video()) {
            (IconName::VolumeOff, "取消静音", "取消静音  M")
        } else {
            (IconName::Volume2, "静音", "静音  M")
        };
        let mute = design::icon_button("media-mute")
            .icon(kit_icon(sound_icon))
            .accessibility_label(sound_label)
            .tooltip(sound_tip)
            .disabled(!ready || p.video_only)
            .tab_stop(ready && !p.video_only)
            .on_click(cx.listener(|this, _, _, _| {
                if let Body::Media(v) = &this.body {
                    v.control.send(Action::Mute);
                }
            }));
        let elapsed = if ready {
            timestamp(position, p.duration)
        } else {
            "--:--".into()
        };
        let duration = if p.duration > 0. {
            timestamp(p.duration, p.duration)
        } else {
            "--:--".into()
        };
        let elapsed = design::monospaced(design::caption(div(), 1.))
            .id("media-position")
            .flex_none()
            .child(elapsed)
            .when(p.seekable, |time| {
                time.tooltip(|w, cx| design::tooltip("后退 5 秒  J　前进 5 秒  L", w, cx))
            });
        let slider = div()
            .flex_1()
            .min_w_0()
            .track_focus(&player.slider_focus)
            .child(
                design::slider_with_disabled(&player.slider, "播放进度", !p.seekable)
                    .tab_stop(p.seekable),
            );
        let row = design::inline_row()
            .w_full()
            .flex_shrink_0()
            .child(play)
            .child(elapsed)
            .child(slider)
            .child(design::monospaced(design::hint(duration.clone(), cx)).flex_none())
            .child(mute);
        let body = design::group()
            .size_full()
            .items_center()
            .justify_center()
            .overflow_hidden();
        let body = if let Some(image) = &player.image {
            let area = self.area.size;
            let scale = (area.width.as_f32().max(1.) / image.width as f32)
                .min(area.height.as_f32().max(1.) / image.height as f32);
            body.child(image.element(scale))
        } else if player.kind.video() {
            body.child(design::muted("正在载入视频…", 1., cx))
        } else {
            let title = self
                .path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let filename = self
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let info = match (ready, p.duration > 0.) {
                (false, _) => "正在载入音频…",
                (true, false) => "时长未知",
                (true, true) => duration.as_str(),
            };
            let name = design::card_title(div(), 1.)
                .id("media-audio-name")
                .max_w_full()
                .truncate()
                .child(title)
                .tooltip(move |w, cx| design::tooltip(filename.clone(), w, cx));
            body.child(design::sized_icon(
                kit_icon(IconName::Music),
                design::HEADER_ICON_SIZE,
            ))
            .child(
                design::compact_field()
                    .max_w_full()
                    .items_center()
                    .child(name)
                    .child(design::muted(
                        format!("{} · {info}", player.kind.label()),
                        1.,
                        cx,
                    )),
            )
        };
        (row, body.into_any_element())
    }
}
