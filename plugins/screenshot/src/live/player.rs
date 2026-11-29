use super::record::{self, Command as RecordCommand, Event as RecordEvent};
use crate::{
    editor::{Run, texture},
    geometry::Area,
    media, native,
};
use gpui_kit::{
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
        slider::{Slider, SliderEvent, SliderState},
    },
    prelude::*,
    *,
};
use image::RgbaImage;
use std::{
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, atomic::Ordering, mpsc},
    time::{Duration, Instant},
};

enum Command {
    Play(u64, f64, f64),
    Still(u64, f64),
    Release(RecordCommand),
}
enum Frame {
    Image(u64, f64, RgbaImage),
    End(u64),
    Error(u64, String),
}
const SPEEDS: [f64; 6] = [0.5, 1., 1.5, 2., 3., 4.];

fn decode(
    path: &Path,
    commands: mpsc::Receiver<Command>,
    frames: &async_channel::Sender<Frame>,
    rec: &mpsc::Sender<RecordCommand>,
) {
    let mut stream: Option<media::PreviewStream> = None;
    let mut generation = 0;
    let mut position = 0.;
    let mut rate = 1.;
    let mut next = Instant::now();
    let fps = f64::from(media::PREVIEW_FPS);
    loop {
        let wait = if stream.is_some() {
            next.saturating_duration_since(Instant::now())
                .max(Duration::from_millis(8))
        } else {
            Duration::from_secs(60)
        };
        match commands.recv_timeout(wait) {
            Ok(Command::Release(cmd)) => {
                drop(stream.take());
                let _ = rec.send(cmd);
            }
            Ok(Command::Still(id, at)) => {
                drop(stream.take());
                let message = match media::preview_frame(path, at, 960) {
                    Ok(image) => Frame::Image(id, at, image),
                    Err(e) => Frame::Error(id, e),
                };
                if frames.send_blocking(message).is_err() {
                    break;
                }
            }
            Ok(Command::Play(id, at, speed)) => {
                drop(stream.take());
                generation = id;
                position = at;
                rate = speed;
                match media::PreviewStream::start(path, at, 960) {
                    Ok(s) => {
                        stream = Some(s);
                        next = Instant::now();
                    }
                    Err(e) => {
                        if frames.send_blocking(Frame::Error(id, e)).is_err() {
                            break;
                        }
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let Some(s) = stream.as_mut() else { continue };
                match s.try_frame() {
                    Ok(Some(img)) => {
                        if frames
                            .send_blocking(Frame::Image(generation, position, img))
                            .is_err()
                        {
                            break;
                        }
                        position += 1. / fps;
                        next = Instant::now() + Duration::from_secs_f64(1. / fps / rate);
                    }
                    Ok(None) if s.is_finished() => {
                        drop(stream.take());
                        if frames.send_blocking(Frame::End(generation)).is_err() {
                            break;
                        }
                    }
                    Ok(None) => {
                        next = Instant::now() + Duration::from_millis(8);
                    }
                    Err(e) => {
                        drop(stream.take());
                        if frames.send_blocking(Frame::Error(generation, e)).is_err() {
                            break;
                        }
                    }
                }
            }
        }
    }
}

struct Player {
    run: Rc<Run>,
    session: Rc<record::Session>,
    area: Area,
    dir: PathBuf,
    decoder: mpsc::Sender<Command>,
    duration: f64,
    at: f64,
    generation: u64,
    speed: usize,
    playing: bool,
    repeat: bool,
    dragging: bool,
    busy: bool,
    saved: bool,
    image: Option<Arc<RenderImage>>,
    notice: String,
    confirm_discard: bool,
    slider: Entity<SliderState>,
    focus: FocusHandle,
}
impl Player {
    fn seek(&mut self, at: f64, play: bool, cx: &mut Context<Self>) {
        if self.busy
            || self.saved
            || self.run.ended.get()
            || self.run.ticket.cancelled.load(Ordering::Acquire)
        {
            return;
        }
        self.at = at.clamp(0., (self.duration - 1. / 30.).max(0.));
        self.playing = play;
        self.generation += 1;
        let cmd = if play {
            Command::Play(self.generation, self.at, SPEEDS[self.speed])
        } else {
            Command::Still(self.generation, self.at)
        };
        if self.decoder.send(cmd).is_err() {
            self.notice = "视频预览解码器已停止".into();
            if !self.run.ticket.cancelled.load(Ordering::Acquire) {
                self.run
                    .ticket
                    .error("DECODER_HANDOFF_FAILED", &self.notice);
            }
            self.playing = false;
        }
        cx.notify();
    }
    fn release(&mut self, cmd: RecordCommand, cx: &mut Context<Self>) {
        if matches!(cmd, RecordCommand::Keep) || self.run.ticket.cancelled.load(Ordering::Acquire) {
            self.session.stop();
            self.busy = true;
            self.playing = false;
            self.generation += 1;
            cx.notify();
            return;
        }
        if self.run.ended.get() || self.busy {
            return;
        }
        self.busy = true;
        self.playing = false;
        self.generation += 1;
        if self.decoder.send(Command::Release(cmd)).is_err() {
            self.busy = false;
            self.notice = "无法交接录屏文件，原分段已保留".into();
            if !self.run.ticket.cancelled.load(Ordering::Acquire) {
                self.run
                    .ticket
                    .error("DECODER_HANDOFF_FAILED", &self.notice);
            }
        }
        cx.notify();
    }
    fn command(&mut self, label: &str, w: &mut Window, cx: &mut Context<Self>) {
        if label == "关闭并保留"
            || label == "完成"
            || self.run.ticket.cancelled.load(Ordering::Acquire)
        {
            self.release(RecordCommand::Keep, cx);
            return;
        }
        if self.run.ended.get() || self.busy || (self.saved && label != "打开恢复目录") {
            return;
        }
        match label {
            "播放" => {
                let pos = if self.at >= self.duration - 1. / 30. {
                    0.
                } else {
                    self.at
                };
                self.seek(pos, !self.playing, cx);
            }
            "前一帧" => self.seek(self.at - 1. / 30., false, cx),
            "后一帧" => self.seek(self.at + 1. / 30., false, cx),
            "后退 5 秒" => self.seek(self.at - 5., self.playing, cx),
            "前进 5 秒" => self.seek(self.at + 5., self.playing, cx),
            "倍速" => {
                self.speed = (self.speed + 1) % SPEEDS.len();
                self.seek(self.at, self.playing, cx);
            }
            "循环" => self.repeat = !self.repeat,
            "另存 MP4" => {
                self.busy = true;
                let owner = w.window_handle();
                let choice = self.run.choose_path(w, native::SaveFormat::Mp4, cx);
                cx.spawn(async move |view, cx| {
                    let result = choice.await;
                    let _ = view.update(cx, |v, cx| {
                        if !v.run.active(owner) {
                            return;
                        }
                        v.busy = false;
                        match result {
                            Ok(Some(path)) => v.release(RecordCommand::Save(path), cx),
                            Ok(None) => {}
                            Err(e) => v.notice = e,
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            "丢弃" => self.confirm_discard = true,
            "确认丢弃" => self.release(RecordCommand::Discard, cx),
            "保留" => self.confirm_discard = false,
            "打开恢复目录" => cx.reveal_path(&self.dir),
            _ => {}
        }
        cx.notify();
    }
}
impl Render for Player {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut screen = div()
            .w_full()
            .flex_1()
            .min_h_0()
            .bg(black())
            .flex()
            .items_center()
            .justify_center();
        if let Some(frame) = &self.image {
            screen = screen.child(
                img(frame.clone())
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            );
        }
        let labels: &[&str] = if self.saved {
            &["打开恢复目录", "完成"]
        } else if self.confirm_discard {
            &["确认丢弃", "保留"]
        } else {
            &[
                "播放",
                "后退 5 秒",
                "前进 5 秒",
                "前一帧",
                "后一帧",
                "倍速",
                "循环",
                "另存 MP4",
                "丢弃",
                "打开恢复目录",
                "关闭并保留",
            ]
        };
        let mut buttons = div().flex().flex_wrap().gap_1();
        for &label in labels {
            let caption = match label {
                "播放" if self.playing => "暂停".into(),
                "倍速" => format!("{}×", SPEEDS[self.speed]),
                "循环" if self.repeat => "关闭循环".into(),
                _ => label.to_owned(),
            };
            let mut b = Button::new(label).small().label(caption);
            if label == "另存 MP4" {
                b = b.primary()
            }
            buttons =
                buttons.child(b.on_click(cx.listener(move |v, _, w, cx| v.command(label, w, cx))));
        }
        let mut panel = div()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(format!(
                        "{} / {}",
                        record::time(Duration::from_secs_f64(self.at)),
                        record::time(Duration::from_secs_f64(self.duration))
                    ))
                    .child(
                        div()
                            .flex_1()
                            .child(Slider::new(&self.slider).accessibility_label("视频进度")),
                    ),
            )
            .child(buttons);
        if self.confirm_discard {
            panel = panel.child("丢弃将删除本次录屏及其分段。");
        }
        if !self.notice.is_empty() {
            panel = panel.child(self.notice.clone());
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|v, e: &KeyDownEvent, w, cx| {
                let label = match e.keystroke.key.as_str() {
                    "space" => "播放",
                    "left" => "后退 5 秒",
                    "right" => "前进 5 秒",
                    "," => "前一帧",
                    "." => "后一帧",
                    "escape" => "关闭并保留",
                    _ => return,
                };
                v.command(label, w, cx);
                cx.stop_propagation();
            }))
            .child(screen)
            .child(panel)
    }
}

pub(super) fn open(
    path: PathBuf,
    dir: PathBuf,
    duration: Duration,
    area: Area,
    session: Rc<record::Session>,
    events: async_channel::Receiver<RecordEvent>,
    run: Rc<Run>,
    cx: &mut App,
) -> Result<(), String> {
    let (commands, requests) = mpsc::channel();
    let rec = session.commands.clone();
    let (frames, pictures) = async_channel::bounded(2);
    std::thread::Builder::new()
        .name("screenshot-preview-decoder".into())
        .spawn(move || decode(&path, requests, &frames, &rec))
        .map_err(|e| e.to_string())?;
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(size(px(820.), px(570.)), cx)),
        ..Default::default()
    };
    let (handle, _) = lesportal_ui::open_window("录屏预览", options, cx, |w, cx| {
        let duration = duration.as_secs_f64().max(1. / 30.);
        cx.new(|cx| {
            let focus = cx.focus_handle();
            w.focus(&focus, cx);
            let slider = cx.new(|_| {
                SliderState::new()
                    .min(0.)
                    .max(duration as f32)
                    .step(1. / 30.)
                    .default_value(0.)
            });
            cx.subscribe_in(
                &slider,
                w,
                |v: &mut Player, _, e: &SliderEvent, _, cx| match e {
                    SliderEvent::Change(_) => v.dragging = true,
                    SliderEvent::Release(at) => {
                        v.dragging = false;
                        v.seek(f64::from(at.end()), v.playing, cx);
                    }
                },
            )
            .detach();
            let view = cx.weak_entity();
            w.on_window_should_close(cx, move |_, cx| {
                let _ = view.update(cx, |v, cx| v.release(RecordCommand::Keep, cx));
                false
            });
            cx.spawn_in(w, async move |view, cx| {
                while let Ok(frame) = pictures.recv().await {
                    let res = cx.update(|w, app| {
                        view.update(app, |v: &mut Player, cx| {
                            if v.run.ended.get() {
                                return;
                            }
                            match frame {
                                Frame::Image(id, at, img) if id == v.generation => {
                                    v.at = at.min(v.duration);
                                    if let Some(old) = v.image.replace(texture(img)) {
                                        let _ = w.drop_image(old);
                                    }
                                    if !v.dragging {
                                        v.slider
                                            .update(cx, |s, cx| s.set_value(v.at as f32, w, cx));
                                    }
                                }
                                Frame::End(id) if id == v.generation => {
                                    v.playing = false;
                                    v.at = v.duration;
                                    if v.repeat {
                                        v.seek(0., true, cx);
                                    }
                                }
                                Frame::Error(id, s) if id == v.generation => {
                                    v.playing = false;
                                    if !v.run.ticket.cancelled.load(Ordering::Acquire) {
                                        v.run.ticket.error("PREVIEW_DECODE_FAILED", &s);
                                    }
                                    v.notice = s;
                                }
                                _ => {}
                            }
                            cx.notify();
                        })
                    });
                    if !matches!(res, Ok(Ok(()))) {
                        break;
                    }
                }
            })
            .detach();
            cx.spawn_in(w, async move |view, cx| {
                while let Ok(event) = events.recv().await {
                    let closed = matches!(&event, RecordEvent::Saved | RecordEvent::Closed);
                    let res = view.update(cx, |v: &mut Player, cx| {
                        match event {
                            RecordEvent::PreviewError(e) => {
                                v.busy = false;
                                v.notice = e;
                                v.confirm_discard = false;
                            }
                            RecordEvent::SavedWithRecovery => {
                                v.saved = true;
                                v.busy = false;
                                v.notice = "视频已保存。部分会话文件仍在恢复目录中。".into();
                            }
                            RecordEvent::Saved => v.run.complete("saved", v.area, cx),
                            RecordEvent::Closed => v.run.finish(Ok(None), cx),
                            _ => {}
                        }
                        cx.notify();
                    });
                    if closed || res.is_err() {
                        break;
                    }
                }
            })
            .detach();
            let mut v = Player {
                run: run.clone(),
                session,
                area,
                dir,
                decoder: commands,
                duration,
                at: 0.,
                generation: 0,
                speed: 1,
                playing: false,
                repeat: false,
                dragging: false,
                busy: false,
                saved: false,
                image: None,
                notice: String::new(),
                confirm_discard: false,
                slider,
                focus,
            };
            v.seek(0., true, cx);
            v
        })
    })
    .map_err(|e| e.to_string())?;
    // Retain the control window for an actionable error if preview creation fails.
    run.clear(cx);
    run.views.borrow_mut().push(handle);
    Ok(())
}
