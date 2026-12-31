mod capture;

use super::Surface;
use crate::{editor::Run, geometry::Area, native, views};
use capture::{Command, Event};
use gpui_kit::{component::button::ButtonVariants, prelude::FluentBuilder, *};
use lesportal_ui::design::{self, Disableable};
use std::{
    rc::Rc,
    sync::{atomic::Ordering, mpsc},
};

const BUTTON_WIDTH: Pixels = px(48.);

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
    let text_width = design::window_text_width(text, design::TYPE_CAPTION, metrics, cx);
    let edges = f32::from(design::TOOLBAR_EDGE.pixels()) * 2.;
    surface.bounds(
        f32::from(text_width).ceil()
            + edges
            + f32::from(design::GROUP_GAP.pixels() + design::FIELD_GAP.pixels())
            + f32::from(BUTTON_WIDTH) * 2.,
        f32::from(design::COMPACT_HEIGHT.pixels()) + edges,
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
            if !run.owns_window(handle)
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
        let button = |id: &'static str, label: &'static str| {
            design::tool_button(id).label(label).w(BUTTON_WIDTH).p_0()
        };
        design::floating_toolbar(div().size_full(), cx)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|v, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" && !e.is_held {
                    v.run.finish(Ok(None), cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .mr(design::GROUP_GAP)
                    .map(|d| design::caption(d, 1.))
                    .child(self.notice.clone()),
            )
            .child(
                button("long-finish", "完成")
                    .primary()
                    .disabled(self.finishing)
                    .on_click(cx.listener(|v, _, _, cx| v.finish(cx))),
            )
            .child(
                button("long-cancel", "取消")
                    .secondary()
                    .ml(design::FIELD_GAP)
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
    let controls = surface.owned();
    let owner = run.clone();
    let ready = surface.popup(bar, bar, &run, cx, move |w, cx| {
        let close = owner.clone();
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
                            if !v.run.owns_window(w.window_handle()) {
                                return;
                            }
                            match event {
                                Event::Started => {
                                    v.run.ticket.diagnostic("info", "LONG_CAPTURE_STARTED")
                                }
                                Event::Status(s) => v.status(s, w, cx),
                                Event::SampleError(e) => {
                                    v.run.ticket.error("LONG_SAMPLE_FAILED", &e);
                                    v.status("采集失败，请重试或保存已捕获内容".into(), w, cx);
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
                                    cx.spawn(async move |_, cx| {
                                        if run.ended.get() {
                                            return;
                                        }
                                        if run.ticket.cancelled.load(Ordering::Acquire) {
                                            cx.update(|cx| run.finish(Ok(None), cx));
                                        } else {
                                            let result =
                                                views::long_preview(image, area, run.clone(), cx)
                                                    .await;
                                            if run.ended.get() {
                                                return;
                                            }
                                            match result {
                                                Ok(()) => run
                                                    .ticket
                                                    .diagnostic("info", "LONG_PREVIEW_READY"),
                                                Err(e) => cx.update(|cx| {
                                                    fail(&run, "LONG_PREVIEW_FAILED", &e, cx)
                                                }),
                                            }
                                        }
                                    })
                                    .detach();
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
                run: owner,
                surface: controls,
                commands: tx,
                notice,
                bounds: bar,
                finishing: false,
                focus,
            }
        })
    });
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
