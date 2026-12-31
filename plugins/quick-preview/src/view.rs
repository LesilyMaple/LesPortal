//! The preview owns the decoding task for the current selection. No worker
//! touches the window, and a superseded selection cannot publish late results.
mod media;
mod pdf;
mod picture;
mod text;

use crate::content::{self, Content};
use crate::toolbar;
use gpui_kit::{
    assets::IconName,
    base::ElementExt,
    component::{
        button::ButtonVariants,
        input::{EditorState, InputEvent, InputState},
    },
    prelude::*,
    *,
};
use lesportal_ui::design::Disableable;
use lesportal_ui::{ScrollContainer, design};
use pdf::Document;
use picture::{PictureView, Raster};
use std::{path::PathBuf, sync::Arc};
use text::{PreparedText, SourceView};

fn shift_y(handle: &ScrollHandle, delta: Pixels) {
    let mut offset = handle.offset();
    offset.y = (offset.y + delta).clamp(-handle.max_offset().y, Pixels::ZERO);
    handle.set_offset(offset);
}
enum Body {
    Empty,
    Loading,
    Failed(&'static str),
    Media(Box<media::PlayerView>),
    Image(PictureView),
    Pdf(Document),
    Text(SourceView),
}

enum Decoded {
    Media(content::media::MediaFile),
    Image(Raster),
    Pdf(Raster),
    Text(PreparedText),
}

pub struct Preview {
    path: PathBuf,
    generation: u64,
    job: Option<Task<()>>,
    body: Body,
    pane_focus: FocusHandle,
    jump: Option<PageEntry>,
    area: Bounds<Pixels>,
}

struct PageEntry {
    field: Entity<InputState>,
    _blur: Subscription,
    _change: Subscription,
    pages: usize,
    invalid: bool,
}

impl PageEntry {
    fn number(&self, cx: &App) -> Option<usize> {
        self.field
            .read(cx)
            .value()
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=self.pages).contains(n))
    }
}

impl Preview {
    pub fn new(pane_focus: FocusHandle, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| this.release(cx)).detach();
        Self {
            path: PathBuf::new(),
            generation: 0,
            job: None,
            body: Body::Empty,
            pane_focus,
            jump: None,
            area: Bounds::default(),
        }
    }

    fn release(&mut self, cx: &mut App) {
        self.jump = None;
        self.generation = self.generation.wrapping_add(1);
        self.job = None;
        match std::mem::replace(&mut self.body, Body::Empty) {
            Body::Media(player) => player.release(cx),
            Body::Image(image) => image.raster.release(cx),
            Body::Pdf(doc) => doc.release(cx),
            Body::Text(text) => text.release(cx),
            _ => {}
        }
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.release(cx);
        self.path.clear();
        cx.notify();
    }

    pub fn load(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.path = path;
        self.decode(0, 0, window, cx);
    }

    fn decode(&mut self, page: usize, turns: u8, window: &mut Window, cx: &mut Context<Self>) {
        self.release(cx);
        self.body = Body::Loading;
        let generation = self.generation;
        let path = self.path.clone();
        let worker = cx.background_executor().spawn(async move {
            content::load(&path, page).map(|data| match data {
                Content::Media(input) => Decoded::Media(input),
                Content::Image(mut picture) => {
                    match turns {
                        1 => picture = picture.rotate(true),
                        2 => picture = picture.rotate(true).rotate(true),
                        3 => picture = picture.rotate(false),
                        _ => {}
                    }
                    Decoded::Image(Raster::prepare(picture))
                }
                Content::Pdf(page) => Decoded::Pdf(Raster::prepare(page)),
                Content::Text(text) => Decoded::Text(PreparedText::new(text)),
            })
        });
        self.job = Some(cx.spawn_in(window, async move |view, cx| {
            let result = worker.await;
            let _ = view.update_in(cx, |this, w, cx| {
                if generation != this.generation {
                    return;
                }
                this.body = match result {
                    Ok(Decoded::Media(input)) => {
                        Body::Media(Box::new(media::PlayerView::start(input, generation, w, cx)))
                    }
                    Ok(Decoded::Image(image)) => Body::Image(PictureView::new(image, turns, cx)),
                    Ok(Decoded::Pdf(page)) => Body::Pdf(Document::new(page)),
                    Ok(Decoded::Text(text)) => Body::Text(SourceView::new(text, w, cx)),
                    Err(code) => Body::Failed(match code {
                        "oversize" => "文件超过预览限制，可用关联应用打开。",
                        "pdf" => "无法预览此 PDF，文件可能受保护或已损坏。",
                        "office_locked" => "文档已加密或受保护，请在办公应用中打开。",
                        "office" => "无法读取文档内容，文件可能已损坏或格式不受支持。",
                        "archive" => "无法读取压缩包清单，文件可能不完整或格式不受支持。",
                        "archive-encrypted" => "文件名已加密，请用压缩软件打开。",
                        "archive-volume" => "暂不支持分卷压缩包，请用压缩软件打开。",
                        "archive-limit" => "清单过大或读取超时，请用压缩软件查看。",
                        "image" => "无法解码此图片，可用关联应用打开。",
                        "media" => "无法读取音视频，请检查文件是否完整且内容保存在本地。",
                        "text" => "无法读取文本，请检查文件编码。",
                        _ => "无法读取此文件，请检查文件位置及读取权限。",
                    }),
                };
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub fn image_generation(&self) -> Option<u64> {
        matches!(self.body, Body::Image(_)).then_some(self.generation)
    }

    pub fn image_tiles(&self) -> Option<(u32, u32, Vec<(u32, u32, Arc<RenderImage>)>)> {
        let Body::Image(view) = &self.body else {
            return None;
        };
        Some((
            view.raster.width,
            view.raster.height,
            view.raster.tiles.clone(),
        ))
    }

    pub fn source_focused(&self, w: &Window, cx: &App) -> bool {
        matches!(&self.body, Body::Text(view) if view.source_focused(w, cx))
    }

    pub fn editing(&self, w: &Window, cx: &App) -> bool {
        self.jump.is_some() || matches!(&self.body, Body::Text(view) if view.editing(w, cx))
    }

    pub fn status(&self) -> String {
        match &self.body {
            Body::Media(player) => player.status(),
            Body::Image(image) => image.status(self.area.size),
            Body::Pdf(pdf) => pdf.status(),
            Body::Text(text) => text.status(),
            Body::Loading => "正在读取…".into(),
            _ => String::new(),
        }
    }

    pub fn key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = &event.keystroke;
        // The first Escape can move focus out of search or the page field.
        // Consume its repeats before the pane treats them as a request to close.
        if event.is_held && key.key == "escape" {
            return true;
        }
        if self.jump.is_some() {
            if key.modifiers.modified() || !matches!(key.key.as_str(), "escape" | "enter") {
                return false;
            }
            if !event.is_held {
                self.finish_jump(key.key == "enter", window, cx);
            }
            return true;
        }
        if !key.modifiers.modified() && matches!(key.key.as_str(), "up" | "down") {
            ScrollContainer::cancel(window, cx);
            let delta = window.line_height() * if key.key == "up" { 3. } else { -3. };
            match &mut self.body {
                Body::Image(view) => view.shift(delta, self.area.size, cx),
                Body::Pdf(doc) => doc.shift(delta),
                Body::Text(view) => view.shift(delta, cx),
                _ => return false,
            }
            cx.notify();
            return true;
        }
        match &mut self.body {
            Body::Media(player) => player.key(event),
            Body::Image(_) => self.image_key(event, window, cx),
            Body::Pdf(_) => self.pdf_key(event, cx),
            Body::Text(_) => self.text_key(event, window, cx),
            _ => false,
        }
    }
}

impl Preview {
    fn page_number(
        &self,
        current: usize,
        pages: usize,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> Div {
        if let Some(entry) = &self.jump {
            return toolbar::page(&entry.field, entry.pages, label, entry.invalid, cx);
        }
        div().flex_none().child(
            design::tool_button("preview-page-number")
                .ghost()
                .label(format!("{} / {pages}", current + 1))
                .accessibility_label(label)
                .tooltip("点击输入序号，按 Enter 跳转")
                .tab_stop(true)
                .on_click(cx.listener(move |this, _, w, cx| {
                    let field = cx
                        .new(|cx| InputState::new(w, cx).default_value((current + 1).to_string()));
                    let handle = field.read(cx).focus_handle(cx);
                    let blur = cx.on_blur(&handle, w, |this, _, cx| {
                        this.jump = None;
                        cx.notify();
                    });
                    let change =
                        cx.subscribe_in(&field, w, |this, source, event: &InputEvent, _, cx| {
                            if matches!(event, InputEvent::Change)
                                && let Some(entry) = &mut this.jump
                                && &entry.field == source
                                && entry.invalid
                                && entry.number(cx).is_some()
                            {
                                entry.invalid = false;
                                cx.notify();
                            }
                        });
                    this.jump = Some(PageEntry {
                        field: field.clone(),
                        _blur: blur,
                        _change: change,
                        pages,
                        invalid: false,
                    });
                    cx.notify();
                    cx.on_next_frame(w, move |this, w, cx| {
                        if this.jump.as_ref().is_some_and(|entry| entry.field == field) {
                            field.update(cx, |state, cx| {
                                state.focus(w, cx);
                                state.select_all(w, cx);
                            });
                        }
                    });
                })),
        )
    }

    fn finish_jump(&mut self, submit: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = &mut self.jump else { return };
        let page = entry.number(cx);
        if submit && page.is_none() {
            entry.invalid = true;
            cx.notify();
            return;
        }
        self.jump = None;
        w.focus(&self.pane_focus, cx);
        cx.notify();
        if submit && let Some(number) = page {
            let index = number - 1;
            match &mut self.body {
                Body::Pdf(doc) => doc.goto(index, cx),
                Body::Text(view) if view.page != index => self.decode(index, 0, w, cx),
                _ => {}
            }
        }
    }

    // Pane observes this entity and lays out these controls beside its own
    // file actions. Listeners still target the active preview.
    pub fn toolbar(&self, cx: &mut Context<Self>) -> Option<Div> {
        match &self.body {
            Body::Image(_) => Some(self.image_tools(cx)),
            Body::Pdf(_) => Some(self.pdf_tools(cx)),
            Body::Text(_) => Some(self.text_tools(cx)),
            _ => None,
        }
    }
}

impl Render for Preview {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut player = None;
        let canvas = match &mut self.body {
            Body::Media(_) => {
                let (controls, content) = self.media_view(cx);
                player = Some(controls);
                content
            }
            Body::Image(_) => self.image_view(w, cx),
            Body::Pdf(_) => self.pdf_view(cx),
            Body::Text(_) => self.text_view(w, cx),
            Body::Empty => return div().into_any_element(),
            Body::Loading => {
                return div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(design::muted("正在读取文件…", 1., cx))
                    .into_any_element();
            }
            Body::Failed(message) => {
                return design::group()
                    .size_full()
                    .p(design::CARD_PADDING)
                    .items_center()
                    .justify_center()
                    .child(design::sized_icon(
                        lesportal_ui::kit_icon(IconName::FileQuestionMark),
                        design::HEADER_ICON_SIZE,
                    ))
                    .child(design::section_title("暂时无法预览", 1.))
                    .child(design::error(*message, 1., cx))
                    .child(
                        design::tool_button("preview-retry")
                            .outline()
                            .icon(lesportal_ui::kit_icon(IconName::RefreshCw))
                            .label("重试")
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.decode(0, 0, w, cx);
                            })),
                    )
                    .into_any_element();
            }
        };
        let old = self.area;
        let view = cx.weak_entity();
        let wheel_view = view.clone();
        let zoom = design::slider_wheel(w.modifiers().control, move |ticks, w, cx| {
            if ticks == 0. || !ticks.is_finite() {
                return;
            }
            let _ = wheel_view.update(cx, |this, cx| {
                let steps = ticks.clamp(-3., 3.);
                match &mut this.body {
                    Body::Image(view) => {
                        view.magnify(1.2_f32.powf(steps), this.area, w.mouse_position(), cx)
                    }
                    Body::Pdf(doc) => doc.zoom(1.2_f32.powf(steps)),
                    Body::Text(view) => view.zoom(1.1_f32.powf(steps)),
                    _ => return,
                }
                cx.notify();
            });
        });
        let area = div()
            .relative()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .child(zoom)
            .child(canvas)
            .on_prepaint(move |bounds, w, _| {
                if bounds != old {
                    w.on_next_frame(move |_, cx| {
                        let _ = view.update(cx, |this, cx| {
                            if bounds != this.area {
                                this.area = bounds;
                                cx.notify();
                            }
                        });
                    });
                }
            });
        // Measure the usable area inside the inset so pointer zoom and table
        // columns share the exact bounds of their rendered content.
        let surface = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .px(design::COMPACT_PADDING)
            .when(matches!(self.body, Body::Image(_) | Body::Pdf(_)), |s| {
                s.py(design::FIELD_GAP)
            })
            .when(matches!(self.body, Body::Text(_)), |s| {
                s.bg(lesportal_ui::ReadingSurface::Text.color(w, cx))
                    .py(design::FIELD_GAP)
            })
            .child(area);
        design::field()
            .size_full()
            .min_h_0()
            .child(surface)
            .when_some(player, |layout, controls| {
                layout.child(controls.flex_shrink_0().px(design::COMPACT_PADDING))
            })
            .into_any_element()
    }
}
