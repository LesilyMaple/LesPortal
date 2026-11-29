use crate::{
    editor::{Run, texture},
    geometry::{Area, Pt},
    media, native,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    component::{
        ActiveTheme, Disableable, Sizable,
        button::{Button, ButtonVariants},
    },
    *,
};
use image::RgbaImage;
use lesportal_ui::ScrollContainer;
use std::{rc::Rc, sync::Arc};

struct Pin {
    tiles: Vec<(Area, Arc<RenderImage>)>,
    rect: Area,
    base: Area,
    zoom: f32,
    drag: Option<(Pt, Area)>,
    focus: FocusHandle,
}
impl Render for Pin {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scale = self.zoom / w.scale_factor();
        div()
            .id("pinned-image")
            .size_full()
            .track_focus(&self.focus)
            .cursor(CursorStyle::OpenHand)
            .on_key_down(cx.listener(|_, e: &KeyDownEvent, w, _| {
                if e.keystroke.key == "escape" {
                    w.remove_window();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, _, w, c| {
                    native::capture_mouse(native::hwnd(w));
                    v.drag = Some((native::cursor(), v.rect));
                    w.focus(&v.focus, c);
                }),
            )
            .on_mouse_move(cx.listener(|v, _, w, _| {
                if let Some((a, b)) = v.drag {
                    let p = native::cursor();
                    v.rect = Area::new(b.x + p.x - a.x, b.y + p.y - a.y, b.w, b.h);
                    native::position(native::hwnd(w), v.rect);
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
            .on_scroll(cx.listener(|v, e: &ScrollEvent, w, _| {
                let dy = f32::from(e.delta.pixel_delta(px(16.)).y);
                if dy == 0. {
                    return;
                }
                let z = (v.zoom * if dy > 0. { 1.1 } else { 1. / 1.1 }).clamp(0.001, 4.);
                let p = native::cursor();
                let ratio = z / v.zoom;
                v.rect = Area::new(
                    p.x - ((p.x - v.rect.x) as f32 * ratio).round() as i32,
                    p.y - ((p.y - v.rect.y) as f32 * ratio).round() as i32,
                    ((v.base.w as f32 * z) as i32).max(1),
                    ((v.base.h as f32 * z) as i32).max(1),
                );
                v.zoom = z;
                native::position(native::hwnd(w), v.rect);
            }))
            .relative()
            .children(self.tiles.iter().map(|(r, im)| {
                img(im.clone())
                    .absolute()
                    .left(px(r.x as f32 * scale))
                    .top(px(r.y as f32 * scale))
                    .w(px(r.w as f32 * scale))
                    .h(px(r.h as f32 * scale))
                    .object_fit(ObjectFit::Fill)
            }))
    }
}
pub fn pin(img: RgbaImage, rect: Area, cx: &mut App) -> Result<(), String> {
    pin_at_zoom(img, rect, 1., cx)
}
fn pin_at_zoom(img: RgbaImage, base: Area, zoom: f32, cx: &mut App) -> Result<(), String> {
    let rect = Area::new(
        base.x,
        base.y,
        (base.w as f32 * zoom).round().max(1.) as i32,
        (base.h as f32 * zoom).round().max(1.) as i32,
    );
    let mut tiles = Vec::new();
    for y in (0..img.height()).step_by(2048) {
        for x in (0..img.width()).step_by(2048) {
            let w = (img.width() - x).min(2048);
            let h = (img.height() - y).min(2048);
            let tile = image::imageops::crop_imm(&img, x, y, w, h).to_image();
            tiles.push((
                Area::new(x as i32, y as i32, w as i32, h as i32),
                texture(tile),
            ));
        }
    }

    let opt = WindowOptions {
        show: false,
        titlebar: None,
        is_minimizable: false,
        is_resizable: false,
        ..Default::default()
    };
    let (h, _) = gpui_kit::open_window(opt, cx, |w, c| {
        let f = c.focus_handle();
        w.focus(&f, c);
        c.new(|_| Pin {
            tiles,
            rect,
            base,
            zoom,
            drag: None,
            focus: f,
        })
    })
    .map_err(|e| e.to_string())?;
    h.update(cx, |_, w, _| {
        let opened = native::popup(native::hwnd(w), rect, true);
        if opened.is_err() {
            w.remove_window();
        }
        opened
    })
    .map_err(|e| e.to_string())?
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
    display: Vec<(Arc<RenderImage>, u32)>,
    run: Rc<Run>,
    anchor: Area,
    error: String,
    saving: bool,
}
impl Render for LongView {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let r = Area::new(
            self.anchor.x,
            self.anchor.y,
            self.image.width() as i32,
            self.image.height() as i32,
        );
        let mut bar = div()
            .flex()
            .items_center()
            .gap_1()
            .p_2()
            .child(format!("{} × {} px", r.w, r.h));
        for label in ["复制", "另存 PNG", "钉图", "丢弃"] {
            bar = bar.child(
                Button::new(label)
                    .small()
                    .label(label)
                    .disabled(self.saving && label != "丢弃")
                    .on_click(cx.listener(move |v, _, w, c| {
                        if v.run.ended.get()
                            || (v.saving && label != "丢弃")
                            || v.run
                                .ticket
                                .cancelled
                                .load(std::sync::atomic::Ordering::Acquire)
                        {
                            return;
                        }
                        let out = (|| -> Result<(), String> {
                            match label {
                                "复制" => {
                                    native::copy_image(native::hwnd(w), &v.image, &v.run.ticket)?;
                                    v.run.complete("long-copied", r, c);
                                }
                                "另存 PNG" => {
                                    v.saving = true;
                                    let image = v.image.clone();
                                    let owner = w.window_handle();
                                    let task = v.run.save_image(
                                        w,
                                        native::SaveFormat::LongPng,
                                        r,
                                        c,
                                        move || Ok(image),
                                    );
                                    c.spawn(async move |view, cx| {
                                        let result = task.await;
                                        let _ = view.update(cx, |v, c| {
                                            if !v.run.active(owner) {
                                                return;
                                            }
                                            v.saving = false;
                                            if let Err(e) = result {
                                                v.error = e;
                                            }
                                            c.notify();
                                        });
                                    })
                                    .detach();
                                    c.notify();
                                }
                                "钉图" => {
                                    let height = native::monitors()
                                        .into_iter()
                                        .find(|m| m.has(Pt::new(r.x, r.y)))
                                        .map_or(1200, |m| m.h);
                                    let zoom = (height as f32 * 0.8 / r.h as f32).min(1.);
                                    let image = v.image.as_ref().clone();
                                    v.run
                                        .ticket
                                        .commit_if_active(|| pin_at_zoom(image, r, zoom, c))?;
                                    v.run.complete("long-pinned", r, c);
                                }
                                _ => v.run.finish(Ok(None), c),
                            }
                            Ok(())
                        })();
                        if let Err(e) = out {
                            if !v
                                .run
                                .ticket
                                .cancelled
                                .load(std::sync::atomic::Ordering::Acquire)
                            {
                                v.run.ticket.error("LONG_ACTION_FAILED", &e);
                            }
                            v.error = e;
                            c.notify();
                        }
                    })),
            );
        }
        let width = f32::from(w.viewport_size().width).min(r.w as f32).max(1.);
        let mut list = div()
            .id("long-preview")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .items_center();
        for (tex, rows) in &self.display {
            list = list.child(
                img(tex.clone())
                    .flex_shrink_0()
                    .w(px(width))
                    .h(px(width * (*rows as f32) / (r.w as f32)))
                    .object_fit(ObjectFit::Fill),
            );
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(bar)
            .when(!self.error.is_empty(), |d| d.child(self.error.clone()))
            .child(ScrollContainer::vertical(list))
    }
}
pub fn long_preview(
    image: RgbaImage,
    anchor: Area,
    run: Rc<Run>,
    cx: &mut App,
) -> Result<(), String> {
    let mut display = Vec::new();
    for start in (0..image.height()).step_by(1024) {
        let n = (image.height() - start).min(1024);
        let part = image::imageops::crop_imm(&image, 0, start, image.width(), n).to_image();
        display.push((texture(part), n));
    }
    let (win, _) = lesportal_ui::open_window(
        "长截图预览",
        WindowOptions {
            window_bounds: Some(WindowBounds::centered(size(px(720.), px(600.)), cx)),
            ..Default::default()
        },
        cx,
        |w, c| {
            let r = run.clone();
            w.on_window_should_close(c, move |_, c| {
                r.finish(Ok(None), c);
                false
            });
            c.new(|_| LongView {
                image: Arc::new(image),
                display,
                anchor,
                run: run.clone(),
                error: String::new(),
                saving: false,
            })
        },
    )
    .map_err(|e| e.to_string())?;
    run.views.borrow_mut().push(win);
    Ok(())
}
