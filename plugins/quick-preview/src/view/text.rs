mod grid;
use super::*;
use crate::content::{LineStyle, OfficeKind, Text, TextKind};
use grid::Grid;
type Tokens = Vec<(std::ops::Range<usize>, &'static str)>;

fn tabular(kind: TextKind) -> bool {
    matches!(
        kind,
        TextKind::Archive | TextKind::Office(OfficeKind::Excel)
    )
}

enum Block {
    Paragraph(SharedString),
    Heading(u8, SharedString),
    Quote(SharedString),
    Code {
        language: SharedString,
        source: SharedString,
        tokens: Tokens,
    },
    Rule,
    Image(SharedString, Option<Raster>),
    Grid(Grid),
}

pub(super) struct PreparedText {
    text: Text,
    blocks: Vec<Block>,
}

impl PreparedText {
    pub fn new(mut text: Text) -> Self {
        let kind = text.kind;
        let blocks = text
            .lines
            .drain(..)
            .map(|line| {
                let value: SharedString = line.text.into();
                match line.style {
                    LineStyle::Normal => Block::Paragraph(value),
                    LineStyle::Heading(n) => Block::Heading(n, value),
                    LineStyle::Quote => Block::Quote(value),
                    LineStyle::Rule => Block::Rule,
                    LineStyle::Grid(rows) => Block::Grid(Grid::new(rows, kind)),
                    LineStyle::Image(image) => Block::Image(value, image.map(Raster::prepare)),
                    LineStyle::Code(lang) => Block::Code {
                        tokens: content::tokens(&value, &lang),
                        language: lang.into(),
                        source: value,
                    },
                }
            })
            .collect();
        Self { text, blocks }
    }
}

pub(super) struct SourceView {
    editor: Entity<EditorState>,
    blocks: Vec<Block>,
    kind: TextKind,
    sheet_scroll: UniformListScrollHandle,
    reading: bool,
    wrap: bool,
    numbers: bool,
    scale: f32,
    scroll: Entity<ScrollHandle>,
    copied: Option<usize>,
    feedback: Option<Task<()>>,
    pub(super) page: usize,
    pages: usize,
    status: String,
}

impl SourceView {
    pub fn new(data: PreparedText, w: &mut Window, cx: &mut Context<Preview>) -> Self {
        let PreparedText { text, blocks } = data;
        let kind = text.kind;
        let office = matches!(kind, TextKind::Office(_));
        let wrap = text.kind != TextKind::Code;
        let page = text.page;
        let pages = text.pages;
        let mut status = text.label;
        if !office && kind != TextKind::Archive {
            status.push_str(&format!(" · {} 行", text.source.lines().count()));
        }

        let editor =
            cx.new(|cx| design::readonly_source_state(w, text.source, text.tokens, wrap, cx));
        Self {
            editor,
            blocks,
            kind,
            sheet_scroll: UniformListScrollHandle::new(),
            reading: matches!(kind, TextKind::Markdown | TextKind::Archive) || office,
            wrap,
            numbers: true,
            scale: 1.,
            scroll: cx.new(|_| ScrollHandle::new()),
            copied: None,
            feedback: None,
            page,
            pages,
            status,
        }
    }

    pub fn release(self, cx: &mut App) {
        for block in self.blocks {
            if let Block::Image(_, Some(raster)) = block {
                raster.release(cx);
            }
        }
    }

    pub fn status(&self) -> String {
        if self.scale == 1. {
            self.status.clone()
        } else {
            format!("{} · {:.0}%", self.status, self.scale * 100.)
        }
    }
    pub fn shift(&self, delta: Pixels, cx: &mut Context<Preview>) {
        if self.reading && tabular(self.kind) && matches!(self.blocks.as_slice(), [Block::Grid(_)])
        {
            shift_y(&self.sheet_scroll.0.borrow().base_handle, delta);
        } else if self.reading {
            shift_y(self.scroll.read(cx), delta);
        } else {
            self.editor.update(cx, |editor, cx| {
                editor.scroll_by_y_f64(delta.as_f32() as f64, cx)
            });
        }
    }
    pub fn zoom(&mut self, factor: f32) {
        self.scale = (self.scale * factor).clamp(0.8, 2.5);
    }

    pub fn source_focused(&self, w: &Window, cx: &App) -> bool {
        !self.reading && self.editor.read(cx).focus_handle(cx).is_focused(w)
    }

    pub fn editing(&self, w: &Window, cx: &App) -> bool {
        !self.reading && self.editor.read(cx).search_session().open && !self.source_focused(w, cx)
    }

    fn can_jump(&self) -> bool {
        self.pages > 1 && matches!(self.kind, TextKind::Office(_))
    }

    fn reading_view(
        &self,
        area: Size<Pixels>,
        generation: u64,
        w: &Window,
        cx: &mut Context<Preview>,
    ) -> AnyElement {
        if tabular(self.kind)
            && let [Block::Grid(grid)] = self.blocks.as_slice()
        {
            return self.sheet(grid, area.width, generation, cx);
        }
        let slide = self.kind == TextKind::Office(OfficeKind::Slides);
        let word = self.kind == TextKind::Office(OfficeKind::Word);
        // A few short lines can stand on their own. Keep a common left edge
        // for lists, tables, illustrations and longer paragraphs.
        let centered = ((word && self.pages == 1)
            || (slide && matches!(self.blocks.first(), Some(Block::Heading(1, _)))))
            && self.blocks.len() <= 3
            && self.blocks.iter().all(|block| match block {
                Block::Paragraph(s) | Block::Heading(_, s) => {
                    !s.starts_with("• ")
                        && !s.contains(['\n', '\t'])
                        && !s
                            .split_once(". ")
                            .is_some_and(|(n, _)| n.parse::<usize>().is_ok())
                        && s.chars().nth(48).is_none()
                }
                _ => false,
            });
        let available = (area.width - design::SCROLL_GUTTER.pixels()).max(Pixels::ZERO);
        let measure = if slide { 34. } else { 29. };
        let width = (available * if slide { 0.88 } else { 0.96 })
            .min(design::BODY_LINE_HEIGHT * (measure * self.scale));
        let mut article = design::group()
            .w(width)
            .min_w_0()
            .py(design::space::XL)
            .when(slide, |a| a.gap(design::CARD_GAP))
            .when(slide || centered, |a| a.min_h(area.height).justify_center());
        for (index, block) in self.blocks.iter().enumerate() {
            let row = match block {
                Block::Paragraph(value) => {
                    let body = div().child(value.clone());
                    if slide || word {
                        design::body(body, self.scale)
                    } else {
                        design::auxiliary(body, self.scale)
                    }
                }
                Block::Heading(level, value) => {
                    let title = div()
                        .child(value.clone())
                        .when(index != 0 && !slide && !centered, |t| {
                            t.pt(design::GROUP_GAP)
                        });
                    match level {
                        1 => design::page_title(title, self.scale),
                        2 if slide => design::card_title(title, self.scale),
                        2 => design::dialog_title(title, self.scale),
                        3 => design::card_title(title, self.scale),
                        _ => design::medium_body(title, self.scale),
                    }
                }
                Block::Quote(value) => div().pl(design::CARD_PADDING).child(design::muted(
                    value.clone(),
                    self.scale,
                    cx,
                )),
                Block::Rule => design::panel_divider(cx),
                Block::Grid(grid) => {
                    div().child(grid.inline(index, generation, width, self.scale, cx))
                }
                Block::Image(_, Some(raster)) => {
                    let scale =
                        (width.as_f32().max(1.) / raster.width as f32).min(1. / w.scale_factor());
                    div().child(raster.element(scale))
                }
                Block::Image(alt, None) => {
                    div().child(design::muted(format!("未加载图片　{alt}"), self.scale, cx))
                }
                Block::Code {
                    language,
                    source,
                    tokens,
                } => {
                    let (icon, label) = if self.copied == Some(index) {
                        (IconName::CopyCheck, "已复制")
                    } else {
                        (IconName::Copy, "复制代码")
                    };
                    let copy = design::icon_button(("preview-copy", index))
                        .icon(lesportal_ui::kit_icon(icon))
                        .accessibility_label(label)
                        .tooltip(label)
                        .tab_stop(true)
                        .on_click(cx.listener(move |this, _, _, cx| this.copy_block(index, cx)));
                    design::list_background(w, cx)
                        .p(design::COMPACT_PADDING)
                        .child(
                            design::inline_row()
                                .justify_between()
                                .child(design::muted(language.clone(), self.scale, cx))
                                .child(copy),
                        )
                        .child(design::source_excerpt(
                            source.clone(),
                            tokens,
                            self.scale,
                            cx,
                        ))
                }
            };
            article = article.child(
                row.w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .when(centered, |row| row.text_center()),
            );
        }
        ScrollContainer::tracked_vertical(
            ("preview-article", generation),
            &self.scroll,
            div()
                .id(("preview-markdown", generation))
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .child(article.flex_shrink_0()),
            cx,
        )
        .with_scrollbar()
        .into_any_element()
    }
}

impl Preview {
    fn copy_block(&mut self, index: usize, cx: &mut Context<Self>) {
        let Body::Text(view) = &mut self.body else {
            return;
        };
        let Some(Block::Code { source, .. }) = view.blocks.get(index) else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(source.to_string()));
        view.copied = Some(index);
        let delay = design::feedback_delay(cx);
        view.feedback = Some(cx.spawn(async move |this, cx| {
            delay.await;
            let _ = this.update(cx, |this, cx| {
                if let Body::Text(view) = &mut this.body {
                    view.copied = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    fn text_action(&mut self, action: &str, w: &mut Window, cx: &mut Context<Self>) {
        let Body::Text(view) = &mut self.body else {
            return;
        };
        match action {
            "查找" => {
                view.reading = false;
                view.editor.update(cx, |editor, cx| {
                    editor.focus(w, cx);
                    editor.open_search(false, cx);
                });
            }
            "阅读" | "表格" | "清单" => {
                view.reading = true;
                view.editor.update(cx, |editor, cx| editor.close_search(cx));
            }
            "源码" | "文本" => view.reading = false,
            "换行" => {
                view.wrap = !view.wrap;
                view.editor
                    .update(cx, |editor, cx| editor.set_soft_wrap(view.wrap, w, cx));
            }
            "行号" => {
                view.numbers = !view.numbers;
                view.editor
                    .update(cx, |editor, cx| editor.set_line_number(view.numbers, w, cx));
            }
            "上一段" | "下一段" | "上一张" | "下一张" | "上一张表" | "下一张表" | "首页"
            | "末页" => {
                let page = match action {
                    "首页" => 0,
                    "末页" => view.pages - 1,

                    "上一段" | "上一张表" | "上一张" => view.page.saturating_sub(1),
                    _ => (view.page + 1).min(view.pages - 1),
                };
                if page != view.page {
                    self.decode(page, 0, w, cx);
                } else {
                    cx.notify();
                }
                return;
            }
            _ => return,
        }
        cx.notify();
    }

    pub(super) fn text_key(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = &event.keystroke;
        let Body::Text(view) = &mut self.body else {
            return false;
        };
        if view.can_jump() && view.reading && !key.modifiers.modified() {
            let action = match key.key.as_str() {
                "pagedown" => Some("下一段"),
                "pageup" => Some("上一段"),
                "home" => Some("首页"),
                "end" => Some("末页"),
                _ => None,
            };
            if let Some(action) = action {
                self.text_action(action, w, cx);
                return true;
            }
        }
        if key.modifiers.control && key.key == "f" {
            if !event.is_held {
                self.text_action("查找", w, cx);
            }
            return true;
        }
        if key.modifiers.control {
            match key.key.as_str() {
                "=" | "+" => view.zoom(1.1),
                "-" => view.zoom(1. / 1.1),
                "0" if event.is_held => return true,
                "0" => view.scale = 1.,
                _ => return false,
            }
            cx.notify();
            return true;
        }
        if !view.reading && key.modifiers.alt && key.key == "z" {
            if !event.is_held {
                self.text_action("换行", w, cx);
            }
            return true;
        }
        let editor = view.editor.read(cx);
        if !editor.search_session().open {
            return false;
        }
        if key.key == "escape" {
            view.editor.update(cx, |editor, cx| {
                editor.close_search(cx);
                editor.focus(w, cx);
            });
            return true;
        }
        false
    }

    pub(super) fn text_tools(&self, cx: &mut Context<Self>) -> Div {
        let Body::Text(view) = &self.body else {
            unreachable!()
        };
        let (modes, previous, next) = match view.kind {
            TextKind::Archive => (Some(["清单", "文本"]), "上一段", "下一段"),
            TextKind::Office(OfficeKind::Excel) => (Some(["表格", "文本"]), "上一张表", "下一张表"),
            TextKind::Office(OfficeKind::Slides) => (Some(["阅读", "文本"]), "上一张", "下一张"),
            TextKind::Office(OfficeKind::Word) => (Some(["阅读", "文本"]), "上一段", "下一段"),
            TextKind::Markdown => (Some(["阅读", "源码"]), "上一段", "下一段"),
            _ => (None, "上一段", "下一段"),
        };
        let mut row = design::filters().gap(design::GROUP_GAP);
        let mut editing = design::inline_row().gap(design::COMPACT_INSET).flex_none();
        if let Some([formatted, raw]) = modes {
            let (action, icon, tip) = if view.reading {
                if view.kind == TextKind::Markdown {
                    (raw, IconName::FileCode, "查看 Markdown 源码")
                } else {
                    (raw, IconName::FileText, "查看只读文本")
                }
            } else {
                let tip = match formatted {
                    "清单" => "返回清单",
                    "表格" => "返回表格",
                    _ => "返回阅读视图",
                };
                (formatted, IconName::BookOpen, tip)
            };
            editing = editing.child(
                toolbar::icon("preview-view-mode", icon, action, tip)
                    .on_click(cx.listener(move |this, _, w, cx| this.text_action(action, w, cx))),
            );
        }
        let search = view.editor.read(cx).search_session().open;
        for (action, icon, tip, active) in [
            ("查找", IconName::Search, "查找  Ctrl+F", search),
            ("换行", IconName::TextWrap, "自动换行  Alt+Z", view.wrap),
            ("行号", IconName::ListOrdered, "显示行号", view.numbers),
        ] {
            if view.reading && action != "查找" {
                continue;
            }
            let button = toolbar::icon(action, icon, action, tip);
            editing = editing.child(
                design::filter_control(button, active, cx)
                    .on_click(cx.listener(move |this, _, w, cx| this.text_action(action, w, cx))),
            );
        }
        row = row.child(editing);
        if view.pages > 1 {
            let navigation = |action: &'static str, icon, disabled, cx: &mut Context<Self>| {
                toolbar::icon(action, icon, action, action)
                    .disabled(disabled)
                    .on_click(cx.listener(move |this, _, w, cx| this.text_action(action, w, cx)))
            };
            let mut paging = design::inline_row()
                .gap(design::COMPACT_INSET)
                .flex_none()
                .child(navigation(
                    previous,
                    IconName::ChevronUp,
                    view.page == 0,
                    cx,
                ));
            if view.can_jump() {
                paging = paging.child(self.page_number(view.page, view.pages, "跳转序号", cx));
            } else {
                paging = paging.child(design::hint(
                    format!("{} / {}", view.page + 1, view.pages),
                    cx,
                ));
            }
            row = row.child(paging.child(navigation(
                next,
                IconName::ChevronDown,
                view.page + 1 >= view.pages,
                cx,
            )));
        }
        row
    }

    pub(super) fn text_view(&self, w: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Body::Text(view) = &self.body else {
            unreachable!()
        };
        if view.reading {
            view.reading_view(self.area.size, self.generation, w, cx)
        } else {
            design::readonly_source(&view.editor, "文件内容", view.scale).into_any_element()
        }
    }
}
