mod toolbar;
use super::record::{self, Command as RecordCommand, Event as RecordEvent};
use crate::{
    editor::Run,
    geometry::{Area, Pt},
    media, native,
};
use gpui_kit::{
    component::slider::{SliderEvent, SliderState},
    prelude::*,
    *,
};
use std::{
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, atomic::Ordering, mpsc},
    time::{Duration, Instant},
};

enum Command {
    Play(f64, f64),
    Still(f64),
    Pause,
    Release(RecordCommand),
}
enum Frame {
    Image(u64, f64, Arc<RenderImage>),
    End(u64),
    Error(u64, String),
    CommandFailed(u64, &'static str, String),
}
const SPEEDS: [f64; 6] = [0.5, 1., 1.5, 2., 3., 4.];

fn decode(
    tool: &media::Ffmpeg,
    path: &Path,
    max_width: u32,
    commands: mpsc::Receiver<(u64, Command)>,
    frames: &async_channel::Sender<Frame>,
    rec: &mpsc::Sender<RecordCommand>,
) {
    let mut stream: Option<media::PreviewStream> = None;
    let mut generation = 0;
    let mut position = 0.;
    let mut rate = 1.;
    let mut next = Instant::now();
    let mut fps = f64::from(media::PREVIEW_FPS);
    'decoder: loop {
        let wait = if stream.is_some() {
            next.saturating_duration_since(Instant::now())
                .max(Duration::from_millis(8))
        } else {
            Duration::from_secs(60)
        };
        let mut received = commands.recv_timeout(wait);
        if let Ok((id, _)) = &received
            && let Err(reason) = media::PreviewStream::release(&mut stream)
        {
            if frames
                .send_blocking(Frame::CommandFailed(*id, "PREVIEW_RELEASE_FAILED", reason))
                .is_err()
            {
                break;
            }
            continue;
        }
        // The view only consumes the latest generation. A new visual request
        // may have arrived while the old decoder was stopping. Never skip a
        // file handoff or read beyond it.
        while matches!(
            &received,
            Ok((_, Command::Still(_) | Command::Play(..) | Command::Pause))
        ) {
            match commands.try_recv() {
                Ok(next) => received = Ok(next),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => break 'decoder,
            }
        }
        match received {
            Ok((_, Command::Pause)) => {}
            Ok((id, Command::Release(cmd))) => {
                if rec.send(cmd).is_err() {
                    let _ = frames.send_blocking(Frame::CommandFailed(
                        id,
                        "DECODER_HANDOFF_FAILED",
                        "无法交接录屏文件，已保留录像".into(),
                    ));
                    break;
                }
            }
            Ok((id, Command::Still(at))) => {
                let message = match media::preview_frame(tool, path, at, max_width) {
                    Ok(image) => Frame::Image(id, at, lesportal_ui::design::capture_texture(image)),
                    Err(e) => Frame::Error(id, e),
                };
                if frames.send_blocking(message).is_err() {
                    break;
                }
            }
            Ok((id, Command::Play(at, speed))) => {
                generation = id;
                position = at;
                rate = speed;
                // Advance media time at the chosen speed without copying up to
                // 120 full-resolution images per second on 4× playback.
                fps = f64::from(media::PREVIEW_FPS) / rate.max(1.);
                match media::PreviewStream::start(tool, path, at, max_width, fps) {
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
                            .send_blocking(Frame::Image(
                                generation,
                                position,
                                lesportal_ui::design::capture_texture(img),
                            ))
                            .is_err()
                        {
                            break;
                        }
                        position += 1. / fps;
                        let interval = Duration::from_secs_f64(1. / fps / rate);
                        next = (next + interval).max(Instant::now());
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
                        // Keep the child owned if the release itself fails, so a queued
                        // save/discard must still wait for it before touching the file.
                        let reason = media::PreviewStream::release(&mut stream)
                            .err()
                            .unwrap_or(e);
                        if frames
                            .send_blocking(Frame::Error(generation, reason))
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
        }
    }
    // A closed preview no longer issues file commands, but its decoder also needs reaping.
    let _ = media::PreviewStream::release(&mut stream);
}

struct CopiedRecording {
    path: tempfile::TempPath,
    metadata: std::fs::Metadata,
}
impl CopiedRecording {
    fn unchanged(&self) -> bool {
        self.path.symlink_metadata().is_ok_and(|current| {
            current.is_file()
                && current.len() == self.metadata.len()
                && current.modified().ok() == self.metadata.modified().ok()
        })
    }
}

struct PendingCopy {
    // Dropping this request cancels its timer before another copy can start.
    _timer: Task<()>,
    slow: bool,
}

struct Player {
    run: Rc<Run>,
    session: Rc<record::Session>,
    area: Area,
    dir: PathBuf,
    decoder: mpsc::Sender<(u64, Command)>,
    duration: f64,
    at: f64,
    generation: u64,
    speed: usize,
    playing: bool,
    repeat: bool,
    dragging: bool,
    busy: bool,
    copy_request: u64,
    pending_copy: Option<PendingCopy>,
    copy_error: String,
    copied: Option<CopiedRecording>,
    image: Option<Arc<RenderImage>>,
    notice: String,
    opened: bool,
    slider: Entity<SliderState>,
    focus: FocusHandle,
}
impl Player {
    fn seek(&mut self, at: f64, play: bool, cx: &mut Context<Self>) {
        if self.busy || self.run.ended.get() || self.run.ticket.cancelled.load(Ordering::Acquire) {
            return;
        }
        self.at = at.clamp(0., (self.duration - 1. / 30.).max(0.));
        self.playing = play;
        self.generation += 1;
        let cmd = if play {
            Command::Play(self.at, SPEEDS[self.speed])
        } else {
            Command::Still(self.at)
        };
        if self.decoder.send((self.generation, cmd)).is_err() {
            self.notice = "无法继续预览，录像已保留".into();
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
            self.pending_copy = None;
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
        if self
            .decoder
            .send((self.generation, Command::Release(cmd)))
            .is_err()
        {
            self.busy = false;
            self.notice = "无法处理录像，原文件已保留".into();
            if !self.run.ticket.cancelled.load(Ordering::Acquire) {
                self.run
                    .ticket
                    .error("DECODER_HANDOFF_FAILED", &self.notice);
            }
        }
        cx.notify();
    }
    fn copy_result(&mut self, result: Result<(), String>) {
        let ticket = &self.run.ticket;
        match result {
            Ok(()) => {
                ticket.diagnostic("info", "MP4_CLIPBOARD_READY");
                self.copy_error.clear();
            }
            Err(e) => {
                if !ticket.cancelled.load(Ordering::Acquire) {
                    ticket.error("MP4_CLIPBOARD_WRITE_FAILED", &e);
                    self.copy_error = "录屏未能复制到剪贴板，请重试".into();
                }
            }
        }
    }
    fn publish_copy(&mut self, w: &Window, mut path: tempfile::TempPath) {
        let result = path
            .symlink_metadata()
            .map_err(|e| e.to_string())
            .and_then(|metadata| {
                if !metadata.is_file() || metadata.len() == 0 {
                    return Err("录屏副本无效".into());
                }
                native::copy_file(w, &mut path, &self.run.ticket)?;
                self.copied = Some(CopiedRecording { path, metadata });
                Ok(())
            });
        self.copy_result(result);
    }
    fn copy(&mut self, w: &Window, cx: &mut Context<Self>) {
        if let Some(copy) = self.copied.as_mut().filter(|copy| copy.unchanged()) {
            let result = native::copy_file(w, &mut copy.path, &self.run.ticket);
            self.copy_result(result);
            return;
        }
        // The worker only reads the finished MP4. Keep the decoder and playback
        // running, but serialize the copy with save/discard and session shutdown.
        if self.session.commands.send(RecordCommand::Copy).is_ok() {
            self.copy_error.clear();
            // Playback can seek while the file is copied, so its generation
            // cannot identify this request.
            self.copy_request = self.copy_request.wrapping_add(1);
            let request = self.copy_request;
            let owner = w.window_handle();
            let delay = lesportal_ui::design::feedback_delay(cx);
            let timer = cx.spawn(async move |view, cx| {
                delay.await;
                let _ = view.update(cx, |v, cx| {
                    if v.run.owns_window(owner)
                        && v.copy_request == request
                        && let Some(copy) = &mut v.pending_copy
                    {
                        copy.slow = true;
                        cx.notify();
                    }
                });
            });
            self.pending_copy = Some(PendingCopy {
                _timer: timer,
                slow: false,
            });
        } else {
            self.copy_error = "无法复制录屏，录像已保留".into();
            self.run
                .ticket
                .error("MP4_CLIPBOARD_REQUEST_FAILED", &self.copy_error);
        }
    }
    fn command(&mut self, label: &str, w: &mut Window, cx: &mut Context<Self>) {
        if label == "关闭" || self.run.ticket.cancelled.load(Ordering::Acquire) {
            self.release(RecordCommand::Keep, cx);
            return;
        }
        if self.run.ended.get()
            || self.busy
            || (self.pending_copy.is_some() && matches!(label, "复制" | "保存" | "丢弃"))
        {
            return;
        }
        if !self.opened && matches!(label, "播放" | "前一帧" | "后一帧" | "快退" | "快进")
        {
            return;
        }
        match label {
            "播放" if self.playing => {
                self.generation += 1;
                self.playing = false;
                if self
                    .decoder
                    .send((self.generation, Command::Pause))
                    .is_err()
                {
                    self.notice = "无法继续预览，录像已保留".into();
                    self.run
                        .ticket
                        .error("DECODER_HANDOFF_FAILED", &self.notice);
                }
            }
            "播放" => {
                let pos = if self.at >= self.duration {
                    0.
                } else {
                    self.at
                };
                self.seek(pos, !self.playing, cx);
            }
            "前一帧" => self.seek(self.at - 1. / 30., false, cx),
            "后一帧" => self.seek(self.at + 1. / 30., false, cx),
            "快退" => self.seek(self.at - 5., self.playing, cx),
            "快进" => self.seek(self.at + 5., self.playing, cx),
            "倍速" => {
                self.speed = (self.speed + 1) % SPEEDS.len();
                if self.opened {
                    self.seek(self.at, true, cx);
                }
            }
            "循环" => self.repeat = !self.repeat,
            "复制" => self.copy(w, cx),
            "保存" => {
                self.busy = true;
                let owner = w.window_handle();
                let choice = self.run.choose_path(w, native::SaveFormat::Mp4, cx);
                cx.spawn(async move |view, cx| {
                    let result = choice.await;
                    let _ = view.update(cx, |v, cx| {
                        if !v.run.owns_window(owner) {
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
            "丢弃" => self.release(RecordCommand::Discard, cx),
            _ => {}
        }
        cx.notify();
    }
}
pub(super) async fn open(
    path: PathBuf,
    dir: PathBuf,
    duration: Duration,
    area: Area,
    session: Rc<record::Session>,
    events: async_channel::Receiver<RecordEvent>,
    run: Rc<Run>,
    cx: &mut AsyncApp,
) -> Result<(), String> {
    let (commands, requests) = mpsc::channel();
    let rec = session.commands.clone();
    let tool = session.tool.clone();
    let (frames, pictures) = async_channel::bounded(2);
    std::thread::Builder::new()
        .name("screenshot-preview-decoder".into())
        .spawn(move || decode(&tool, &path, area.w as u32, requests, &frames, &rec))
        .map_err(|e| e.to_string())?;
    let (monitor, display_id) =
        native::monitor_at(Pt::new(area.x + area.w / 2, area.y + area.h / 2))
            .ok_or("无法确定录制预览的显示器")?;
    let work = super::work_area(monitor);
    let scale = super::scale(monitor);
    let width = area.w.max((480. * scale).round() as i32).min(work.w);
    let height = area.h.max((280. * scale).round() as i32).min(work.h);
    let x = area.x.clamp(work.x, work.right() - width);
    let y = area.y.clamp(work.y, work.bottom() - height);
    let options = WindowOptions {
        display_id: Some(display_id),
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(x as f32 / scale), px(y as f32 / scale)),
            size(px(width as f32 / scale), px(height as f32 / scale)),
        ))),
        window_min_size: Some(size(
            px(480f32.min(work.w as f32 / scale)),
            px(280f32.min(work.h as f32 / scale)),
        )),
        ..Default::default()
    };
    let owner = run.clone();
    let build = move |w: &mut Window, cx: &mut App| {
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
                                    v.opened = true;
                                    v.at = at.min(v.duration);
                                    if let Some(old) = v.image.replace(img) {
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
                                    if !v.dragging {
                                        v.slider.update(cx, |s, cx| {
                                            s.set_value(v.duration as f32, w, cx)
                                        });
                                    }
                                    if v.repeat {
                                        v.seek(0., true, cx);
                                    }
                                }
                                Frame::CommandFailed(id, code, reason) if id == v.generation => {
                                    if !v.run.ticket.cancelled.load(Ordering::Acquire) {
                                        v.run.ticket.error(code, &reason);
                                        v.notice = "录像暂时无法操作，请重试".into();
                                    }
                                    v.busy = false;
                                    v.playing = false;
                                }
                                Frame::Error(id, s) if id == v.generation => {
                                    v.playing = false;
                                    if !v.run.ticket.cancelled.load(Ordering::Acquire) {
                                        v.run.ticket.error("PREVIEW_DECODE_FAILED", &s);
                                        v.run.finish(Err("录屏预览失败".into()), cx);
                                    }
                                }
                                _ => return,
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
                    let closed = matches!(
                        &event,
                        RecordEvent::Saved | RecordEvent::SavedWithRecovery | RecordEvent::Closed
                    );
                    let res = cx.update(|w, app| {
                        view.update(app, |v: &mut Player, cx| {
                            match event {
                                RecordEvent::ClipboardReady(path) => {
                                    if v.pending_copy.take().is_some()
                                        && v.run.owns_window(w.window_handle())
                                    {
                                        v.publish_copy(w, path);
                                    }
                                }
                                RecordEvent::PreviewError(e) => {
                                    if !v.run.owns_window(w.window_handle()) {
                                        return;
                                    }
                                    // File commands are serialized. Retrying a copy must not
                                    // remove a previous save or playback failure.
                                    if v.pending_copy.take().is_some() {
                                        v.copy_error = e;
                                    } else {
                                        v.notice = e;
                                    }
                                    v.busy = false;
                                }
                                RecordEvent::SavedWithRecovery | RecordEvent::Saved => {
                                    v.run.complete("saved", v.area, cx)
                                }
                                RecordEvent::Closed if v.copied.is_some() => {
                                    v.run.complete("recording-copied", v.area, cx)
                                }
                                RecordEvent::Closed => v.run.finish(Ok(None), cx),
                                _ => {}
                            }
                            cx.notify();
                        })
                    });
                    if closed || !matches!(res, Ok(Ok(()))) {
                        break;
                    }
                }
            })
            .detach();
            let mut v = Player {
                run,
                session,
                area,
                dir,
                decoder: commands,
                duration,
                at: 0.,
                generation: 0,
                speed: 1,
                playing: false,
                repeat: true,
                dragging: false,
                busy: false,
                copy_request: 0,
                pending_copy: None,
                copy_error: String::new(),
                copied: None,
                image: None,
                notice: String::new(),
                opened: false,
                slider,
                focus,
            };
            v.seek(0., true, cx);
            v
        })
    };
    let (handle, _) = cx
        .update(|cx| lesportal_ui::open_floating_window("录制预览", options, cx, build))
        .await
        .map_err(|e| e.to_string())?;
    // Retain the control window for an actionable error if preview creation fails.
    cx.update(|cx| owner.attach_result(handle, cx));
    Ok(())
}
