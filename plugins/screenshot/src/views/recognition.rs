use super::{Tiles, check_cancelled, image_tiles, live, native, result_bar};
use crate::{
    geometry::{Area, Pt},
    ipc::Ticket,
    media,
};
use gpui_kit::{
    component::{
        ActiveTheme,
        button::ButtonVariants,
        input::{Copy as CopySelection, InputState, TextareaState},
    },
    prelude::FluentBuilder,
    *,
};
use image::RgbaImage;
use lesportal_ui::design::Disableable;
use lesportal_ui::{ScrollContainer, design};
use std::sync::{Arc, atomic::AtomicBool};

pub struct RecognizedText {
    width: u32,
    height: u32,
    tiles: Tiles,
    rows: Vec<media::OcrLine>,
    all: String,
}

pub enum Recognition {
    Lines(RecognizedText),
    Code(String),
}

pub fn recognize(
    raw: Arc<RgbaImage>,
    mode: &str,
    cancel: &AtomicBool,
) -> Result<Option<Recognition>, String> {
    if mode == "二维码" {
        Ok(media::decode_qr(&raw, cancel)?.map(Recognition::Code))
    } else {
        let rows = media::ocr(&raw, cancel)?;
        let (width, height) = raw.dimensions();
        let tiles = image_tiles(raw, None, cancel)?;
        let all = rows
            .iter()
            .map(|r| r.text.as_str())
            .collect::<Vec<_>>()
            .join("\r\n");
        check_cancelled(cancel)?;
        Ok(Some(Recognition::Lines(RecognizedText {
            width,
            height,
            tiles,
            rows,
            all,
        })))
    }
}

fn close_on_escape(event: &KeyDownEvent, window: &mut Window, cx: &mut App) {
    if event.keystroke.key == "escape" && !event.is_held {
        cx.stop_propagation();
        window.remove_window();
    }
}

fn report_error(ticket: &Ticket, code: &'static str, result: Result<(), String>) -> Option<String> {
    result.err().map(|reason| {
        ticket.error(code, &reason);
        match code {
            "QR_OPEN_FAILED" => "无法打开链接，请检查默认浏览器".into(),
            _ => "复制失败，请重试".into(),
        }
    })
}

struct ResultScreen {
    monitor: Area,
    display: DisplayId,
    scale: f32,
    work: Area,
}
impl ResultScreen {
    fn for_selection(area: Area) -> Result<Self, String> {
        let center = Pt::new(area.x + area.w / 2, area.y + area.h / 2);
        let monitors = native::monitors();
        let monitor = monitors
            .iter()
            .find(|m| m.has(center))
            .or(monitors.first())
            .ok_or("无法确定结果窗口所在显示器")?;
        let (_, display) = native::monitor_at(Pt::new(
            monitor.x + monitor.w / 2,
            monitor.y + monitor.h / 2,
        ))
        .ok_or("无法定位识别结果窗口")?;
        Ok(Self {
            monitor: *monitor,
            display,
            scale: live::scale(*monitor),
            work: live::work_area(*monitor),
        })
    }

    fn window(&self, width: f32, height: f32, min_width: f32, min_height: f32) -> WindowOptions {
        let max_w = self.work.w as f32 / self.scale;
        let max_h = self.work.h as f32 / self.scale;
        let w = width.clamp(min_width.min(max_w), max_w);
        let h = height.clamp(min_height.min(max_h), max_h);
        let x = (self.monitor.x as f32 + (self.monitor.w as f32 - w * self.scale) * 0.5).clamp(
            self.work.x as f32,
            (self.work.right() as f32 - w * self.scale).max(self.work.x as f32),
        );
        let y = (self.monitor.y as f32 + (self.monitor.h as f32 - h * self.scale) * 0.5).clamp(
            self.work.y as f32,
            (self.work.bottom() as f32 - h * self.scale).max(self.work.y as f32),
        );
        WindowOptions {
            display_id: Some(self.display),
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(x / self.scale), px(y / self.scale)),
                size(px(w), px(h)),
            ))),
            window_min_size: Some(size(px(min_width.min(max_w)), px(min_height.min(max_h)))),
            ..Default::default()
        }
    }
}

struct TextRow {
    bounds: Option<Area>,
    field: Entity<InputState>,
}

fn ocr_column_width() -> f32 {
    480. + f32::from(design::SCROLL_GUTTER.pixels())
}

struct OcrView {
    ticket: Ticket,
    tiles: Vec<(Area, Arc<RenderImage>)>,
    width: u32,
    height: u32,
    rows: Vec<TextRow>,
    all: String,
    list_width: Pixels,
    image_scroll: Entity<ScrollHandle>,
    text_scroll: Entity<ScrollHandle>,
    hover: Option<usize>,
    focus: FocusHandle,
    error: Option<String>,
}

impl Render for OcrView {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scale = w.scale_factor();
        let image_w = px(self.width as f32 / scale);
        let image_h = px(self.height as f32 / scale);
        let picture = div()
            .relative()
            .flex_shrink_0()
            .w(image_w)
            .h(image_h)
            .children(self.tiles.iter().map(|(tile, texture)| {
                div()
                    .absolute()
                    .left(px(tile.x as f32 / scale))
                    .top(px(tile.y as f32 / scale))
                    .w(px(tile.w as f32 / scale))
                    .h(px(tile.h as f32 / scale))
                    .child(design::capture_image(
                        texture.clone(),
                        design::CapturePlacement::Tile,
                    ))
            }))
            .children(self.rows.iter().enumerate().filter_map(|(i, row)| {
                let b = row.bounds?;
                Some(
                    div()
                        .absolute()
                        .left(px(b.x as f32 / scale))
                        .top(px(b.y as f32 / scale))
                        .w(px((b.w as f32 / scale).max(2.)))
                        .h(px((b.h as f32 / scale).max(2.)))
                        .bg(design::media::recognition_mask(self.hover == Some(i))),
                )
            }));
        let image_panel = div()
            .w(image_w)
            .h(image_h)
            .min_w_full()
            .min_h_full()
            .flex()
            .items_center()
            .justify_center()
            .child(picture);
        let mut lines = div()
            .w(self.list_width)
            .min_w_full()
            .flex()
            .flex_col()
            .p(design::LIST_INSET);
        for (i, row) in self.rows.iter().enumerate() {
            lines = lines.child(
                design::readonly_line_row(
                    ("ocr-line", i),
                    &row.field,
                    "识别文字",
                    self.hover == Some(i),
                    w,
                    cx,
                )
                .capture_action(cx.listener(move |v, _: &CopySelection, w, cx| {
                    let selection = v.rows[i].field.read(cx).selected_value();
                    if !selection.is_empty() {
                        cx.stop_propagation();
                        v.error = report_error(
                            &v.ticket,
                            "OCR_COPY_FAILED",
                            native::copy_text(w, &selection),
                        );
                        cx.notify();
                    }
                }))
                .on_hover(cx.listener(move |v, inside: &bool, _, cx| {
                    if *inside {
                        v.hover = Some(i);
                    } else if v.hover == Some(i) {
                        v.hover = None;
                    }
                    cx.notify();
                })),
            );
        }
        if self.rows.is_empty() {
            lines =
                lines.child(
                    design::empty("未识别到文字").content(design::empty_content().child(
                        design::muted("可查看左侧原图，或重新框选更清晰的文字区域。", 1., cx),
                    )),
                );
        }
        let mut info = format!("文字识别 · {} 行", self.rows.len());
        if !self.all.is_empty() {
            info.push_str(" · 选中文字后按 Ctrl+C 复制");
        }
        let actions = design::actions().child(
            design::tool_button("ocr-copy-all")
                .primary()
                .label("复制全部")
                .accessibility_label(format!("复制全部 {} 行识别文字", self.rows.len()))
                .tab_stop(!self.all.is_empty())
                .disabled(self.all.is_empty())
                .px(design::ROW_PADDING_X)
                .on_click(cx.listener(|v, _, w, cx| {
                    if !v.all.is_empty() {
                        v.error = report_error(
                            &v.ticket,
                            "OCR_COPY_FAILED",
                            native::copy_text(w, &v.all),
                        );
                        cx.notify();
                    }
                })),
        );
        let column_width = ocr_column_width().min(f32::from(w.viewport_size().width) * 0.75);
        let right = div()
            .w(px(column_width))
            .max_w_full()
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .child(div().flex_1().min_h_0().child(ScrollContainer::two_axis(
                "ocr-text",
                &self.text_scroll,
                lines,
                cx,
            )))
            .when_some(self.error.clone(), |d, e| {
                d.child(design::error(e, 1., cx).px(design::LIST_INSET))
            });
        let panels = div()
            .flex()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .h_full()
                    .flex_1()
                    .min_w_0()
                    .child(ScrollContainer::two_axis(
                        "ocr-image",
                        &self.image_scroll,
                        image_panel,
                        cx,
                    )),
            )
            .child(
                div()
                    .h_full()
                    .w(lesportal_ui::design::HAIRLINE)
                    .flex_shrink_0()
                    .bg(cx.theme().border),
            )
            .child(right);
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .capture_key_down(close_on_escape)
            .text_color(cx.theme().foreground)
            .child(result_bar(
                info,
                actions,
                "关闭文字识别",
                |_, w, _| w.remove_window(),
                w,
                cx,
            ))
            .child(panels)
    }
}

async fn open_ocr(
    result: RecognizedText,
    screen: ResultScreen,
    ticket: Ticket,
    cx: &mut AsyncApp,
) -> Result<AnyWindowHandle, String> {
    let RecognizedText {
        width,
        height,
        tiles,
        rows,
        all,
    } = result;
    // Each pane has its own tracks. Keep the image and its OCR masks at 1:1.
    let gutter = f32::from(design::SCROLL_GUTTER.pixels());
    let frame = f32::from(design::LIST_INSET * 2. + design::HAIRLINE.pixels());
    let default_w = (width as f32 / screen.scale + gutter + frame + ocr_column_width())
        .min(screen.work.w as f32 / screen.scale * 0.95);
    let default_h = (height as f32 / screen.scale + gutter + 56.)
        .min(screen.work.h as f32 / screen.scale * 0.92);
    let opts = screen.window(default_w, default_h, 640., 320.);
    let build = move |w: &mut Window, cx: &mut App| {
        let focus = cx.focus_handle();
        w.focus(&focus, cx);
        let mut list_width = px(0.);
        let rows = rows
            .into_iter()
            .map(|row| {
                let width_text = design::window_text_width(
                    &row.text,
                    design::TYPE_AUXILIARY,
                    w.text_system(),
                    cx,
                );
                list_width = list_width.max(
                    width_text
                        + (design::LIST_INSET.pixels() + design::ROW_PADDING_X.pixels()) * 2.
                        + px(6.),
                );
                let right = row.left.saturating_add(row.width).min(width);
                let bottom = row.top.saturating_add(row.height).min(height);
                let bounds = (right > row.left && bottom > row.top).then(|| {
                    Area::new(
                        row.left as i32,
                        row.top as i32,
                        (right - row.left) as i32,
                        (bottom - row.top) as i32,
                    )
                });
                let field = cx.new(|cx| InputState::new(w, cx).default_value(row.text));
                TextRow { bounds, field }
            })
            .collect();
        let image_scroll = cx.new(|_| ScrollHandle::new());
        let text_scroll = cx.new(|_| ScrollHandle::new());
        cx.new(|_| OcrView {
            ticket,
            tiles,
            width,
            height,
            rows,
            all,
            list_width,
            image_scroll,
            text_scroll,
            hover: None,
            focus,
            error: None,
        })
    };
    let (window, _) = cx
        .update(|cx| lesportal_ui::open_floating_window("文字识别", opts, cx, build))
        .await
        .map_err(|e| e.to_string())?;
    Ok(window)
}

fn web_link(text: &str) -> Option<url::Url> {
    let text = text.trim();
    let (scheme, rest) = text.split_once("://")?;
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        || rest.starts_with(['/', '\\', '?', '#'])
        || text.chars().any(char::is_control)
    {
        return None;
    }
    let url = url::Url::parse(text).ok()?;
    url.host()?;
    Some(url)
}

fn wrapped_height(
    text: &SharedString,
    window_width: f32,
    metrics: &WindowTextSystem,
    cx: &App,
) -> f32 {
    let width = window_width
        - f32::from(
            design::CARD_PADDING * 2.
                + design::SCROLL_GUTTER.pixels()
                + design::COMPACT_INSET.pixels(),
        );
    f32::from(design::wrapped_text_height(
        text,
        px(width.max(1.)),
        design::TYPE_AUXILIARY,
        metrics,
        cx,
    ))
}

struct QrView {
    ticket: Ticket,
    text: SharedString,
    field: Entity<TextareaState>,
    url: Option<url::Url>,
    opening: bool,
    open_error: Option<String>,
    copy_error: Option<String>,
    focus: FocusHandle,
}

impl Render for QrView {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let text_height = wrapped_height(
            &self.text,
            f32::from(w.viewport_size().width),
            w.text_system(),
            cx,
        ) + f32::from(design::COMPACT_INSET.pixels());
        let content = div().id("qr-content").size_full().child(
            design::readonly_textarea(&self.field)
                .h(px(text_height))
                .aria_label("二维码内容"),
        );
        let viewport = ScrollContainer::vertical(content);
        // Only show the actual destination in the drag area. Full decoded text,
        // including parameters, stays selectable in the read-only viewport.
        let target = self.url.as_ref().map_or_else(
            || format!("二维码 · {} 字符", self.text.chars().count()),
            |url| url.origin().ascii_serialization(),
        );
        let mut actions = design::actions();
        if let Some(url) = self.url.clone() {
            actions = actions.child(
                design::tool_button("qr-open")
                    .primary()
                    .label("打开链接")
                    .tab_stop(true)
                    .disabled(self.opening)
                    .px(design::ROW_PADDING_X)
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if v.opening {
                            return;
                        }
                        v.opening = true;
                        v.open_error = None;
                        cx.notify();
                        let url = url.clone();
                        let ticket = v.ticket.clone();
                        let task = cx.background_executor().spawn(async move {
                            report_error(&ticket, "QR_OPEN_FAILED", native::open_http_url(&url))
                        });
                        cx.spawn(async move |view, cx| {
                            let error = task.await;
                            let _ = view.update(cx, |v, cx| {
                                v.opening = false;
                                v.open_error = error;
                                cx.notify();
                            });
                        })
                        .detach();
                    })),
            );
        }
        actions = actions.child(
            design::tool_button("qr-copy")
                .when_else(self.url.is_some(), |b| b.outline(), |b| b.primary())
                .label("复制")
                .tab_stop(true)
                .px(design::ROW_PADDING_X)
                .on_click(cx.listener(|v, _, w, cx| {
                    v.copy_error =
                        report_error(&v.ticket, "QR_COPY_FAILED", native::copy_text(w, &v.text));
                    cx.notify();
                })),
        );
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .capture_key_down(close_on_escape)
            .capture_action(cx.listener(|v, _: &CopySelection, w, cx| {
                if v.field.focus_handle(cx).is_focused(w) {
                    let selection = v.field.read(cx).selected_value();
                    if !selection.is_empty() {
                        cx.stop_propagation();
                        v.copy_error = report_error(
                            &v.ticket,
                            "QR_COPY_FAILED",
                            native::copy_text(w, &selection),
                        );
                        cx.notify();
                    }
                }
            }))
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(result_bar(
                target,
                actions,
                "关闭二维码结果",
                |_, w, _| w.remove_window(),
                w,
                cx,
            ))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .px(design::CARD_PADDING)
                    .py(design::COMPACT_PADDING)
                    .child(viewport.with_scrollbar()),
            )
            .when_some(self.open_error.clone(), |d, e| {
                d.child(design::error(e, 1., cx).px(design::CARD_PADDING))
            })
            .when_some(self.copy_error.clone(), |d, e| {
                d.child(design::error(e, 1., cx).px(design::CARD_PADDING))
            })
    }
}

async fn open_qr(
    text: String,
    screen: ResultScreen,
    ticket: Ticket,
    cx: &mut AsyncApp,
) -> Result<AnyWindowHandle, String> {
    let url = web_link(&text);
    let text = SharedString::from(text);
    let width = 480f32.min(screen.work.w as f32 / screen.scale);
    let height = cx.update(|cx| {
        let metrics = WindowTextSystem::new(cx.text_system().clone());
        (wrapped_height(&text, width, &metrics, cx) + 80.).clamp(160., 480.)
    });
    let opts = screen.window(width, height, 380., 160.);
    let build = move |w: &mut Window, cx: &mut App| {
        let focus = cx.focus_handle();
        let field = cx.new(|cx| {
            TextareaState::new(w, cx)
                .soft_wrap(true)
                .default_value(text.clone())
        });
        field.update(cx, |state, cx| {
            state.set_readonly(true, cx);
            state.focus(w, cx);
            state.select_all(w, cx);
        });
        cx.new(|_| QrView {
            ticket,
            text,
            field,
            url,
            opening: false,
            open_error: None,
            copy_error: None,
            focus,
        })
    };
    let (window, _) = cx
        .update(|cx| lesportal_ui::open_floating_window("二维码", opts, cx, build))
        .await
        .map_err(|e| e.to_string())?;
    window
        .update(cx, |_, w, _| {
            let result = native::limit_window_height(w, 480);
            if result.is_err() {
                w.remove_window();
            }
            result
        })
        .map_err(|e| e.to_string())??;
    Ok(window)
}

pub async fn recognition(
    result: Recognition,
    selection: Area,
    ticket: Ticket,
    cx: &mut AsyncApp,
) -> Result<AnyWindowHandle, String> {
    check_cancelled(&ticket.cancelled)?;
    let screen = ResultScreen::for_selection(selection)?;
    match result {
        Recognition::Lines(lines) => open_ocr(lines, screen, ticket, cx).await,
        Recognition::Code(text) => open_qr(text, screen, ticket, cx).await,
    }
}
