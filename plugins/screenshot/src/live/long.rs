use super::scroll::{Observer, Progress, Stitcher};
use crate::{
    editor::{Run, texture},
    geometry::Area,
    native, views,
};
use gpui_kit::{
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
    },
    prelude::*,
    *,
};
use image::RgbaImage;
use std::{
    rc::Rc,
    sync::{Arc, atomic::Ordering, mpsc},
    time::{Duration, Instant},
};

enum Command {
    Finish,
}
enum Event {
    Status(String, Option<RgbaImage>),
    StitchError(String),
    Image(RgbaImage),
    Error(String),
}

fn capture(
    area: Area,
    commands: mpsc::Receiver<Command>,
    events: &async_channel::Sender<Event>,
) -> Result<(), String> {
    let observer = Observer::start(area)?;
    let mut stitch = Stitcher::new(native::capture(area)?);
    let status = |message: String, thumbnail| {
        events
            .send_blocking(Event::Status(message, thumbnail))
            .is_ok()
    };
    if !status(
        format!("已捕获 {} px · 在选区向下滚动", stitch.height()),
        Some(stitch.thumbnail()),
    ) {
        return Ok(());
    }
    let mut epoch = observer.epoch.load(Ordering::Acquire);
    let mut settle = None;
    let mut previous = None;
    let mut stable = 0;
    let mut duplicates = 0;
    let mut finishing = false;
    loop {
        match commands.recv_timeout(Duration::from_millis(30)) {
            Ok(Command::Finish) => finishing = true,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        let serial = observer.epoch.load(Ordering::Acquire);
        if epoch != serial {
            epoch = serial;
            stable = 0;
            previous = None;
            settle = Some(Instant::now());
        }
        if let Some(since) = settle {
            let frame = native::capture(area)?;
            if previous.as_ref() == Some(&frame) {
                stable += 1
            } else {
                stable = 0
            }
            if stable >= 2 || since.elapsed() >= Duration::from_secs(2) {
                match stitch.append(frame) {
                    Ok(Progress::Added) => {
                        duplicates = 0;
                        if !status(
                            format!("已捕获 {} px", stitch.height()),
                            Some(stitch.thumbnail()),
                        ) {
                            return Ok(());
                        }
                    }
                    Ok(Progress::Duplicate) => {
                        duplicates += 1;
                        let hint = if duplicates >= 3 {
                            " · 可能已到底部"
                        } else {
                            ""
                        };
                        if !status(format!("已捕获 {} px{hint}", stitch.height()), None) {
                            return Ok(());
                        }
                    }
                    Ok(Progress::Gap) => {
                        duplicates = 0;
                        if !status("本次滚动跨度过大，请往回滚一点再继续".into(), None)
                        {
                            return Ok(());
                        }
                    }
                    Err(e) => {
                        if events.send_blocking(Event::StitchError(e)).is_err() {
                            return Ok(());
                        }
                    }
                }
                settle = None;
                previous = None;
            } else {
                previous = Some(frame);
            }
        }
        if finishing && settle.is_none() {
            let _ = events.send_blocking(Event::Image(stitch.finish()?));
            return Ok(());
        }
    }
}

struct Controls {
    run: Rc<Run>,
    area: Area,
    commands: mpsc::Sender<Command>,
    notice: String,
    thumb: Option<Arc<RenderImage>>,
    pending: bool,
    focus: FocusHandle,
}
impl Controls {
    fn finish(&mut self, cx: &mut Context<Self>) {
        if !self.pending {
            self.pending = true;
            self.notice = "正在整理最后一帧…".into();
            if self.commands.send(Command::Finish).is_err() {
                self.run.finish(Err("长截图采集已退出".into()), cx);
            }
            cx.notify();
        }
    }
}
impl Render for Controls {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut row = div().flex().items_center().gap_3();
        if let Some(img0) = &self.thumb {
            row = row.child(
                img(img0.clone())
                    .w(px(82.))
                    .h(px(62.))
                    .object_fit(ObjectFit::Contain),
            );
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_center()
            .gap_2()
            .p_3()
            .rounded_md()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(
                |v, e: &KeyDownEvent, _, cx| match e.keystroke.key.as_str() {
                    "escape" => v.run.finish(Ok(None), cx),
                    "enter" => v.finish(cx),
                    _ => {}
                },
            ))
            .child(row.child(self.notice.clone()))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Button::new("long-finish")
                            .small()
                            .primary()
                            .label("完成长图")
                            .on_click(cx.listener(|v, _, _, cx| v.finish(cx))),
                    )
                    .child(
                        Button::new("long-cancel")
                            .small()
                            .label("取消")
                            .on_click(cx.listener(|v, _, _, cx| v.run.finish(Ok(None), cx))),
                    ),
            )
    }
}
pub(super) fn open(surface: &super::Surface<'_>, run: Rc<Run>, cx: &mut App) -> Result<(), String> {
    let area = surface.region;
    let bar = surface.bounds(436., 164.);
    let (tx, rx) = mpsc::channel();
    let (events, updates) = async_channel::unbounded();
    let ready = surface.popup(bar, bar, &run, cx, |w, cx| {
        let close = run.clone();
        w.on_window_should_close(cx, move |_, cx| {
            close.finish(Ok(None), cx);
            false
        });
        let focus = cx.focus_handle();
        w.focus(&focus, cx);
        cx.new(|cx| {
            cx.spawn_in(w, async move |view, cx| {
                let mut last_stitch_error = None;
                while let Ok(event) = updates.recv().await {
                    let done = matches!(&event, Event::Image(_) | Event::Error(_));
                    let update = cx.update(|w, app| {
                        view.update(app, |v: &mut Controls, cx| {
                            if v.run.ended.get() {
                                return;
                            }
                            match event {
                                Event::Status(s, thumb) => {
                                    v.notice = s;
                                    if let Some(t) = thumb {
                                        last_stitch_error = None;
                                        if let Some(old) = v.thumb.replace(texture(t)) {
                                            let _ = w.drop_image(old);
                                        }
                                    }
                                }
                                Event::StitchError(e) => {
                                    if v.run.ticket.cancelled.load(Ordering::Acquire) {
                                        return;
                                    }
                                    if last_stitch_error.as_ref() != Some(&e) {
                                        v.run.ticket.error("LONG_STITCH_FAILED", &e);
                                        last_stitch_error = Some(e.clone());
                                    }
                                    v.notice = e;
                                }
                                Event::Error(e) => v.run.finish(Err(e), cx),
                                Event::Image(i) => {
                                    v.run.clear(cx);
                                    if let Err(e) =
                                        views::long_preview(i, v.area, v.run.clone(), cx)
                                    {
                                        v.run.finish(Err(e), cx);
                                    }
                                }
                            }
                            cx.notify();
                        })
                    });
                    if done || !matches!(update, Ok(Ok(()))) {
                        break;
                    }
                }
            })
            .detach();
            Controls {
                run: run.clone(),
                area,
                commands: tx,
                notice: "正在准备长截图…".into(),
                thumb: None,
                pending: false,
                focus,
            }
        })
    })?;
    std::thread::Builder::new()
        .name("screenshot-long-capture".into())
        .spawn(move || {
            if ready.recv().is_err() {
                return;
            }
            if let Err(e) = capture(area, rx, &events) {
                let _ = events.send_blocking(Event::Error(e));
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}
