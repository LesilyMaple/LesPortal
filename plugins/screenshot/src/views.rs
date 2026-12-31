mod pin_input;
mod pin_layout;

use crate::{
    editor::{Run, popup},
    geometry::{Area, Pt},
    live, native,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    component::{ActiveTheme, button::ButtonVariants},
    *,
};
use image::RgbaImage;
use lesportal_ui::design::Disableable;
use lesportal_ui::{ScrollContainer, design};
use pin_input::PinInput;
use pin_layout::Start;
use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

// All pin geometry and cursor anchors describe the image in physical desktop
// pixels. Keep the frame outside that grid, even for a one-pixel thumbnail.
fn framed(image: Area) -> Area {
    Area::new(image.x - 1, image.y - 1, image.w + 2, image.h + 2)
}

type Tiles = Vec<(Area, Arc<RenderImage>)>;

struct Pin {
    tiles: Tiles,
    rect: Area,
    base: Area,
    origin: (f64, f64),
    zoom: f64,
    minimum_zoom: f64,
    placement: u64,
    confirmed: (Area, f64),
    wheel_remainder: i32,
    input: Rc<PinInput>,
    work_areas: Vec<Area>,
    focus: FocusHandle,
}
impl Pin {
    fn zoom_steps(&mut self, delta: ScrollDelta) -> f64 {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SPI_GETWHEELSCROLLLINES, SystemParametersInfoW, WHEEL_DELTA,
        };

        // Fast reports a wheel detent in system lines (or pages). A pin has
        // no scroll viewport, so recover the native fraction before rounding.
        let detents = match delta {
            ScrollDelta::Lines(lines) => {
                if lines.y == 0. {
                    return 0.;
                }
                let mut count = 0u32;
                if unsafe {
                    SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, (&raw mut count).cast(), 0)
                } == 0
                    || count == 0
                    || count == u32::MAX
                {
                    return 0.;
                }
                lines.y / count as f32
            }
            ScrollDelta::Pages(pages) => pages.y,
            ScrollDelta::Pixels(pixels) => {
                // A touchpad pan is continuous. One 48-DIP vertical travel
                // corresponds to the usual three 16-DIP lines per notch.
                self.wheel_remainder = 0;
                if pixels.x.abs() > pixels.y.abs() {
                    return 0.;
                }
                return f64::from(f32::from(pixels.y)) / 48.;
            }
        };
        let unit = WHEEL_DELTA as i32;
        let ticks = (detents * unit as f32).round() as i32;
        let total = self.wheel_remainder.saturating_add(ticks);
        self.wheel_remainder = total % unit;
        f64::from(total / unit)
    }

    fn apply_input(&mut self, w: &Window, cx: &mut Context<Self>) {
        let layout_changed = self.input.take_layout_change();
        if layout_changed {
            let areas = pin_layout::work_areas();
            if !areas.is_empty() && areas != self.work_areas {
                self.input.reset();
                self.wheel_remainder = 0;
                self.work_areas = areas;
            }
        }
        if let Some(origin) = self.input.take_position() {
            self.origin = origin;
        } else if !layout_changed {
            return;
        }
        let before = self.rect;
        self.update_rect();
        if self.rect != before
            || (layout_changed && native::pin_bounds(native::hwnd(w)) != Some(framed(self.rect)))
        {
            self.reposition(w, cx);
        }
    }

    fn update_rect(&mut self) {
        self.rect = pin_layout::scaled(self.base, self.origin, self.zoom);
        if !self.input.dragging() {
            let target = pin_layout::reachable(self.rect, &self.work_areas);
            self.origin.0 += f64::from(target.x - self.rect.x);
            self.origin.1 += f64::from(target.y - self.rect.y);
            self.rect = target;
        }
    }

    fn reposition(&mut self, w: &Window, cx: &mut Context<Self>) {
        self.placement = self.placement.wrapping_add(1);
        let request = self.placement;
        let hwnd = native::hwnd(w);
        let rect = self.rect;
        cx.spawn_in(w, async move |view, cx| {
            // Rect equality cannot distinguish two trips to the same point.
            let current = view.update_in(cx, |v, w, _| {
                v.placement == request && native::hwnd(w) == hwnd
            });
            if !matches!(current, Ok(true)) {
                return;
            }
            // SetWindowPos synchronously reenters the Windows message loop.
            let result = native::position(hwnd, framed(rect));
            let _ = view.update_in(cx, |v, w, c| {
                if v.placement != request || native::hwnd(w) != hwnd {
                    return;
                }
                if let Err(actual) = result {
                    v.input.reset();
                    v.wheel_remainder = 0;
                    let (last, zoom) = v.confirmed;
                    v.rect = actual.map_or(last, |r| Area::new(r.x + 1, r.y + 1, r.w - 2, r.h - 2));
                    v.origin = (f64::from(v.rect.x), f64::from(v.rect.y));
                    if (v.rect.w, v.rect.h) == (last.w, last.h) {
                        v.zoom = zoom;
                    } else if (v.rect.w, v.rect.h) != (rect.w, rect.h) {
                        let scale_x = f64::from(v.rect.w) / f64::from(v.base.w);
                        let scale_y = f64::from(v.rect.h) / f64::from(v.base.h);
                        v.zoom = scale_x.min(scale_y).clamp(v.minimum_zoom, 5.);
                    }
                    c.notify();
                }
                v.confirmed = (v.rect, v.zoom);
            });
        })
        .detach();
    }
}
impl Render for Pin {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dpi = w.scale_factor();
        // Round shared edges once on the device grid. Rounding a tile's width
        // independently can introduce a seam on fractional zoom levels.
        let edge = |pos: i32, displayed: i32, original: i32| {
            let pixel =
                (f64::from(pos) * f64::from(displayed) / f64::from(original)).round_ties_even();
            px((1. + pixel as f32) / dpi)
        };
        let x = |p| edge(p, self.rect.w, self.base.w);
        let y = |p| edge(p, self.rect.h, self.base.h);
        div()
            .id("pinned-image")
            .size_full()
            .bg(design::media::CANVAS_BACKGROUND)
            .overflow_hidden()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|_, e: &KeyDownEvent, w, _| {
                if e.keystroke.key == "escape" && !e.is_held {
                    w.remove_window();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, _, w, c| {
                    v.apply_input(w, c);
                    v.wheel_remainder = 0;
                    v.input.begin(native::hwnd(w), v.origin);
                    w.focus(&v.focus, c);
                }),
            )
            .on_scroll(cx.listener(|v, e: &ScrollEvent, w, c| {
                // Keep the drag's physical start and image origin paired.
                // Do not defer wheel input for the first frame after release.
                if v.input.dragging() {
                    return;
                }
                v.apply_input(w, c);
                let steps = v.zoom_steps(e.delta);
                if !steps.is_finite() || steps == 0. {
                    return;
                }
                let z = (v.zoom * 1.2_f64.powf(steps)).clamp(v.minimum_zoom, 5.);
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
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .border(design::HAIRLINE.pixels())
                    .border_color(design::media::pinned_border()),
            )
            .children(self.tiles.iter().filter_map(|(r, im)| {
                let (left, top) = (x(r.x), y(r.y));
                let (width, height) = (x(r.right()) - left, y(r.bottom()) - top);
                if width <= px(0.) || height <= px(0.) {
                    return None;
                }
                Some(
                    div()
                        .absolute()
                        .left(left)
                        .top(top)
                        .w(width)
                        .h(height)
                        .child(design::capture_image(
                            im.clone(),
                            design::CapturePlacement::Tile,
                        )),
                )
            }))
    }
}
pub fn pin(
    source: impl FnOnce() -> Result<(Arc<RgbaImage>, Pt), String> + Send + 'static,
    rect: Area,
    run: Rc<Run>,
    owner: AnyWindowHandle,
    cx: &App,
) -> Task<Result<(), String>> {
    let cancelled = run.ticket.cancelled.clone();
    let prepared = cx.background_executor().spawn(async move {
        check_cancelled(&cancelled)?;
        let (image, origin) = source()?;
        let region = Area::new(origin.x, origin.y, rect.w, rect.h);
        image_tiles(image, Some(region), &cancelled)
    });
    open_pin(
        prepared,
        rect,
        Start::Original,
        run,
        owner,
        |run, area, cx| run.complete("pinned", area, cx),
        cx,
    )
}
pub(crate) fn check_cancelled(cancelled: &AtomicBool) -> Result<(), String> {
    if cancelled.load(Ordering::Acquire) {
        return Err("截图任务已取消".into());
    }
    Ok(())
}

fn image_tiles(
    img: Arc<RgbaImage>,
    region: Option<Area>,
    cancelled: &AtomicBool,
) -> Result<Tiles, String> {
    const SIDE: u32 = 2048;
    check_cancelled(cancelled)?;
    let region = region.unwrap_or_else(|| Area::new(0, 0, img.width() as i32, img.height() as i32));
    let (width, height) = (region.w as u32, region.h as u32);
    if region.x < 0
        || region.y < 0
        || region.w <= 0
        || region.h <= 0
        || region.x as u32 + width > img.width()
        || region.y as u32 + height > img.height()
    {
        return Err("图片尺寸无效".into());
    }
    // A single, unshared crop can become its own texture. Long previews
    // still need their unmodified RGBA image for copy and save.
    let img = if width <= SIDE && height <= SIDE && img.dimensions() == (width, height) {
        match Arc::try_unwrap(img) {
            Ok(image) => {
                let area = Area::new(0, 0, width as i32, height as i32);
                let texture = design::capture_texture(image);
                check_cancelled(cancelled)?;
                return Ok(vec![(area, texture)]);
            }
            Err(shared) => shared,
        }
    } else {
        img
    };
    let mut tiles = Vec::new();
    let stride = img.width() as usize * 4;
    let offset = region.y as usize * stride + region.x as usize * 4;
    for y in (0..height).step_by(SIDE as usize) {
        for x in (0..width).step_by(SIDE as usize) {
            check_cancelled(cancelled)?;
            let w = (width - x).min(SIDE);
            let h = (height - y).min(SIDE);
            let bytes = w as usize * 4;
            let mut data = Vec::new();
            data.try_reserve_exact(bytes * h as usize)
                .map_err(|_| "图片切块内存不足")?;
            let first = offset + y as usize * stride + x as usize * 4;
            if bytes == stride {
                data.extend_from_slice(&img.as_raw()[first..first + bytes * h as usize]);
            } else {
                for row in 0..h as usize {
                    let start = first + row * stride;
                    data.extend_from_slice(&img.as_raw()[start..start + bytes]);
                }
            }
            let tile = RgbaImage::from_raw(w, h, data).ok_or("图片切块尺寸无效")?;
            check_cancelled(cancelled)?;
            tiles.push((
                Area::new(x as i32, y as i32, w as i32, h as i32),
                design::capture_texture(tile),
            ));
        }
    }
    check_cancelled(cancelled)?;
    Ok(tiles)
}

fn open_pin(
    prepared: impl Future<Output = Result<Tiles, String>> + 'static,
    base: Area,
    start: Start,
    run: Rc<Run>,
    owner: AnyWindowHandle,
    on_pinned: impl FnOnce(&Run, Area, &mut App) + 'static,
    cx: &App,
) -> Task<Result<(), String>> {
    cx.spawn(async move |cx| {
        let tiles = prepared.await;
        if !run.owns_window(owner) {
            return Ok(());
        }
        let tiles = tiles?;
        let work_areas = pin_layout::work_areas();
        let (rect, zoom) = start.place(base, &work_areas)?;
        let bounds = framed(rect);
        let opt = popup::options(bounds);
        let (input, updates) = PinInput::new();
        let window_input = input.clone();
        let opening = cx.update(|cx| {
            gpui_kit::open_window(opt, cx, move |w, c| {
                let focus = c.focus_handle();
                w.focus(&focus, c);
                c.new(|c| {
                    c.spawn_in(w, async move |view, cx| {
                        while updates.recv().await.is_ok() {
                            if view
                                .update_in(cx, |v: &mut Pin, w, c| v.apply_input(w, c))
                                .is_err()
                            {
                                break;
                            }
                        }
                    })
                    .detach();
                    Pin {
                        tiles,
                        rect,
                        base,
                        work_areas,
                        origin: (f64::from(rect.x), f64::from(rect.y)),
                        zoom,
                        minimum_zoom: zoom.min(0.2),
                        placement: 0,
                        confirmed: (rect, zoom),
                        wheel_remainder: 0,
                        input: window_input,
                        focus,
                    }
                })
            })
        });
        let (handle, _) = opening.await.map_err(|e| e.to_string())?;
        let result = async {
            if !run.owns_window(owner) {
                return Err("截图任务已取消".into());
            }
            run.views.borrow_mut().push(handle);
            let hwnd = handle
                .update(cx, |_, w, _| native::hwnd(w))
                .map_err(|e| e.to_string())?;
            input.attach(hwnd)?;
            popup::reveal(&run, &[(handle, hwnd, bounds)], None, cx).await?;
            if handle.update(cx, |_, w, _| native::hwnd(w)).ok() != Some(hwnd)
                || native::pin_bounds(hwnd).is_none()
            {
                return Err("钉图窗口已关闭".into());
            }
            cx.update(|cx| {
                run.ticket.commit_if_active(|| {
                    if !run.owns_window(owner) {
                        return Err("截图任务已取消".into());
                    }
                    // A successfully pinned window outlives its originating capture.
                    run.views.borrow_mut().retain(|pending| *pending != handle);
                    on_pinned(&run, base, cx);
                    Ok(())
                })
            })
        }
        .await;
        if result.is_err() {
            run.views.borrow_mut().retain(|pending| *pending != handle);
            let _ = handle.update(cx, |_, w, _| {
                native::hide(native::hwnd(w));
                w.remove_window();
            });
        }
        result
    })
}
mod recognition;
pub use recognition::{recognition, recognize};

/// Keep native drag hit testing on metadata, outside the tools and selectable result.
pub(crate) fn result_bar<T: 'static>(
    info: String,
    actions: Div,
    close_label: &'static str,
    close: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
    w: &Window,
    cx: &mut Context<T>,
) -> Div {
    let label = design::emphasized_auxiliary(div().min_w_0().w_full(), 1.)
        .id("result-info")
        .truncate()
        .child(info.clone())
        .tooltip(move |w, cx| design::tooltip(info.clone(), w, cx));
    let drag = div()
        .flex_1()
        .min_w_0()
        .child(lesportal_ui::floating_header(label, w, cx));
    let close = design::icon_button("close-result")
        .icon(lesportal_ui::kit_icon(gpui_kit::assets::IconName::Close))
        .accessibility_label(close_label)
        .tooltip(format!("{close_label}  Esc"))
        .tab_stop(true)
        .on_click(cx.listener(move |view, _, w, cx| close(view, w, cx)));
    let row = design::inline_row().w_full().child(drag);
    let bar = design::compact_field()
        .flex_none()
        .px(design::LIST_INSET)
        .text_color(cx.theme().foreground);
    if w.viewport_size().width < px(320.) {
        bar.child(row.child(close)).child(actions.justify_end())
    } else {
        bar.child(row.child(actions.flex_none()).child(close))
    }
}

struct LongView {
    image: Arc<RgbaImage>,
    tiles: Tiles,
    run: Rc<Run>,
    result: Area,
    copied: Rc<Cell<bool>>,
    scroll: Entity<ScrollHandle>,
    focus: FocusHandle,
    error: String,
    busy: bool,
    slow_action: Option<&'static str>,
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
        let mut actions = design::filters();
        for (label, tip) in [
            ("复制", "复制整张长截图，可继续保存或钉图"),
            ("保存", "将完整长截图另存为 PNG"),
            ("钉图", "将整张长截图固定在桌面"),
        ] {
            let caption = match label {
                "复制" if self.slow_action == Some(label) => "复制中",
                "保存" if self.slow_action == Some(label) => "处理中",
                "钉图" if self.slow_action == Some(label) => "钉图中",
                _ => label,
            };
            actions = actions.child(
                design::tool_button(label)
                    .map(|button| match label {
                        "保存" => button.primary(),
                        _ => button.secondary(),
                    })
                    .w(px(56.))
                    .px_0()
                    .label(caption)
                    .tooltip(tip)
                    .tab_stop(true)
                    .disabled(self.busy)
                    .on_click(cx.listener(move |v, _, w, c| {
                        if v.run.ended.get()
                            || v.busy
                            || v.run.ticket.cancelled.load(Ordering::Acquire)
                        {
                            return;
                        }
                        v.error.clear();
                        v.busy = true;
                        let owner = w.window_handle();
                        let task = if label == "复制" {
                            let copied = v.copied.clone();
                            let image = v.image.clone();
                            v.run
                                .copy_image(w, move || Ok(image), c, move |_, _| copied.set(true))
                        } else if label == "钉图" {
                            open_pin(
                                std::future::ready(Ok(v.tiles.clone())),
                                r,
                                Start::Long {
                                    preview: native::pin_bounds(native::hwnd(w)),
                                },
                                v.run.clone(),
                                owner,
                                |run, area, cx| run.complete("long-pinned", area, cx),
                                c,
                            )
                        } else {
                            let image = v.image.clone();
                            v.run
                                .save_image(w, native::SaveFormat::LongPng, r, c, move || Ok(image))
                        };
                        // Keep each delayed label tied to this exact operation.
                        // Dropping the timer also covers cancellation and quick retries.
                        let delay = design::feedback_delay(c);
                        let timer = c.spawn(async move |view, cx| {
                            delay.await;
                            let _ = view.update(cx, |v, cx| {
                                if v.busy && v.run.owns_window(owner) {
                                    v.slow_action = Some(label);
                                    cx.notify();
                                }
                            });
                        });
                        c.spawn(async move |view, cx| {
                            let result = task.await;
                            drop(timer);
                            let _ = view.update(cx, |v, c| {
                                if !v.run.owns_window(owner) {
                                    return;
                                }
                                v.busy = false;
                                v.slow_action = None;
                                if let Err(e) = result {
                                    v.error = match label {
                                        "钉图" => {
                                            v.run.ticket.error("LONG_PIN_FAILED", &e);
                                            "钉图失败，请重试".into()
                                        }
                                        "复制" => {
                                            v.run.ticket.error("LONG_COPY_FAILED", &e);
                                            e
                                        }
                                        _ => e,
                                    };
                                }
                                c.notify();
                            });
                        })
                        .detach();
                        c.notify();
                    })),
            );
        }
        let bar = result_bar(
            format!("长截图 · {} × {} px", r.w, r.h),
            actions,
            "关闭预览，不另存文件",
            |v: &mut Self, _, cx| dismiss_long(&v.run, v.copied.get(), v.result, cx),
            w,
            cx,
        );
        let scale = w.scale_factor();
        let canvas = div()
            .relative()
            .flex_shrink_0()
            .w(px(r.w as f32 / scale))
            .h(px(r.h as f32 / scale))
            .children(self.tiles.iter().map(|(tile, image)| {
                div()
                    .absolute()
                    .left(px(tile.x as f32 / scale))
                    .top(px(tile.y as f32 / scale))
                    .w(px(tile.w as f32 / scale))
                    .h(px(tile.h as f32 / scale))
                    .child(design::capture_image(
                        image.clone(),
                        design::CapturePlacement::Tile,
                    ))
            }));
        // The two scroll tracks sit outside the image viewport. Center any
        // spare space without making the margins themselves scrollable.
        let centered = div()
            .flex()
            .flex_shrink_0()
            .min_w_full()
            .min_h_full()
            .w(px(r.w as f32 / scale))
            .h(px(r.h as f32 / scale))
            .items_center()
            .justify_center()
            .child(canvas);
        let viewport = ScrollContainer::two_axis("long-image", &self.scroll, centered, cx);
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(cx.theme().background)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|v, e: &KeyDownEvent, _, c| {
                if e.keystroke.key == "escape" && !e.is_held {
                    dismiss_long(&v.run, v.copied.get(), v.result, c);
                    c.stop_propagation();
                }
            }))
            .child(bar)
            .when(!self.error.is_empty(), |d| {
                d.child(
                    design::error(self.error.clone(), 1., cx)
                        .px(design::FIELD_GAP)
                        .bg(cx.theme().popover),
                )
            })
            .child(div().flex_1().min_h_0().min_w_0().child(viewport))
    }
}
pub async fn long_preview(
    image: RgbaImage,
    anchor: Area,
    run: Rc<Run>,
    cx: &mut AsyncApp,
) -> Result<(), String> {
    let image = Arc::new(image);
    let source = image.clone();
    let cancelled = run.ticket.cancelled.clone();
    let prepared = cx
        .background_executor()
        .spawn(async move { image_tiles(source, None, &cancelled) })
        .await;
    if run.ended.get() || run.ticket.cancelled.load(Ordering::Acquire) {
        cx.update(|cx| run.finish(Ok(None), cx));
        return Ok(());
    }
    let tiles = prepared?;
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
    let options = WindowOptions {
        display_id: Some(display_id),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(
            px(360f32.min(work.w as f32 / scale)),
            px(280f32.min(work.h as f32 / scale)),
        )),
        ..Default::default()
    };
    let owner = run.clone();
    let opening = cx.update(|cx| {
        lesportal_ui::open_floating_window("长截图预览", options, cx, move |w, c| {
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
                image,
                tiles,
                result,
                copied,
                focus,
                scroll,
                run,
                error: String::new(),
                busy: false,
                slow_action: None,
            })
        })
    });
    let (win, _) = opening.await.map_err(|e| e.to_string())?;
    cx.update(|cx| owner.attach_result(win, cx));
    Ok(())
}
