use super::*;
use gpui_kit::component::{
    ActiveTheme,
    button::{Button, ButtonVariants},
    label::Label,
};
use lesportal_ui::design::Disableable;
use lesportal_ui::{ScrollContainer, design};

fn strip() -> Div {
    design::filters().flex_shrink_0()
}

impl HistoryWindow {
    pub(super) fn control(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        cx: &mut Context<Self>,
        handler: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Button {
        design::tool_button(id)
            .label(label)
            .ghost()
            .tab_stop(true)
            .disabled(self.busy)
            .on_click(cx.listener(move |v, _, w, cx| {
                if v.busy {
                    return;
                }
                handler(v, w, cx);
                cx.notify();
            }))
    }

    fn history_back(&self, cx: &mut Context<Self>) -> Button {
        const DESTINATION: &str = "返回剪贴板历史";
        design::back_button(
            self.control("history-back", DESTINATION, cx, Self::main_page),
            DESTINATION,
        )
    }

    fn subpage_header(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let (title, back) = match self.page {
            Page::Details(..) => ("记录详情", true),
            Page::Files(_) => ("确认文件清单", false),
            Page::History => unreachable!(),
        };
        // Keep buttons out of the native drag region. Confirmation pages own Cancel.
        design::inline_row()
            .flex_shrink_0()
            .when(back, |row| row.child(self.history_back(cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(lesportal_ui::floating_header(
                        design::card_title(Label::new(title), self.text_scale).whitespace_normal(),
                        window,
                        cx,
                    )),
            )
    }

    fn detail_control(
        &self,
        item_id: i64,
        id: &'static str,
        label: &'static str,
        cx: &mut Context<Self>,
        handler: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Button {
        self.control(id, label, cx, move |v, w, cx| {
            // A refresh or a new detail page may invalidate a rendered button.
            if matches!(v.page, Page::Details(current, _) if current == item_id)
                && v.rows.iter().any(|row| row.id == item_id)
            {
                handler(v, w, cx);
            }
        })
    }

    fn details_view(&self, id: i64, preview: &Preview, cx: &mut Context<Self>) -> Div {
        let revision = self.paging.revision.unwrap_or_default();
        let item = self.rows.iter().find(|r| r.id == id);
        let scale = self.text_scale;
        let mut detail = design::field();
        if let Some(item) = item {
            let name = item.source_label("");
            let source = if item.source.is_empty() || name.eq_ignore_ascii_case(&item.source) {
                name.to_owned()
            } else {
                format!("{name}（{}）", item.source)
            };
            let kind = match item.kind {
                Kind::Image => format!("图片 · {} × {}", item.width, item.height),
                Kind::Files => format!("{} 个文件", item.file_count),
                Kind::Text if item.rich => "富文本".into(),
                Kind::Link if item.rich => "富文本链接".into(),
                Kind::Link => "链接".into(),
                Kind::Text => "纯文本".into(),
            };
            let used = item
                .used_ms
                .map(|ms| format!("最近使用 {}", placement::local_time(ms)))
                .unwrap_or_else(|| "尚未使用".into());
            let copied = placement::local_time(item.copied_ms);
            detail = detail.child(
                design::caption(
                    Label::new(format!("{source} · {kind} · 复制于 {copied} · {used}")),
                    scale,
                )
                .text_color(cx.theme().muted_foreground)
                .whitespace_normal(),
            );
        }
        detail = match preview {
            Preview::Loading(_) => detail.child(design::muted("正在读取内容…", scale, cx)),
            Preview::Failed(message) => detail.child(design::feedback_row(
                design::FeedbackTone::Error,
                message.clone(),
                scale,
                cx,
            )),
            Preview::Text(text) => detail.child(
                design::text(Label::new(text.clone()), design::TYPE_PARAGRAPH, scale)
                    .whitespace_normal(),
            ),
            Preview::Files(paths) => {
                detail.children(paths.iter().enumerate().map(|(index, path)| {
                    design::auxiliary(Label::new(path.clone()).id(("path", index)), scale)
                        .whitespace_normal()
                }))
            }
            Preview::Image(image) => detail.child(design::clipboard_image(image.clone())),
        };
        let body = Self::subpage_body("history-detail", detail);
        let Some(item) = item else {
            return body;
        };
        let manage = strip()
            .child(self.detail_control(
                id,
                "details-pin",
                if item.pinned {
                    "取消固定"
                } else {
                    "固定"
                },
                cx,
                move |v, w, cx| {
                    v.send(|execution| UiAction::Pin {
                        execution,
                        id,
                        revision,
                    });
                    v.main_page(w, cx);
                },
            ))
            .child(
                self.detail_control(id, "details-delete", "删除本条", cx, move |v, w, cx| {
                    v.thumbnails.clear(cx);
                    v.send(|execution| UiAction::Delete {
                        execution,
                        id,
                        revision,
                    });
                    v.main_page(w, cx);
                })
                .danger()
                .outline(),
            );
        let auto = self.status.auto_paste;
        let use_actions = strip()
            .ml_auto()
            .justify_end()
            .when(auto, |row| {
                row.child(self.detail_control(
                    id,
                    "details-copy",
                    "仅复制",
                    cx,
                    move |v, w, _| v.use_items_at(false, true, w, revision),
                ))
            })
            .when(item.rich, |row| {
                row.child(self.detail_control(
                    id,
                    "details-plain",
                    if auto {
                        "粘贴纯文本"
                    } else {
                        "复制纯文本"
                    },
                    cx,
                    |v, w, _| v.use_items(true, false, w),
                ))
            })
            .child(
                self.detail_control(
                    id,
                    "details-use",
                    if auto { "粘贴" } else { "复制" },
                    cx,
                    move |v, w, _| v.use_items_at(false, false, w, revision),
                )
                .primary(),
            );
        body.child(design::panel_divider(cx)).child(
            design::actions()
                .flex_shrink_0()
                .child(manage)
                .child(use_actions),
        )
    }

    fn subpage_body(id: &'static str, content: Div) -> Div {
        design::field().flex_1().min_h_0().child(
            ScrollContainer::vertical(
                div()
                    .id(id)
                    .flex_1()
                    .min_h_0()
                    .pl(design::LIST_INSET)
                    .pr(design::SCROLL_GUTTER)
                    .child(content),
            )
            .with_subtle_scrollbar(),
        )
    }

    fn file_review(&self, checks: &[FileCheck], cx: &mut Context<Self>) -> Div {
        use crate::native::FileState;
        let count = |state| checks.iter().filter(|f| f.state == state).count();
        let available = count(FileState::Available);
        let missing = count(FileState::Missing);
        let unknown = count(FileState::Unknown);
        let list = design::group()
            .child(design::muted(
                format!("可用 {available} 项 · 不存在 {missing} 项 · 暂时无法确认 {unknown} 项"),
                self.text_scale,
                cx,
            ))
            .children(checks.iter().enumerate().map(|(index, f)| {
                let label = match f.state {
                    FileState::Available => "可用",
                    FileState::Missing => "不存在",
                    FileState::Unknown => "暂时无法确认",
                };
                design::compact_field()
                    .id(("review", index))
                    .child(
                        design::auxiliary(Label::new(f.path.clone()), self.text_scale)
                            .whitespace_normal(),
                    )
                    .child(if f.state == FileState::Available {
                        design::muted(label, self.text_scale, cx)
                    } else {
                        design::error(label, self.text_scale, cx)
                    })
            }));
        let choice = |v: &mut Self, w: &mut Window, choice: FileChoice| {
            v.busy = choice != FileChoice::Cancel;
            let hwnd = placement::hwnd(w);
            v.send(|execution| UiAction::FilesChoice {
                execution,
                choice,
                hwnd,
            });
        };
        let actions = design::actions()
            .flex_shrink_0()
            .justify_end()
            .child(self.control("file-cancel", "取消", cx, move |v, w, cx| {
                choice(v, w, FileChoice::Cancel);
                v.main_page(w, cx);
            }))
            .child(
                self.control("copy-paths", "复制原路径文本", cx, move |v, w, _| {
                    choice(v, w, FileChoice::Paths)
                }),
            )
            .child(
                self.control("use-available", "只使用可用项", cx, move |v, w, _| {
                    choice(v, w, FileChoice::Available)
                })
                .primary()
                .disabled(self.busy || available == 0),
            );
        Self::subpage_body("clipboard-file-review", list)
            .child(design::panel_divider(cx))
            .child(actions)
    }

    fn feedback(&self, history: bool, cx: &mut Context<Self>) -> Option<Div> {
        let scale = self.text_scale;
        let mut rows = design::compact_field();
        let mut visible = false;
        if let Some(message) = &self.notice {
            rows = rows.child(design::feedback_row(
                design::FeedbackTone::Error,
                message.clone(),
                scale,
                cx,
            ));
            visible = true;
        }
        if !history {
            return visible.then_some(rows);
        }
        let seq = self.seq;
        match &self.list {
            ListRead::Failed(message) => {
                let prefix = if self.rows.is_empty() {
                    "读取失败"
                } else {
                    "刷新失败，仍显示上次结果"
                };
                rows = rows.child(
                    design::inline_row()
                        .child(
                            design::error(format!("{prefix}：{message}"), scale, cx)
                                .min_w_0()
                                .flex_1(),
                        )
                        .child(self.control("retry-load", "重新读取", cx, move |v, _, _| {
                            if v.seq == seq && matches!(v.list, ListRead::Failed(_)) {
                                v.search(false);
                            }
                        })),
                );
                visible = true;
            }
            ListRead::Disconnected => {
                rows = rows.child(design::error("请重新打开剪贴板历史。", scale, cx));
                visible = true;
            }
            _ => {}
        }
        if let Some(message) = &self.thumbnail_error {
            rows = rows.child(
                design::inline_row()
                    .child(
                        design::error(format!("缩略图读取失败：{message}"), scale, cx)
                            .min_w_0()
                            .flex_1(),
                    )
                    .child(self.control(
                        "retry-thumbnails",
                        "重试缩略图",
                        cx,
                        move |v, _, _| {
                            if v.seq == seq && v.thumbnail_error.take().is_some() {
                                v.thumbnails.pending.clear();
                            }
                        },
                    )),
            );
            visible = true;
        }
        if let Some(message) = &self.recording_notice {
            rows = rows.child(
                design::inline_row()
                    .child(design::error(message.clone(), scale, cx).min_w_0().flex_1())
                    .child(self.control("dismiss-recording", "知道了", cx, |v, _, _| {
                        v.recording_notice = None
                    })),
            );
            visible = true;
        }
        visible.then_some(rows)
    }
}

impl Render for HistoryWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_history = matches!(self.page, Page::History);
        if !is_history || self.display_rows().is_empty() {
            self.hover.cancel(cx);
            self.thumbnails.sharp.cancel();
        }
        let mut page = if is_history {
            design::field().size_full().gap_0()
        } else {
            design::compact_page()
                .track_focus(&self.subpage_focus)
                .child(self.subpage_header(window, cx))
        };
        page = page.child(match &self.page {
            Page::History => self.history(window, cx),
            Page::Details(id, view) => self.details_view(*id, view, cx),
            Page::Files(checks) => self.file_review(checks, cx),
        });
        page.children(self.hover_popup(window, cx))
            .id("clipboard-panel")
            .capture_key_up(cx.listener(|v, event: &KeyUpEvent, _, _| {
                v.held_commands.remove(&event.keystroke.key);
            }))
            .on_mouse_move(cx.listener(Self::preview_pointer))
            .on_hover(cx.listener(Self::leave_panel))
            .map(|page| design::PanelEntrance::Commands.reveal(page, window, cx))
            .map(|page| design::window_font(page, cx))
            .text_color(cx.theme().foreground)
            .when_some(self.feedback(is_history, cx), |d, feedback| {
                d.child(
                    ScrollContainer::vertical(
                        div()
                            .id("clipboard-notice")
                            .max_h(design::panel_error_height(window) * self.text_scale)
                            .flex_shrink_0()
                            .border_t(design::HAIRLINE.pixels())
                            .border_color(cx.theme().border)
                            .when(is_history, |d| d.px(design::COMPACT_PADDING))
                            .py(design::COMPACT_INSET)
                            .child(feedback),
                    )
                    .with_subtle_scrollbar(),
                )
            })
    }
}
