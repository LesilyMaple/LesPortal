use crate::{
    editor::{Run, texture},
    geometry::{Area, Pt},
    live, media, native,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    component::{
        ActiveTheme, Disableable, Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        scroll::{ScrollableElement, ScrollbarAxis},
    },
    *,
};
use image::RgbaImage;
use lesportal_ui::ScrollContainer;
use std::{
    cell::Cell,
    rc::Rc,
    sync::{Arc, atomic::Ordering},
};

struct Pin {
    tiles: Vec<(Area, Arc<RenderImage>)>,
    rect: Area,
    base: Area,
    origin: (f64, f64),
    zoom: f64,
    minimum_zoom: f64,
    drag: Option<(Pt, (f64, f64))>,
    focus: FocusHandle,
}
impl Pin {
    fn update_rect(&mut self) {
        self.rect = Area::new(
            self.origin.0.round_ties_even() as i32,
            self.origin.1.round_ties_even() as i32,
            (f64::from(self.base.w) * self.zoom)
                .round_ties_even()
                .max(1.) as i32,
            (f64::from(self.base.h) * self.zoom)
                .round_ties_even()
                .max(1.) as i32,
        );
    }

    fn reposition(&self, w: &Window, cx: &mut Context<Self>) {
        let rect = self.rect;
        let handle = w.window_handle();
        cx.spawn(async move |view, cx| {
            if matches!(view.read_with(cx, |v, _| v.rect == rect), Ok(true))
                && let Ok(hwnd) = handle.update(cx, |_, w, _| native::hwnd(w))
            {
                native::position(hwnd, rect);
            }
        })
        .detach();
    }
}
impl Render for Pin {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = self.rect.w as f32 / w.scale_factor();
        let height = self.rect.h as f32 / w.scale_factor();
        let scale_x = (width - 2.).max(0.) / self.base.w as f32;
        let scale_y = (height - 2.).max(0.) / self.base.h as f32;
        div()
            .id("pinned-image")
            .size_full()
            .bg(black())
            .overflow_hidden()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|_, e: &KeyDownEvent, w, _| {
                if e.keystroke.key == "escape" {
                    w.remove_window();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, _, w, c| {
                    native::capture_mouse(native::hwnd(w));
                    v.drag = Some((native::cursor(), v.origin));
                    w.focus(&v.focus, c);
                }),
            )
            .on_mouse_move(cx.listener(|v, _, w, c| {
                if let Some((start, origin)) = v.drag {
                    let p = native::cursor();
                    v.origin = (
                        origin.0 + f64::from(p.x - start.x),
                        origin.1 + f64::from(p.y - start.y),
                    );
                    v.update_rect();
                    v.reposition(w, c);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|v, _, _, _| {
                    v.drag = None;
                    native::release_mouse();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|v, _, _, _| {
                    if v.drag.take().is_some() {
                        native::release_mouse();
                    }
                }),
            )
            .on_scroll(cx.listener(|v, e: &ScrollEvent, w, c| {
                let dy = f32::from(e.delta.pixel_delta(px(16.)).y);
                if dy == 0. {
                    return;
                }
                let z = (v.zoom * if dy > 0. { 1.2 } else { 1. / 1.2 }).clamp(v.minimum_zoom, 5.);
                if (z - v.zoom).abs() < f64::EPSILON {
                    return;
                }
                let p = native::cursor();
                let ratio = z / v.zoom;
                let (x, y) = (f64::from(p.x), f64::from(p.y));
                v.origin = (x - (x - v.origin.0) * ratio, y - (y - v.origin.1) * ratio);
                v.zoom = z;
                v.update_rect();
                v.reposition(w, c);
            }))
            .relative()
            .children(self.tiles.iter().map(|(r, im)| {
                img(im.clone())
                    .absolute()
                    .left(px(1. + r.x as f32 * scale_x))
                    .top(px(1. + r.y as f32 * scale_y))
                    .w(px(r.w as f32 * scale_x))
                    .h(px(r.h as f32 * scale_y))
                    .object_fit(ObjectFit::Fill)
            }))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .border_1()
                    .border_color(rgba(0xFFFFFF88)),
            )
    }
}
pub fn pin(
    img: RgbaImage,
    rect: Area,
    run: Rc<Run>,
    owner: AnyWindowHandle,
    cx: &App,
) -> Task<Result<(), String>> {
    pin_at_zoom(image_tiles(&img), rect, 1., run, owner, "pinned", cx)
}
fn image_tiles(img: &RgbaImage) -> Vec<(Area, Arc<RenderImage>)> {
    let mut tiles = Vec::new();
    for y in (0..img.height()).step_by(2048) {
        for x in (0..img.width()).step_by(2048) {
            let w = (img.width() - x).min(2048);
            let h = (img.height() - y).min(2048);
            let tile = image::imageops::crop_imm(img, x, y, w, h).to_image();
            tiles.push((
                Area::new(x as i32, y as i32, w as i32, h as i32),
                texture(tile),
            ));
        }
    }
    tiles
}
fn pin_at_zoom(
    tiles: Vec<(Area, Arc<RenderImage>)>,
    base: Area,
    zoom: f32,
    run: Rc<Run>,
    owner: AnyWindowHandle,
    outcome: &'static str,
    cx: &App,
) -> Task<Result<(), String>> {
    let rect = Area::new(
        base.x,
        base.y,
        (base.w as f32 * zoom).round().max(1.) as i32,
        (base.h as f32 * zoom).round().max(1.) as i32,
    );
    let opt = WindowOptions {
        display_id: native::monitor_at(Pt::new(base.x, base.y)).map(|(_, id)| id),
        show: false,
        focus: false,
        titlebar: None,
        is_minimizable: false,
        is_resizable: false,
        ..Default::default()
    };
    cx.spawn(async move |cx| {
        if !run.active(owner) {
            return Ok(());
        }
        let (handle, hwnd) = cx.update(|cx| -> Result<_, String> {
            let hwnd = Cell::new(std::ptr::null_mut());
            let (handle, _) = gpui_kit::open_window(opt, cx, |w, c| {
                hwnd.set(native::hwnd(w));
                let focus = c.focus_handle();
                w.focus(&focus, c);
                c.new(|_| Pin {
                    tiles,
                    rect,
                    base,
                    origin: (f64::from(base.x), f64::from(base.y)),
                    zoom: f64::from(zoom),
                    minimum_zoom: f64::from(zoom).min(0.2),
                    drag: None,
                    focus,
                })
            })
            .map_err(|e| e.to_string())?;
            run.views.borrow_mut().push(handle);
            Ok((handle, hwnd.get()))
        })?;
        // SetWindowPos and activation send window messages synchronously.
        let opened = if run.active(owner) {
            native::popup(hwnd, rect, false)
        } else {
            Err("截图任务已取消".into())
        };
        let result = opened.and_then(|()| {
            handle
                .update(cx, |_, w, cx| w.bounds_changed(cx))
                .map_err(|e| e.to_string())?;
            cx.update(|cx| {
                run.ticket.commit_if_active(|| {
                    if !run.active(owner) {
                        return Err("截图任务已取消".into());
                    }
                    // A successfully pinned window outlives its originating capture.
                    run.views.borrow_mut().retain(|pending| *pending != handle);
                    run.complete(outcome, base, cx);
                    Ok(())
                })
            })
        });
        if result.is_err() {
            run.views.borrow_mut().retain(|pending| *pending != handle);
            let _ = handle.update(cx, |_, w, _| w.remove_window());
        }
        result
    })
}
pub enum Recognition {
    Lines(Vec<media::OcrLine>),
    Code(String),
}
pub fn recognize(
    raw: &RgbaImage,
    mode: &str,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Recognition, String> {
    if mode == "二维码" {
        media::decode_qr(raw, cancel)?
            .map(Recognition::Code)
            .ok_or_else(|| "未识别到二维码，请调整选区后重试".into())
    } else {
        media::ocr(raw, cancel).map(Recognition::Lines)
    }
}
struct Reading {
    raw: RgbaImage,
    image: Arc<RenderImage>,
    data: Recognition,
    selected: Option<usize>,
}
impl Reading {
    fn select(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Recognition::Lines(lines) = &self.data else {
            return;
        };
        let Some(row) = lines.get(index) else { return };
        let mut im = self.raw.clone();
        let (x, y) = (row.left as i32, row.top as i32);
        if let Some(r) = Area::new(x, y, row.width as i32, row.height as i32).intersect(Area::new(
            0,
            0,
            im.width() as i32,
            im.height() as i32,
        )) {
            for y in r.y..r.bottom() {
                for x in r.x..r.right() {
                    let p = im.get_pixel_mut(x as u32, y as u32);
                    if x == r.x || x + 1 == r.right() || y == r.y || y + 1 == r.bottom() {
                        *p = image::Rgba([24, 120, 230, 255]);
                    } else {
                        p[2] = p[2].saturating_add(30);
                        p[0] = p[0].saturating_sub(25);
                    }
                }
            }
        }
        let old = std::mem::replace(&mut self.image, texture(im));
        let _ = w.drop_image(old);
        self.selected = Some(index);
        cx.notify();
    }
}
impl Render for Reading {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut right = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .text_color(cx.theme().foreground);
        match &self.data {
            Recognition::Lines(rows) => {
                let text = rows
                    .iter()
                    .map(|l| l.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                right = right.child(
                    Button::new("copy-all")
                        .label("复制全部文字")
                        .disabled(rows.is_empty())
                        .on_click(move |_, _, c| {
                            c.write_to_clipboard(ClipboardItem::new_string(text.clone()))
                        }),
                );
                let mut list = div()
                    .id("ocr-lines")
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap_1();
                if rows.is_empty() {
                    list = list.child("选区内没有识别到文字");
                }
                for (i, row) in rows.iter().enumerate() {
                    let text = row.text.clone();
                    let copy = text.clone();
                    let body = div()
                        .id(("line", i))
                        .flex_1()
                        .p_2()
                        .rounded_md()
                        .cursor_pointer()
                        .when(self.selected == Some(i), |d| d.bg(cx.theme().secondary))
                        .child(text)
                        .on_click(cx.listener(move |v, _, w, c| v.select(i, w, c)));
                    list =
                        list.child(div().flex().items_center().gap_1().child(body).child(
                            Button::new(("copy", i)).small().label("复制").on_click(
                                move |_, _, c| {
                                    c.write_to_clipboard(ClipboardItem::new_string(copy.clone()))
                                },
                            ),
                        ));
                }
                right = right.child(ScrollContainer::vertical(list));
            }
            Recognition::Code(code) => {
                right = right.child(ScrollContainer::vertical(
                    div().id("code").flex_1().min_h_0().child(code.clone()),
                ));
                let value = code.clone();
                let mut buttons = div().flex().gap_2().child(
                    Button::new("copy-code")
                        .primary()
                        .label("复制内容")
                        .on_click(move |_, _, c| {
                            c.write_to_clipboard(ClipboardItem::new_string(value.clone()))
                        }),
                );
                if let Ok(url) = url::Url::parse(code.trim())
                    && matches!(url.scheme(), "https" | "http")
                    && url.host().is_some()
                {
                    buttons = buttons.child(
                        Button::new("open-link")
                            .label("打开链接")
                            .on_click(move |_, _, c| c.open_url(url.as_ref())),
                    );
                }
                right = right.child(buttons);
            }
        }
        div()
            .size_full()
            .flex()
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .min_w_0()
                    .bg(cx.theme().secondary)
                    .child(
                        img(self.image.clone())
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    ),
            )
            .child(right)
    }
}
pub fn recognition(raw: RgbaImage, data: Recognition, cx: &mut App) -> Result<(), String> {
    let title = match data {
        Recognition::Code(_) => "二维码识别",
        _ => "文字识别",
    };
    lesportal_ui::open_window(
        title,
        WindowOptions {
            window_bounds: Some(WindowBounds::centered(size(px(800.), px(500.)), cx)),
            ..Default::default()
        },
        cx,
        |_, cx| {
            cx.new(|_| Reading {
                image: texture(raw.clone()),
                raw,
                data,
                selected: None,
            })
        },
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

struct LongView {
    image: Arc<RgbaImage>,
    tiles: Vec<(Area, Arc<RenderImage>)>,
    run: Rc<Run>,
    result: Area,
    copied: Rc<Cell<bool>>,
    scroll: Entity<ScrollHandle>,
    focus: FocusHandle,
    error: String,
    busy: bool,
}
fn dismiss_long(run: &Run, copied: bool, result: Area, cx: &mut App) {
    if copied
        && run
            .ticket
            .commit_if_active(|| {
                run.complete("long-copied", result, cx);
                Ok(())
            })
            .is_ok()
    {
        return;
    }
    run.finish(Ok(None), cx);
}

impl Render for LongView {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let r = self.result;
        let mut bar = div()
            .flex()
            .flex_shrink_0()
            .flex_wrap()
            .justify_center()
            .items_center()
            .gap(px(6.))
            .px(px(10.))
            .py(px(6.))
            .bg(rgb(0x2A2A36))
            .child(
                div()
                    .mr(px(8.))
                    .text_size(px(12.))
                    .text_color(rgb(0xAAAAAA))
                    .child(format!("{} × {}", r.w, r.h)),
            );
        let (hover, pressed) = if cx.theme().mode.is_dark() {
            (rgb(0x60687D), rgb(0x707A8F))
        } else {
            (rgb(0xC4D1D8), rgb(0xA8B6C0))
        };
        let style = ButtonCustomVariant::new(cx)
            .foreground(white())
            .hover(hover.into())
            .active(pressed.into());
        for label in ["复制", "保存", "钉图", "丢弃"] {
            let background = match label {
                "保存" => rgb(0x2E9E5B),
                "丢弃" => rgb(0x353544),
                _ => rgb(0x3A3A4A),
            };
            bar = bar.child(
                Button::new(label)
                    .small()
                    .custom(style)
                    .w(px(56.))
                    .h(px(32.))
                    .px_0()
                    .rounded(px(6.))
                    .bg(background)
                    .cursor_pointer()
                    .label(if label == "复制" && self.copied.get() {
                        "已复制"
                    } else {
                        label
                    })
                    .disabled(self.busy && label != "丢弃")
                    .on_click(cx.listener(move |v, _, w, c| {
                        if v.run.ended.get()
                            || (v.busy && label != "丢弃")
                            || v.run.ticket.cancelled.load(Ordering::Acquire)
                        {
                            return;
                        }
                        v.error.clear();
                        let out = (|| -> Result<(), String> {
                            match label {
                                "复制" => {
                                    native::copy_image(native::hwnd(w), &v.image, &v.run.ticket)?;
                                    v.copied.set(true);
                                    c.notify();
                                }
                                "保存" | "钉图" => {
                                    v.busy = true;
                                    let owner = w.window_handle();
                                    let task = if label == "钉图" {
                                        let height = native::monitor_at(Pt::new(r.x, r.y))
                                            .map_or(1200, |(m, _)| live::work_area(m).h);
                                        let zoom = (height as f32 * 0.8 / r.h as f32).min(1.);
                                        pin_at_zoom(
                                            v.tiles.clone(),
                                            r,
                                            zoom,
                                            v.run.clone(),
                                            owner,
                                            "long-pinned",
                                            c,
                                        )
                                    } else {
                                        let image = v.image.clone();
                                        v.run.save_image(
                                            w,
                                            native::SaveFormat::LongPng,
                                            r,
                                            c,
                                            move || Ok(image),
                                        )
                                    };
                                    c.spawn(async move |view, cx| {
                                        let result = task.await;
                                        let _ = view.update(cx, |v, c| {
                                            if !v.run.active(owner) {
                                                return;
                                            }
                                            v.busy = false;
                                            if let Err(e) = result {
                                                if label == "钉图" {
                                                    v.run.ticket.error("LONG_PIN_FAILED", &e);
                                                }
                                                v.error = e;
                                            }
                                            c.notify();
                                        });
                                    })
                                    .detach();
                                    c.notify();
                                }
                                _ => dismiss_long(&v.run, v.copied.get(), r, c),
                            }
                            Ok(())
                        })();
                        if let Err(e) = out {
                            if !v.run.ticket.cancelled.load(Ordering::Acquire) {
                                v.run.ticket.error("LONG_COPY_FAILED", &e);
                            }
                            v.error = e;
                            c.notify();
                        }
                    })),
            );
        }
        let scale = w.scale_factor();
        let canvas = div()
            .relative()
            .flex_shrink_0()
            .w(px(r.w as f32 / scale))
            .h(px(r.h as f32 / scale))
            .children(self.tiles.iter().map(|(tile, image)| {
                img(image.clone())
                    .absolute()
                    .left(px(tile.x as f32 / scale))
                    .top(px(tile.y as f32 / scale))
                    .w(px(tile.w as f32 / scale))
                    .h(px(tile.h as f32 / scale))
                    .object_fit(ObjectFit::Fill)
            }));
        let padded = div()
            .flex()
            .flex_shrink_0()
            .min_w_full()
            .min_h_full()
            .w(px(r.w as f32 / scale + 16.))
            .h(px(r.h as f32 / scale + 16.))
            .items_center()
            .justify_center()
            .child(canvas);
        let handle = self.scroll.read(cx);
        let viewport = div()
            .id("long-image-viewport")
            .size_full()
            .overflow_scroll()
            .track_scroll(handle)
            .child(padded);
        let viewport =
            ScrollContainer::tracked("long-image-y", Axis::Vertical, &self.scroll, viewport);
        let viewport =
            ScrollContainer::tracked("long-image-x", Axis::Horizontal, &self.scroll, viewport);
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(0x14141C))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|v, e: &KeyDownEvent, _, c| {
                if e.keystroke.key == "escape" {
                    dismiss_long(&v.run, v.copied.get(), v.result, c);
                    c.stop_propagation();
                }
            }))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .child(viewport)
                    .scrollbar(handle, ScrollbarAxis::Both),
            )
            .when(!self.error.is_empty(), |d| {
                d.child(
                    div()
                        .px_2()
                        .bg(rgb(0x2A2A36))
                        .text_color(white())
                        .child(self.error.clone()),
                )
            })
            .child(bar)
    }
}
pub fn long_preview(
    image: RgbaImage,
    anchor: Area,
    run: Rc<Run>,
    cx: &mut App,
) -> Result<(), String> {
    let result = Area::new(
        anchor.x,
        anchor.y,
        image.width() as i32,
        image.height() as i32,
    );
    let (monitor, display_id) =
        native::monitor_at(Pt::new(anchor.x, anchor.y)).ok_or("无法确定长图预览的显示器")?;
    let work = live::work_area(monitor);
    let scale = live::scale(monitor);
    let width = ((anchor.w as f32 / scale + 40.).clamp(420., 900.) * scale)
        .round()
        .clamp(1., work.w as f32) as i32;
    let height = ((work.h as f32 / scale * 0.7).clamp(420., 760.) * scale)
        .round()
        .clamp(1., work.h as f32) as i32;
    let x = anchor.x.clamp(work.x, work.right() - width);
    let y = anchor.y.clamp(work.y, work.bottom() - height);
    let bounds = Bounds::new(
        point(px(x as f32 / scale), px(y as f32 / scale)),
        size(px(width as f32 / scale), px(height as f32 / scale)),
    );
    let tiles = image_tiles(&image);
    let (win, _) = lesportal_ui::open_window(
        "长截图预览",
        WindowOptions {
            display_id: Some(display_id),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(
                px(360f32.min(work.w as f32 / scale)),
                px(280f32.min(work.h as f32 / scale)),
            )),
            ..Default::default()
        },
        cx,
        |w, c| {
            let close_run = run.clone();
            let copied = Rc::new(Cell::new(false));
            let close_copied = copied.clone();
            w.on_window_should_close(c, move |_, c| {
                dismiss_long(&close_run, close_copied.get(), result, c);
                false
            });
            let focus = c.focus_handle();
            w.focus(&focus, c);
            let scroll = c.new(|_| ScrollHandle::new());
            c.new(|_| LongView {
                image: Arc::new(image),
                tiles,
                result,
                copied,
                focus,
                scroll,
                run: run.clone(),
                error: String::new(),
                busy: false,
            })
        },
    )
    .map_err(|e| e.to_string())?;
    run.views.borrow_mut().push(win);
    Ok(())
}
