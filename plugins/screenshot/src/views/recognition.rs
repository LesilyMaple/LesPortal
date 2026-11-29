use super::{image_tiles, live, native};
use crate::{
    geometry::{Area, Pt},
    ipc::Ticket,
    media,
};
use gpui_kit::{
    component::{
        ActiveTheme, Sizable,
        button::Button,
        input::{Copy as CopySelection, Input, InputState, Textarea, TextareaState},
        scroll::{ScrollableElement, ScrollbarAxis},
    },
    prelude::FluentBuilder,
    *,
};
use image::RgbaImage;
use lesportal_ui::ScrollContainer;
use std::{
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};

pub enum Recognition {
    Lines(Vec<media::OcrLine>),
    Code(String),
}

pub fn recognize(
    raw: &RgbaImage,
    mode: &str,
    cancel: &AtomicBool,
) -> Result<Option<Recognition>, String> {
    if mode == "二维码" {
        Ok(media::decode_qr(raw, cancel)?.map(Recognition::Code))
    } else {
        Ok(Some(Recognition::Lines(media::ocr(raw, cancel)?)))
    }
}

fn close_on_escape(event: &KeyDownEvent, window: &mut Window, cx: &mut App) {
    if event.keystroke.key == "escape" {
        cx.stop_propagation();
        window.remove_window();
    }
}

fn report_error(ticket: &Ticket, code: &'static str, result: Result<(), String>) -> Option<String> {
    result.err().inspect(|reason| ticket.error(code, reason))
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

fn text_run(text: &str, cx: &App) -> TextRun {
    TextRun {
        len: text.len(),
        font: font(cx.theme().font_family.clone()),
        ..Default::default()
    }
}

fn two_axis_view(
    id: &'static str,
    scroll: &Entity<ScrollHandle>,
    body: impl IntoElement,
    cx: &App,
) -> Div {
    let handle = scroll.read(cx);
    let viewport = div()
        .id((id, 0usize))
        .size_full()
        .overflow_scroll()
        .track_scroll(handle)
        .child(body);
    let vertical = ScrollContainer::tracked((id, 1usize), Axis::Vertical, scroll, viewport);
    let horizontal = ScrollContainer::tracked((id, 2usize), Axis::Horizontal, scroll, vertical);
    div()
        .relative()
        .size_full()
        .overflow_hidden()
        .child(horizontal)
        .scrollbar(handle, ScrollbarAxis::Both)
}

struct TextRow {
    bounds: Option<Area>,
    field: Entity<InputState>,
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
                img(texture.clone())
                    .absolute()
                    .left(px(tile.x as f32 / scale))
                    .top(px(tile.y as f32 / scale))
                    .w(px(tile.w as f32 / scale))
                    .h(px(tile.h as f32 / scale))
                    .object_fit(ObjectFit::Fill)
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
                        .bg(if self.hover == Some(i) {
                            rgba(0x32CD3299)
                        } else {
                            rgba(0x32CD3240)
                        }),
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
            .px(px(6.))
            .pt(px(6.))
            .pb(px(2.));
        for (i, row) in self.rows.iter().enumerate() {
            lines = lines.child(
                div()
                    .id(("ocr-line", i))
                    .w_full()
                    .min_h(px(24.))
                    .flex_shrink_0()
                    .cursor_text()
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
                    .when(self.hover == Some(i), |v| v.bg(cx.theme().list_hover))
                    .on_hover(cx.listener(move |v, inside: &bool, _, cx| {
                        if *inside {
                            v.hover = Some(i);
                        } else if v.hover == Some(i) {
                            v.hover = None;
                        }
                        cx.notify();
                    }))
                    .child(
                        Input::new(&row.field)
                            .readonly(true)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .min_h(px(24.))
                            .max_h(px(24.))
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .w_full()
                            .px(px(6.))
                            .py(px(3.))
                            .aria_label("识别文字"),
                    ),
            );
        }
        let stat = format!("{} 行 · {}×{}", self.rows.len(), self.width, self.height);
        let footer = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .py(px(6.))
            .flex_shrink_0()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.))
                    .text_color(cx.theme().muted_foreground)
                    .child(stat),
            )
            .child(
                Button::new("ocr-copy-all")
                    .small()
                    .label("复制全部")
                    .h(px(32.))
                    .px(px(14.))
                    .rounded(px(6.))
                    .bg(rgb(0x2E9E5B))
                    .text_color(white())
                    .cursor_pointer()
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
        let column_width = 480f32.min(f32::from(w.viewport_size().width) * 0.75);
        let right = div()
            .w(px(column_width))
            .max_w_full()
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .child(div().flex_1().min_h_0().child(two_axis_view(
                "ocr-text",
                &self.text_scroll,
                lines,
                cx,
            )))
            .when_some(self.error.clone(), |d, e| d.child(div().px_2().child(e)))
            .child(footer);
        div()
            .size_full()
            .flex()
            .track_focus(&self.focus)
            .capture_key_down(close_on_escape)
            .text_color(cx.theme().foreground)
            .child(div().h_full().flex_1().min_w_0().child(two_axis_view(
                "ocr-image",
                &self.image_scroll,
                image_panel,
                cx,
            )))
            .child(
                div()
                    .h_full()
                    .w(px(1.))
                    .flex_shrink_0()
                    .bg(cx.theme().border),
            )
            .child(right)
    }
}

fn open_ocr(
    raw: RgbaImage,
    rows: Vec<media::OcrLine>,
    screen: ResultScreen,
    ticket: Ticket,
    cx: &mut App,
) -> Result<AnyWindowHandle, String> {
    let (width, height) = raw.dimensions();
    let default_w =
        (width as f32 / screen.scale + 497.).min(screen.work.w as f32 / screen.scale * 0.95);
    let default_h =
        (height as f32 / screen.scale + 56.).min(screen.work.h as f32 / screen.scale * 0.92);
    let opts = screen.window(default_w, default_h, 640., 320.);
    let tiles = image_tiles(&raw);
    drop(raw);
    let all = rows
        .iter()
        .map(|r| r.text.as_str())
        .collect::<Vec<_>>()
        .join("\r\n");
    let (window, _) = lesportal_ui::open_window("文字识别", opts, cx, |w, cx| {
        let focus = cx.focus_handle();
        w.focus(&focus, cx);
        let mut list_width = px(0.);
        let rows = rows
            .into_iter()
            .map(|row| {
                let width_text = w
                    .text_system()
                    .layout_line(&row.text, px(14.), &[text_run(&row.text, cx)], None)
                    .width;
                list_width = list_width.max(width_text + px(30.));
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
    })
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

fn wrapped_height(text: &SharedString, width: f32, metrics: &WindowTextSystem, cx: &App) -> f32 {
    let runs = [text_run(text, cx)];
    metrics
        .shape_text(text.clone(), px(14.), &runs, Some(px(width.max(1.))), None)
        .map(|lines| {
            lines
                .iter()
                .map(|line| 1 + line.wrap_boundaries().len())
                .sum::<usize>()
                .max(1) as f32
                * 21.
        })
        .unwrap_or(21.)
}

struct QrView {
    ticket: Ticket,
    text: SharedString,
    field: Entity<TextareaState>,
    url: Option<url::Url>,
    stat: String,
    copied: bool,
    copy_generation: u64,
    error: Option<String>,
    focus: FocusHandle,
    scroll: Entity<ScrollHandle>,
}

impl Render for QrView {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let text_height = wrapped_height(
            &self.text,
            f32::from(w.viewport_size().width) - 36.,
            w.text_system(),
            cx,
        ) + 4.;
        let content = div()
            .id("qr-content")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(self.scroll.read(cx))
            .child(
                Textarea::new(&self.field)
                    .readonly(true)
                    .appearance(false)
                    .bordered(false)
                    .w_full()
                    .h(px(text_height))
                    .p_0()
                    .text_size(px(14.))
                    .line_height(px(21.))
                    .aria_label("二维码内容"),
            );
        let viewport = ScrollContainer::tracked("qr-scroll", Axis::Vertical, &self.scroll, content);
        let mut footer = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(8.))
            .pt(px(10.))
            .flex_shrink_0()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.))
                    .text_color(cx.theme().muted_foreground)
                    .child(self.stat.clone()),
            );
        if let Some(url) = self.url.clone() {
            footer = footer.child(
                Button::new("qr-open")
                    .small()
                    .label("打开链接")
                    .h(px(32.))
                    .px(px(14.))
                    .rounded(px(6.))
                    .bg(rgb(0x2E9E5B))
                    .text_color(white())
                    .cursor_pointer()
                    .on_click(cx.listener(move |v, _, _, cx| {
                        let url = url.clone();
                        let ticket = v.ticket.clone();
                        let task = cx.background_executor().spawn(async move {
                            report_error(&ticket, "QR_OPEN_FAILED", native::open_http_url(&url))
                        });
                        cx.spawn(async move |view, cx| {
                            let error = task.await;
                            let _ = view.update(cx, |v, cx| {
                                v.error = error;
                                cx.notify();
                            });
                        })
                        .detach();
                    })),
            );
        }
        footer = footer.child(
            Button::new("qr-copy")
                .small()
                .outline()
                .label(if self.copied { "已复制" } else { "复制" })
                .h(px(32.))
                .px(px(14.))
                .rounded(px(6.))
                .cursor_pointer()
                .on_click(cx.listener(|v, _, w, cx| {
                    v.error =
                        report_error(&v.ticket, "QR_COPY_FAILED", native::copy_text(w, &v.text));
                    v.copied = v.error.is_none();
                    v.copy_generation = v.copy_generation.wrapping_add(1);
                    if v.copied {
                        let generation = v.copy_generation;
                        let delay = cx.background_executor().timer(Duration::from_millis(1200));
                        cx.spawn(async move |view, cx| {
                            delay.await;
                            let _ = view.update(cx, |v, cx| {
                                if v.copy_generation == generation {
                                    v.copied = false;
                                    cx.notify();
                                }
                            });
                        })
                        .detach();
                    }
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
                        v.error = report_error(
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
            .px(px(16.))
            .pt(px(10.))
            .pb(px(14.))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(viewport)
                    .vertical_scrollbar(self.scroll.read(cx)),
            )
            .when_some(self.error.clone(), |d, e| d.child(e))
            .child(footer)
    }
}

fn open_qr(
    text: String,
    screen: ResultScreen,
    ticket: Ticket,
    cx: &mut App,
) -> Result<AnyWindowHandle, String> {
    let url = web_link(&text);
    let stat = format!(
        "{} · {} 字符",
        if url.is_some() { "链接" } else { "文本" },
        text.encode_utf16().count()
    );
    let text = SharedString::from(text);
    let width = 480f32.min(screen.work.w as f32 / screen.scale);
    let metrics = WindowTextSystem::new(cx.text_system().clone());
    let height = (wrapped_height(&text, width - 36., &metrics, cx) + 112.).clamp(160., 480.);
    let opts = screen.window(width, height, 380., 160.);
    let (window, _) = lesportal_ui::open_window("二维码", opts, cx, |w, cx| {
        let focus = cx.focus_handle();
        let scroll = cx.new(|_| ScrollHandle::new());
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
            stat,
            copied: false,
            copy_generation: 0,
            error: None,
            focus,
            scroll,
        })
    })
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

pub fn recognition(
    raw: RgbaImage,
    result: Recognition,
    selection: Area,
    ticket: Ticket,
    cx: &mut App,
) -> Result<AnyWindowHandle, String> {
    let screen = ResultScreen::for_selection(selection)?;
    match result {
        Recognition::Lines(lines) => open_ocr(raw, lines, screen, ticket, cx),
        Recognition::Code(text) => open_qr(text, screen, ticket, cx),
    }
}
