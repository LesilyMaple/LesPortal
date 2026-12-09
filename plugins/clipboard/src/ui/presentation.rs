use super::*;
use gpui_kit::component::{
    ActiveTheme, Disableable, Selectable, Sizable,
    button::{Button, ButtonVariants},
    label::Label,
    tab::{Tab, TabBar},
};
use lesportal_ui::{Input, ScrollContainer};

fn hint(text: impl Into<SharedString>, cx: &App) -> Label {
    Label::new(text)
        .text_color(cx.theme().muted_foreground)
        .text_size(lesportal_ui::SECONDARY_TEXT_SIZE)
}

fn strip() -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(4.))
        .flex_wrap()
        .flex_shrink_0()
}

fn scope_name(scope: Clean) -> &'static str {
    match scope {
        Clean::Normal => "全部未固定记录",
        Clean::Days30 => "30 天前的未固定记录",
        Clean::Days90 => "90 天前的未固定记录",
        Clean::All => "全部记录（含固定）",
    }
}

fn size_text(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1_048_576 {
        format!("{:.0} KB", bytes as f64 / 1024.)
    } else {
        format!("{:.1} MB", bytes as f64 / 1_048_576.)
    }
}

fn stats_text(stats: Stats) -> String {
    format!(
        "{} 条记录 · 内容约 {} · {} 张图片，占用 {}",
        stats.count,
        size_text(stats.bytes),
        stats.images,
        size_text(stats.image_bytes)
    )
}

impl HistoryWindow {
    fn control(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        cx: &mut Context<Self>,
        handler: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Button {
        Button::new(id)
            .label(label)
            .small()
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

    fn record_status(&self) -> &'static str {
        if !self.status.authorized {
            "未授权后台记录"
        } else if self.status.paused {
            "已暂停记录"
        } else if !self.status.listening {
            "记录未启动"
        } else {
            "正在记录"
        }
    }

    fn history(&self, compact: bool, cx: &mut Context<Self>) -> Div {
        let categories = [
            (None, "全部"),
            (Some(Kind::Text), "文本"),
            (Some(Kind::Image), "图片"),
            (Some(Kind::Files), "文件"),
            (Some(Kind::Link), "链接"),
        ];
        let mut tabs = TabBar::new("clipboard-categories")
            .underline()
            .small()
            .w_full();
        for (index, (kind, title)) in categories.into_iter().enumerate() {
            let current = self.kind == kind;
            tabs = tabs.when(current, |tabs| tabs.selected_index(index)).child(
                Tab::new()
                    .label(title)
                    .disabled(self.busy)
                    .when(current, |tab| tab.font_weight(FontWeight::SEMIBOLD))
                    .on_click(cx.listener(move |v, _, w, cx| {
                        if !v.busy {
                            v.select_kind(kind, w, cx);
                            cx.notify();
                        }
                    })),
            );
        }
        let settings = self
            .control("settings", "设置", cx, |v, _, _| {
                v.page = Page::Settings;
                v.notice = None;
                v.request_stats(Clean::All);
            })
            .secondary();
        let switches = strip()
            .child(
                self.control("pinned", "仅固定", cx, |v, w, cx| {
                    v.pinned_only = !v.pinned_only;
                    v.select_kind(v.kind, w, cx);
                })
                .selected(self.pinned_only)
                .toggled(self.pinned_only),
            )
            .child(
                self.control(
                    "multi",
                    if self.multi { "结束多选" } else { "多选" },
                    cx,
                    |v, w, cx| {
                        v.multi = !v.multi;
                        if !v.multi {
                            v.marks.clear();
                        }
                        v.notice = None;
                        v.query.read(cx).focus_handle(cx).focus(w, cx);
                    },
                )
                .selected(self.multi)
                .toggled(self.multi),
            );
        let mut body = div()
            .flex_1()
            .flex()
            .flex_col()
            .min_w_0()
            .min_h_0()
            .gap(px(4.))
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div().min_w_0().flex_1().child(
                            Input::new(&self.query)
                                .compact_frame(
                                    lesportal_ui::CompactControlSize::new(self.text_scale),
                                    px(6.),
                                )
                                .cleanable(true)
                                .aria_label("搜索剪贴板历史"),
                        ),
                    )
                    .child(settings),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_shrink_0()
                    .when(compact, |bar| bar.flex_col())
                    .when(!compact, |bar| bar.items_center().gap(px(8.)))
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .min_w_0()
                            .when(compact, |slot| slot.w_full())
                            .when(!compact, |slot| slot.flex_1())
                            .child(tabs),
                    )
                    .child(div().flex().flex_shrink_0().justify_end().child(switches)),
            );
        if self.rows.is_empty() {
            let msg = if !self.loaded && self.notice.is_some() {
                "历史列表尚未载入。"
            } else if !self.loaded {
                "正在读取历史…"
            } else if !self.text.is_empty() || self.pinned_only || self.kind.is_some() {
                "没有匹配的记录"
            } else if !self.status.authorized {
                "授权后台记录后，新复制的内容会出现在这里。"
            } else if self.status.paused {
                "记录已暂停，可在设置中恢复。"
            } else if !self.status.listening {
                "记录未启动，可在设置中重试。"
            } else {
                "还没有记录，复制一段文字后再来查看。"
            };
            body = body.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .items_center()
                    .justify_center()
                    .child(hint(msg, cx))
                    .when(!self.loaded && self.notice.is_some(), |d| {
                        d.child(
                            self.control("retry-load", "重新读取", cx, |v, _, _| {
                                v.search(true)
                            }),
                        )
                    })
                    .when(self.loaded && !self.status.authorized, |d| {
                        d.child(self.control("empty-auth", "管理后台授权", cx, |v, _, _| {
                            v.send(|execution| UiAction::Authorization { execution });
                        }))
                    }),
            );
        } else {
            body = body.child(self.row_list(compact, cx));
        }
        body.child(self.history_footer(compact, cx))
    }

    fn history_footer(&self, compact: bool, cx: &mut Context<Self>) -> Div {
        let selected = self
            .selected
            .and_then(|id| self.rows.iter().find(|r| r.id == id));
        let mut actions = strip().min_w_0().max_w_full();
        if self.multi {
            let hidden = self
                .marks
                .iter()
                .filter(|m| !self.rows.iter().any(|r| r.id == m.0))
                .count();
            let summary = if self.marks.is_empty() {
                "已选 0 项 · Insert 勾选".into()
            } else {
                let kind = if self.marks[0].1 == Kind::Files {
                    "个文件条目"
                } else {
                    "段文字"
                };
                format!("已选 {}{kind} · 筛选外 {hidden} 项", self.marks.len())
            };
            actions = actions.child(hint(summary, cx)).child(
                self.control("combine", "使用所选", cx, |v, w, _| {
                    v.use_items(true, false, w)
                })
                .primary()
                .tooltip("Insert 按顺序勾选，Enter 使用所选。文字按纯文本合并。")
                .disabled(self.marks.is_empty() || self.busy),
            );
        } else if let Some(item) = selected {
            actions = actions.child(
                self.control(
                    "detail",
                    if compact { "详情" } else { "详情  F2" },
                    cx,
                    |v, _, _| v.details(),
                )
                .secondary()
                .tooltip("F2 查看详情，也可右键条目"),
            );
            if item.rich {
                actions = actions.child(
                    self.control(
                        "plain",
                        if compact {
                            "纯文本"
                        } else {
                            "纯文本  Ctrl+Enter"
                        },
                        cx,
                        |v, w, _| v.use_items(true, false, w),
                    )
                    .secondary()
                    .tooltip("Ctrl+Enter 使用纯文本"),
                );
            }
            actions = actions.child(
                self.control("copy-only", "仅复制", cx, |v, w, _| {
                    v.use_items(false, true, w)
                })
                .secondary()
                .tooltip("只写入剪贴板"),
            );
            if !compact {
                actions = actions.child(hint(
                    if item.rich {
                        "Enter 保留格式"
                    } else {
                        "Enter 使用"
                    },
                    cx,
                ));
            }
        }
        div()
            .w_full()
            .flex()
            .flex_shrink_0()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_x(px(8.))
            .gap_y(px(4.))
            .pt(px(6.))
            .border_t_1()
            .border_color(cx.theme().border)
            .child(actions)
            .child(div().ml_auto().child(hint(self.record_status(), cx)))
    }

    fn details_view(&self, id: i64, preview: &Preview, cx: &mut Context<Self>) -> Div {
        let item = self.rows.iter().find(|r| r.id == id);
        let mut detail = div().id("history-detail").p(px(8.)).flex_1().min_h_0();
        detail = match preview {
            Preview::Loading => detail.child(hint("正在读取内容…", cx)),
            Preview::Text(text) => detail.child(Label::new(text.clone())),
            Preview::Files(paths) => detail.children(paths.iter().cloned().map(Label::new)),
            Preview::Image(image) => detail.child(
                img(image.clone())
                    .w_full()
                    .h(px(300.))
                    .object_fit(ObjectFit::Contain),
            ),
        };
        let mut actions =
            strip().child(self.control("details-back", "返回", cx, |v, w, cx| v.main_page(w, cx)));
        if let Some(item) = item {
            actions = actions
                .child(
                    self.control("details-use", "使用", cx, |v, w, _| {
                        v.use_items(false, false, w)
                    })
                    .primary(),
                )
                .child(self.control("details-copy", "仅复制", cx, |v, w, _| {
                    v.use_items(false, true, w)
                }));
            if item.rich {
                actions =
                    actions.child(self.control("details-plain", "纯文本", cx, |v, w, _| {
                        v.use_items(true, false, w)
                    }));
            }
            actions = actions
                .child(self.control(
                    "details-pin",
                    if item.pinned {
                        "取消固定"
                    } else {
                        "固定"
                    },
                    cx,
                    move |v, w, cx| {
                        v.send(|execution| UiAction::Pin { execution, id });
                        v.main_page(w, cx);
                    },
                ))
                .child(
                    self.control("details-delete", "删除本条", cx, move |v, w, cx| {
                        v.thumbnails.clear(cx);
                        v.send(|execution| UiAction::Delete { execution, id });
                        v.marks.retain(|m| m.0 != id);
                        v.main_page(w, cx);
                    }),
                );
        }
        let mut body = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2()
            .child(actions);
        if let Some(i) = item {
            let source = if i.source.is_empty() {
                "未知来源"
            } else {
                &i.source
            };
            let used = i
                .used_ms
                .map(placement::local_time)
                .unwrap_or_else(|| "尚未使用".into());
            body = body.child(hint(
                format!(
                    "{source} · 复制于 {} · 最近使用 {}",
                    placement::local_time(i.copied_ms),
                    used
                ),
                cx,
            ));
            if matches!(i.kind, Kind::Text | Kind::Link) {
                body = body.child(hint(
                    if i.rich {
                        "已保留富文本格式"
                    } else {
                        "纯文本"
                    },
                    cx,
                ));
            }
        }
        body.child(ScrollContainer::vertical(detail))
    }

    fn settings(&self, cx: &mut Context<Self>) -> Div {
        let auto = self.status.auto_paste;
        let mut panel = div()
            .id("clipboard-settings")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(Label::new("记录与回贴").font_weight(FontWeight::SEMIBOLD))
            .child(
                strip()
                    .child(hint(self.record_status(), cx))
                    .child(
                        self.control("authorization", "管理后台授权", cx, |v, _, _| {
                            v.send(|execution| UiAction::Authorization { execution })
                        }),
                    )
                    .when(self.status.authorized, |s| {
                        s.child(self.control(
                            "pause",
                            if self.status.paused {
                                "恢复记录"
                            } else if !self.status.listening {
                                "重试记录"
                            } else {
                                "暂停记录"
                            },
                            cx,
                            |v, _, _| {
                                let paused = v.status.listening && !v.status.paused;
                                v.send(|execution| UiAction::Pause { execution, paused });
                            },
                        ))
                    }),
            )
            .child(hint(
                "后台暂停期间可继续查看历史。带免记录标记的内容会自动跳过。",
                cx,
            ))
            .child(
                strip().child(Label::new("回贴到原窗口")).child(
                    self.control(
                        "auto-paste",
                        if auto { "已开启" } else { "已关闭" },
                        cx,
                        move |v, _, _| {
                            v.send(|execution| UiAction::AutoPaste {
                                execution,
                                enabled: !auto,
                            })
                        },
                    )
                    .toggled(auto),
                ),
            )
            .child(Label::new("历史占用与清理").font_weight(FontWeight::SEMIBOLD));
        if let Some(stats) = self.stats {
            panel = panel
                .child(hint(
                    format!("历史库占用 {}", size_text(stats.disk_bytes)),
                    cx,
                ))
                .child(hint(stats_text(stats), cx));
            if stats.pending {
                panel = panel.child(Label::new(
                    "上次清空尚未完成，请选择「清理全部记录（含固定）」继续。",
                ));
            }
        }
        panel = panel.child(hint(
            "记录保留到手动清理。按天数清理使用复制时间，并保留固定项。",
            cx,
        ));
        for (key, scope) in [
            ("clear-normal", Clean::Normal),
            ("clear-30", Clean::Days30),
            ("clear-90", Clean::Days90),
            ("clear-all", Clean::All),
        ] {
            panel = panel.child(strip().child(self.control(
                key,
                format!("清理{}", scope_name(scope)),
                cx,
                move |v, _, _| {
                    v.page = Page::Cleaning(scope, None);
                    v.notice = None;
                    v.request_stats(scope);
                },
            )));
        }
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                strip().child(self.control("settings-back", "返回历史", cx, |v, w, cx| {
                    v.main_page(w, cx)
                })),
            )
            .child(ScrollContainer::vertical(panel))
    }

    fn cleaning(&self, scope: Clean, stats: Option<Stats>, cx: &mut Context<Self>) -> Div {
        let resume = scope == Clean::All && stats.is_some_and(|value| value.pending);
        let mut body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                Label::new(format!("清理{}", scope_name(scope))).font_weight(FontWeight::SEMIBOLD),
            )
            .child(hint(
                stats
                    .map(stats_text)
                    .unwrap_or_else(|| "正在计算范围…".into()),
                cx,
            ))
            .child(Label::new(if scope == Clean::All {
                "将移除插件中的全部历史和固定项。此操作无法撤销。"
            } else {
                "将永久移除这些未固定的记录。原始文件保持原位置。"
            }));
        body = body.child(
            strip()
                .child(self.control("clean-back", "取消", cx, |v, _, _| {
                    v.page = Page::Settings;
                    v.request_stats(Clean::All);
                }))
                .child(
                    self.control(
                        "confirm-clean",
                        if resume {
                            "继续完成清空"
                        } else {
                            "确认清理"
                        },
                        cx,
                        move |v, _, cx| {
                            v.release_images(cx);
                            v.marks.clear();
                            v.multi = false;
                            v.page = Page::Settings;
                            v.stats = None;
                            v.send(|execution| UiAction::Clean { execution, scope });
                        },
                    )
                    .danger()
                    .disabled(self.busy || stats.is_none_or(|v| v.count == 0 && !resume)),
                ),
        );
        body
    }

    fn file_review(&self, checks: &[FileCheck], cx: &mut Context<Self>) -> Div {
        use crate::native::FileState;
        let count = |state| checks.iter().filter(|f| f.state == state).count();
        let available = count(FileState::Available);
        let missing = count(FileState::Missing);
        let unknown = count(FileState::Unknown);
        let list = div()
            .id("clipboard-file-review")
            .min_h_0()
            .flex_1()
            .flex()
            .flex_col()
            .gap_2()
            .children(checks.iter().map(|f| {
                let label = match f.state {
                    FileState::Available => "可用",
                    FileState::Missing => "不存在",
                    FileState::Unknown => "暂时无法确认",
                };
                div()
                    .flex()
                    .flex_col()
                    .child(Label::new(f.path.clone()))
                    .child(hint(label, cx))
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
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_2()
            .child(Label::new("确认文件清单").font_weight(FontWeight::SEMIBOLD))
            .child(hint(
                format!("可用 {available} 项 · 不存在 {missing} 项 · 暂时无法确认 {unknown} 项"),
                cx,
            ))
            .child(ScrollContainer::vertical(list))
            .child(
                strip()
                    .child(
                        self.control("use-available", "只使用可用项", cx, move |v, w, _| {
                            choice(v, w, FileChoice::Available)
                        })
                        .primary()
                        .disabled(self.busy || available == 0),
                    )
                    .child(self.control(
                        "copy-paths",
                        "复制原路径文本",
                        cx,
                        move |v, w, _| choice(v, w, FileChoice::Paths),
                    ))
                    .child(self.control("file-cancel", "取消", cx, move |v, w, cx| {
                        choice(v, w, FileChoice::Cancel);
                        v.main_page(w, cx);
                    })),
            )
    }
}

impl Render for HistoryWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match &self.page {
            Page::History => self.history(
                window.viewport_size().width < px(600.) * self.text_scale,
                cx,
            ),
            Page::Details(id, view) => self.details_view(*id, view, cx),
            Page::Settings => self.settings(cx),
            Page::Cleaning(scope, stats) => self.cleaning(*scope, *stats, cx),
            Page::Files(checks) => self.file_review(checks, cx),
        };
        div()
            .size_full()
            .p(px(12.))
            .flex()
            .flex_col()
            .min_w_0()
            .min_h_0()
            .gap(px(8.))
            .text_color(cx.theme().foreground)
            .child(content)
            .when_some(self.notice.clone(), |d, text| {
                d.child(ScrollContainer::vertical(
                    div()
                        .id("clipboard-notice")
                        .max_h(px(50.) * self.text_scale)
                        .flex_shrink_0()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .pt_1()
                        .child(Label::new(text)),
                ))
            })
    }
}
