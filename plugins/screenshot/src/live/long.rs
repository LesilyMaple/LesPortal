mod capture;

use super::Surface;
use crate::{editor::Run, geometry::Area, native, views};
use capture::{Command, Event};
use gpui_kit::{
    component::{
        ActiveTheme, Disableable, Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
    },
    *,
};
use std::{
    rc::Rc,
    sync::{atomic::Ordering, mpsc},
};

const TEXT_SIZE: f32 = 12.;
// The WPF Button style's 32-DIP minimum overrides the local 24-DIP height.
const BUTTON_HEIGHT: f32 = 32.;

fn fail(run: &Run, code: &'static str, reason: &str, cx: &mut App) {
    if run.ended.get() {
        return;
    }
    if run.ticket.cancelled.load(Ordering::Acquire) {
        run.finish(Ok(None), cx);
    } else {
        run.ticket.error(code, reason);
        run.finish(Err(code.into()), cx);
    }
}

fn bar_bounds(surface: &Surface<'_>, text: &str, metrics: &WindowTextSystem, cx: &App) -> Area {
    let style = TextRun {
        len: text.len(),
        font: font(cx.theme().font_family.clone()),
        ..Default::default()
    };
    let text_width = metrics
        .layout_line(text, px(TEXT_SIZE), &[style], None)
        .width;
    // 8-DIP side padding, 14 between status and buttons, 6 between buttons.
    surface.bounds(
        f32::from(text_width).ceil() + 16. + 14. + 48. * 2. + 6.,
        BUTTON_HEIGHT + 10.,
    )
}

struct Controls {
    run: Rc<Run>,
    surface: Surface<'static>,
    commands: mpsc::Sender<Command>,
    notice: String,
    bounds: Area,
    finishing: bool,
    focus: FocusHandle,
}

impl Controls {
    fn finish(&mut self, cx: &mut Context<Self>) {
        if self.finishing {
            return;
        }
        self.finishing = true;
        // If the worker has exited, its final event or channel closure owns the outcome.
        let _ = self.commands.send(Command::Finish);
        cx.notify();
    }

    fn status(&mut self, notice: String, w: &Window, cx: &mut Context<Self>) {
        if self.notice == notice {
            return;
        }
        self.notice = notice;
        let bounds = bar_bounds(&self.surface, &self.notice, w.text_system(), cx);
        let hwnd = native::hwnd(w);
        if self.bounds == bounds
            || (bounds.intersect(self.surface.region).is_some()
                && !super::excluded_from_capture(hwnd))
        {
            // Keep the last safe footprint if growing would put the bar in the image.
            return;
        }
        self.bounds = bounds;
        let run = self.run.clone();
        let handle = w.window_handle();
        cx.spawn(async move |view, cx| {
            if !run.active(handle)
                || !matches!(view.read_with(cx, |v, _| v.bounds == bounds), Ok(true))
            {
                return;
            }
            // Leave the GPUI update before SetWindowPos delivers synchronous DPI/size messages.
            if let Err(e) = super::place_bar(hwnd, bounds) {
                cx.update(|cx| fail(&run, "LONG_CAPTURE_FAILED", &e, cx));
            } else {
                let _ = handle.update(cx, |_, w, cx| w.bounds_changed(cx));
            }
        })
        .detach();
    }
}

impl Render for Controls {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (hover, pressed) = if cx.theme().mode.is_dark() {
            (rgb(0x60687d), rgb(0x707a8f))
        } else {
            (rgb(0xc4d1d8), rgb(0xa8b6c0))
        };
        let style = ButtonCustomVariant::new(cx)
            .foreground(white())
            .hover(hover.into())
            .active(pressed.into());
        let button = |id: &'static str, label: &'static str, background: Rgba| {
            Button::new(id)
                .custom(style)
                .small()
                .label(label)
                .w(px(48.))
                .h(px(BUTTON_HEIGHT))
                .p_0()
                .rounded(px(6.))
                .bg(background)
                .cursor_pointer()
        };
        div()
            .size_full()
            .flex()
            .flex_row()
            .items_center()
            .px(px(8.))
            .py(px(5.))
            .rounded(px(4.))
            .bg(rgba(0x101010e6))
            .text_color(white())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|v, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" {
                    v.run.finish(Ok(None), cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .mr(px(14.))
                    .text_size(px(TEXT_SIZE))
                    .child(self.notice.clone()),
            )
            .child(
                button("long-finish", "完成", rgb(0x2e9e5b))
                    .disabled(self.finishing)
                    .on_click(cx.listener(|v, _, _, cx| v.finish(cx))),
            )
            .child(
                button("long-cancel", "取消", rgba(0x3a3a4ab3))
                    .ml(px(6.))
                    .on_click(cx.listener(|v, _, _, cx| v.run.finish(Ok(None), cx))),
            )
    }
}

pub(super) fn open(surface: &Surface<'_>, run: Rc<Run>, cx: &mut App) -> Result<(), String> {
    let area = surface.region;
    let first = match native::capture(area) {
        Ok(image) => image,
        Err(e) => {
            fail(&run, "LONG_FIRST_FRAME_FAILED", &e, cx);
            return Ok(());
        }
    };
    if run.ticket.cancelled.load(Ordering::Acquire) {
        run.finish(Ok(None), cx);
        return Ok(());
    }
    let notice = format!("已捕获 {}px", first.height());
    let metrics = WindowTextSystem::new(cx.text_system().clone());
    let bar = bar_bounds(surface, &notice, &metrics, cx);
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
                loop {
                    let event = updates
                        .recv()
                        .await
                        .unwrap_or_else(|_| Event::Error("长截图采集线程已退出".into()));
                    let done = matches!(&event, Event::Image(_) | Event::Error(_));
                    let update = cx.update(|w, app| {
                        view.update(app, |v: &mut Controls, cx| {
                            if !v.run.active(w.window_handle()) {
                                return;
                            }
                            match event {
                                Event::Started => {
                                    v.run.ticket.diagnostic("info", "LONG_CAPTURE_STARTED")
                                }
                                Event::Status(s) => v.status(s, w, cx),
                                Event::SampleError(e) => {
                                    v.run.ticket.error("LONG_SAMPLE_FAILED", &e);
                                    v.status(e, w, cx);
                                }
                                Event::StitchError(e) => {
                                    v.run.ticket.error("LONG_STITCH_FAILED", &e);
                                    v.status(e, w, cx);
                                }
                                Event::Error(e) => fail(&v.run, "LONG_CAPTURE_FAILED", &e, cx),
                                Event::Image(image) => {
                                    let run = v.run.clone();
                                    run.clear(cx);
                                    // Dismiss the bar and its owned edges before opening the result.
                                    cx.defer(move |cx| {
                                        if run.ended.get() {
                                            return;
                                        }
                                        if run.ticket.cancelled.load(Ordering::Acquire) {
                                            run.finish(Ok(None), cx);
                                        } else {
                                            match views::long_preview(image, area, run.clone(), cx)
                                            {
                                                Ok(()) => run
                                                    .ticket
                                                    .diagnostic("info", "LONG_PREVIEW_READY"),
                                                Err(e) => fail(&run, "LONG_PREVIEW_FAILED", &e, cx),
                                            }
                                        }
                                    });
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
                surface: surface.owned(),
                commands: tx,
                notice,
                bounds: bar,
                finishing: false,
                focus,
            }
        })
    })?;
    let cancelled = run.ticket.cancelled.clone();
    if let Err(e) = std::thread::Builder::new()
        .name("screenshot-long-capture".into())
        .spawn(move || {
            if ready.recv().is_err() || cancelled.load(Ordering::Acquire) {
                return;
            }
            if let Err(e) = capture::run(area, first, rx, &events) {
                let _ = events.send_blocking(Event::Error(e));
            }
        })
    {
        fail(&run, "LONG_CAPTURE_FAILED", &e.to_string(), cx);
    }
    Ok(())
}
