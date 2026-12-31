use super::*;
use std::collections::BTreeMap;

/// One request at a time and a bounded page cache. The scroll list contains
/// only visible slots even for documents with thousands of pages.
pub(super) struct Document {
    pages: usize,
    current: usize,
    ratio: f32,
    zoom: f32,
    cache: BTreeMap<usize, Option<Raster>>,
    fetching: bool,
    scroll: UniformListScrollHandle,
    width: Pixels,
}

impl Document {
    pub fn new(page: Raster) -> Self {
        Self {
            pages: page.pages,
            current: page.page,
            ratio: (page.height as f32 / page.width as f32).clamp(0.5, 3.),
            zoom: 1.,
            cache: BTreeMap::from([(page.page, Some(page))]),
            fetching: false,
            scroll: UniformListScrollHandle::new(),
            width: Pixels::ZERO,
        }
    }

    pub fn status(&self) -> String {
        format!("PDF · {:.0}%", self.zoom * 100.)
    }

    pub fn release(self, cx: &mut App) {
        for raster in self.cache.into_values().flatten() {
            raster.release(cx);
        }
    }

    pub fn shift(&self, delta: Pixels) {
        shift_y(&self.scroll.0.borrow().base_handle, delta);
    }
    pub fn zoom(&mut self, factor: f32) {
        self.zoom = (self.zoom * factor).clamp(0.5, 4.);
    }

    fn action_disabled(&self, action: &str) -> bool {
        match action {
            "上一页" => self.current == 0,
            "下一页" => self.current + 1 >= self.pages,
            "缩小" => self.zoom <= 0.5,
            "放大" => self.zoom >= 4.,
            _ => false,
        }
    }

    pub(super) fn goto(&mut self, page: usize, cx: &mut Context<Preview>) {
        self.current = page.min(self.pages - 1);
        self.scroll
            .scroll_to_item_strict(self.current, ScrollStrategy::Top);
        cx.notify();
    }

    fn page(&self, index: usize, width: Pixels, height: Pixels, cx: &mut Context<Preview>) -> Div {
        let slot = div()
            .w_full()
            .h(height)
            .pb(design::FIELD_GAP)
            .flex()
            .justify_center()
            .items_center();
        let available = height - design::FIELD_GAP.pixels();
        match self.cache.get(&index) {
            Some(Some(image)) => {
                let scale = (width.as_f32() / image.width as f32)
                    .min(available.as_f32() / image.height as f32);
                slot.child(image.element(scale))
            }
            Some(None) => slot
                .child(design::error(
                    format!("第 {} 页加载失败", index + 1),
                    1.,
                    cx,
                ))
                .child(
                    design::tool_button(("pdf-retry", index))
                        .label("重试")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Body::Pdf(doc) = &mut this.body {
                                doc.cache.remove(&index);
                                cx.notify();
                            }
                        })),
                ),
            None => slot.child(design::muted(
                format!("正在加载第 {} 页…", index + 1),
                1.,
                cx,
            )),
        }
    }
}

impl Preview {
    fn sync_pdf(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Body::Pdf(doc) = &mut self.body else {
            return;
        };
        let handle = doc.scroll.0.borrow().base_handle.clone();
        let (first, last) = (
            handle.top_item().min(doc.pages - 1),
            handle.bottom_item().min(doc.pages - 1),
        );
        if first != doc.current {
            doc.current = first;
            cx.notify();
        }
        if doc.fetching {
            return;
        }
        let Some(index) = (first..=last).find(|i| !doc.cache.contains_key(i)) else {
            return;
        };
        let generation = self.generation;
        let path = self.path.clone();
        doc.fetching = true;
        let worker = cx.background_executor().spawn(async move {
            match content::load(&path, index) {
                Ok(Content::Pdf(p)) => Some(Raster::prepare(p)),
                _ => None,
            }
        });
        self.job = Some(cx.spawn_in(w, async move |weak, cx| {
            let page = worker.await;
            let _ = weak.update_in(cx, |this, _, cx| {
                if generation != this.generation {
                    return;
                }
                let Body::Pdf(doc) = &mut this.body else {
                    return;
                };
                doc.fetching = false;
                doc.cache.insert(index, page);
                let keep_start = doc.current.saturating_sub(1);
                let keep_end = last.max(doc.current).saturating_add(1);
                let old = doc
                    .cache
                    .keys()
                    .copied()
                    .filter(|i| *i < keep_start || *i > keep_end)
                    .collect::<Vec<_>>();
                for key in old {
                    if let Some(Some(image)) = doc.cache.remove(&key) {
                        image.release(cx);
                    }
                }
                cx.notify();
            });
        }));
    }

    fn pdf_action(&mut self, action: &str, cx: &mut Context<Self>) {
        let Body::Pdf(doc) = &mut self.body else {
            return;
        };
        if doc.action_disabled(action) {
            return;
        }
        let page = match action {
            "上一页" => doc.current.saturating_sub(1),
            "下一页" => doc.current + 1,
            "首页" => 0,
            "末页" => doc.pages - 1,
            "放大" | "缩小" | "适应宽度" => {
                doc.zoom = match action {
                    "放大" => (doc.zoom * 1.25).min(4.),
                    "缩小" => (doc.zoom * 0.8).max(0.5),
                    _ => 1.,
                };
                doc.current
            }
            _ => return,
        };
        doc.goto(page, cx);
    }

    pub(super) fn pdf_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let key = &event.keystroke;
        if key.modifiers.alt || key.modifiers.platform {
            return false;
        }
        let action = match key.key.as_str() {
            "pageup" => "上一页",
            "pagedown" => "下一页",
            "home" => "首页",
            "end" => "末页",
            "=" | "+" => "放大",
            "-" => "缩小",
            "0" if key.modifiers.control && event.is_held => return true,
            "0" if key.modifiers.control => "适应宽度",
            _ => return false,
        };
        self.pdf_action(action, cx);
        true
    }

    pub(super) fn pdf_tools(&self, cx: &mut Context<Self>) -> Div {
        let Body::Pdf(doc) = &self.body else {
            unreachable!()
        };
        let button = |action: &'static str, icon, tip, cx: &mut Context<Self>| {
            toolbar::icon(action, icon, action, tip)
                .disabled(doc.action_disabled(action))
                .on_click(cx.listener(move |this, _, _, cx| this.pdf_action(action, cx)))
        };
        let pages = design::inline_row()
            .gap(design::COMPACT_INSET)
            .flex_none()
            .child(button("上一页", IconName::ChevronUp, "上一页  PgUp", cx))
            .child(self.page_number(doc.current, doc.pages, "跳转到指定页", cx))
            .child(button("下一页", IconName::ChevronDown, "下一页  PgDn", cx));
        let zoom = design::inline_row()
            .gap(design::COMPACT_INSET)
            .flex_none()
            .child(button("缩小", IconName::ZoomOut, "缩小  −", cx))
            .child(button("放大", IconName::ZoomIn, "放大  +", cx))
            .child(button(
                "适应宽度",
                IconName::UnfoldHorizontal,
                "适应宽度  Ctrl+0",
                cx,
            ));
        design::filters()
            .gap(design::GROUP_GAP)
            .when(doc.pages > 1, |bar| bar.child(pages))
            .child(zoom)
    }

    pub(super) fn pdf_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Body::Pdf(doc) = &mut self.body else {
            unreachable!()
        };
        let viewport = self.area.size.width;
        if viewport <= Pixels::ZERO {
            return div().into_any_element();
        }
        let page_width = (viewport - design::SCROLL_GUTTER.pixels())
            .max(design::CONTROL_HEIGHT.pixels())
            * doc.zoom;
        let stride = page_width * doc.ratio + design::FIELD_GAP.pixels();
        if doc.width != page_width {
            doc.width = page_width;
            doc.scroll = UniformListScrollHandle::new();
            doc.scroll
                .scroll_to_item_strict(doc.current, ScrollStrategy::Top);
        }
        let count = doc.pages;
        let handle = doc.scroll.clone();
        let render = cx.processor(move |this, range: std::ops::Range<usize>, w, cx| {
            // The list measures an off-screen row too. Use the final visible range
            // after layout so measuring row zero never causes a spurious decode.
            cx.on_next_frame(w, |this, w, cx| this.sync_pdf(w, cx));
            let Body::Pdf(doc) = &this.body else {
                return Vec::new();
            };
            range
                .map(|i| doc.page(i, page_width, stride, cx))
                .collect::<Vec<_>>()
        });
        let list = uniform_list("preview-pages", count, render).size_full();
        let pages = ScrollContainer::uniform_list(list, &handle).with_scrollbar();
        // Page width excludes the list's vertical track, even when zoomed in.
        let strip = div()
            .w((page_width + design::SCROLL_GUTTER.pixels()).max(viewport))
            .h_full()
            .flex_none()
            .child(pages);
        ScrollContainer::horizontal(div().id("preview-pdf-x").size_full().child(strip))
            .with_scrollbar()
            .into_any_element()
    }
}
