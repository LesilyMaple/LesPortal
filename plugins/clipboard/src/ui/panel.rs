//! Keep type filters visible. Pin and multi-select controls share the trailing space.
use super::*;
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
        label::Label,
    },
};
use lesportal_ui::design::Disableable;
use lesportal_ui::{design, kit_icon};

impl HistoryWindow {
    pub(super) fn history(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let compact = window.viewport_size().width < px(600.) * self.text_scale;
        let empty = self.display_rows().is_empty();
        let hidden = self
            .marks
            .iter()
            .filter(|m| self.paging.outside.contains(&m.0))
            .count();
        let results = design::field()
            .m(design::LIST_INSET)
            .flex_1()
            .min_h_0()
            .overflow_hidden();
        design::field()
            .gap_0()
            .flex_1()
            .min_h_0()
            .child(self.search_header(window, cx))
            .child(self.categories(window, cx))
            .when(!self.status.listening && !empty, |page| {
                let status = if !self.status.authorized {
                    "后台未开启"
                } else if self.status.paused {
                    "记录已暂停"
                } else {
                    "记录未启动"
                };
                page.child(
                    design::caption(
                        Label::new(format!("{status} · 可在剪贴板插件页管理")),
                        self.text_scale,
                    )
                    .pl(design::space::XL)
                    .pt(design::COMPACT_INSET)
                    .text_color(cx.theme().muted_foreground),
                )
            })
            .when(self.multi, |page| {
                page.child(self.multi_actions(compact, hidden, cx))
            })
            .child(if empty {
                results.child(self.empty_history(cx))
            } else {
                let rows = self.row_list(window, hidden, cx);
                // The scroll handle adopts new bounds and clamps the offset
                // during prepaint. Recheck an active anchor if the viewport
                // changed after rendering (resize or a status strip appeared).
                results.child(rows).when(
                    self.hover.visible() || self.hover.pointed.is_some(),
                    |results| {
                        let scroll = self.scroll.read(cx).clone();
                        let viewport = scroll.bounds();
                        let offset = window.pixel_snap(scroll.offset().y);
                        results.on_children_prepainted(move |_, window, _| {
                            if scroll.bounds() != viewport
                                || window.pixel_snap(scroll.offset().y) != offset
                            {
                                window.request_animation_frame();
                            }
                        })
                    },
                )
            })
    }

    fn search_header(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let focused = !self.busy && self.query.read(cx).focus_handle(cx).is_focused(window);
        let editor = design::input(&self.query)
            .command_search(self.text_scale)
            .cleanable(true)
            .disabled(self.busy)
            .aria_label("搜索剪贴板历史，可搜索内容、来源应用或文件路径");
        let compact = window.viewport_size().width < px(600.) * self.text_scale;
        let inset = if compact {
            design::ROW_PADDING_X
        } else {
            design::CARD_PADDING
        };
        let gap = if compact {
            design::space::ZERO
        } else {
            design::space::XXS
        };
        // Keep the whole drag target outside the editor. The shared Small input
        // insets its text by 8 DIP, including when the clear button is visible.
        let text_start = inset.pixels()
            + design::COMPACT_HEIGHT.pixels()
            + gap.pixels()
            + design::space::SM.pixels();
        let drag_hint = if self.busy || self.multi {
            "拖动可移动窗口"
        } else if self.pinned_only {
            "拖动可移动窗口，右键收起操作并取消固定筛选"
        } else if self.filter_actions {
            "拖动可移动窗口，右键收起固定筛选和多选操作"
        } else {
            "拖动可移动窗口，右键显示「仅看固定」和「多选」"
        };
        let handle = div()
            .id("clipboard-drag")
            .flex()
            .items_center()
            .pl(design::space::SM)
            .flex_shrink_0()
            .w(design::COMPACT_HEIGHT)
            .h(design::CONTROL_HEIGHT)
            .cursor(CursorStyle::OpenHand)
            .tooltip(move |w, cx| design::tooltip(drag_hint, w, cx))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, e, w, cx| {
                    lesportal_ui::begin_floating_drag(e, w);
                    if !v.busy {
                        v.query.read(cx).focus_handle(cx).focus(w, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|v, _, w, cx| {
                    if !v.busy && !v.multi {
                        v.toggle_filter_actions(w, cx);
                        cx.notify();
                    }
                }),
            )
            .child(
                design::sized_icon(kit_icon(IconName::Search), design::ACTION_ICON_SIZE)
                    .text_color(cx.theme().muted_foreground),
            );
        let search = design::inline_row()
            .relative()
            .flex_1()
            .gap(gap)
            .pl(inset)
            .py(design::panel_header_padding(window))
            .child(handle)
            .child(div().flex_1().min_w_0().child(editor))
            .when(focused, |row| {
                row.child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left(text_start)
                        .right_0()
                        .h(design::HAIRLINE)
                        .rounded_full()
                        .bg(cx.theme().ring),
                )
            });
        // Keep the editor's clear action and focus underline separate from window dismissal.
        design::inline_row()
            .relative()
            .gap(design::COMPACT_INSET)
            .pr(design::CARD_PADDING)
            .flex_shrink_0()
            .child(design::panel_divider(cx).absolute().left_0().bottom_0())
            .child(search)
            .child(design::media::divider(design::space::ZERO, cx).flex_none())
            .child(self.panel_icon(
                "clipboard-close",
                IconName::Close,
                "关闭剪贴板历史",
                None,
                cx,
                |v, w, cx| {
                    if matches!(v.page, Page::History) && !v.closing && !v.awaiting_host {
                        v.cancel(w, cx);
                    }
                },
            ))
    }

    fn panel_icon(
        &self,
        id: &'static str,
        icon: IconName,
        name: &'static str,
        label: Option<&'static str>,
        cx: &mut Context<Self>,
        action: fn(&mut Self, &mut Window, &mut Context<Self>),
    ) -> Button {
        let button = match label {
            Some(label) => design::tool_button(id).label(label),
            None => design::icon_button(id),
        };
        button
            .icon(kit_icon(icon))
            .accessibility_label(name)
            .tooltip(name)
            .tab_stop(true)
            .disabled(self.busy)
            .on_click(cx.listener(move |v, _, w, cx| {
                if !v.busy {
                    action(v, w, cx);
                    cx.notify();
                }
            }))
    }

    fn categories(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let categories = [
            (None, "全部", IconName::ClipboardList),
            (Some(Kind::Text), "文本", IconName::FileText),
            (Some(Kind::Image), "图片", IconName::Image),
            (Some(Kind::Files), "文件", IconName::Files),
            (Some(Kind::Link), "链接", IconName::Link),
        ];
        let size = window.viewport_size();
        let actions = self.filter_actions || self.multi;
        let compact = size.width <= px(if actions { 600. } else { 450. }) * self.text_scale;
        let short = size.height <= px(410.);
        let height = if short {
            design::COMPACT_HEIGHT.pixels()
        } else if compact {
            design::CONTROL_HEIGHT.pixels()
        } else {
            design::CONTROL_HEIGHT.pixels() + design::COMPACT_INSET.pixels()
        };
        let mut tabs = design::tab_bar("clipboard-categories")
            .when(!compact && !short, |tabs| tabs.large())
            .w_full()
            .flex_shrink_0()
            .px(if compact {
                design::LIST_INSET
            } else {
                design::space::XL
            });
        for (index, (kind, title, icon)) in categories.into_iter().enumerate() {
            let current = self.kind == kind;
            let hovered = window.use_keyed_state(("clipboard-type-hover", index), cx, |_, _| false);
            let quiet = !self.busy && !current && !*hovered.read(cx);
            // Kit's Tab::icon replaces its label. Keep both inside one tab so
            // the shared control still owns focus, activation and the underline.
            let label = design::auxiliary(design::inline_row(), 1.)
                .px(design::COMPACT_INSET)
                .when(quiet, |row| row.text_color(cx.theme().muted_foreground))
                .when(!compact, |row| {
                    row.child(design::sized_icon(
                        kit_icon(icon),
                        design::DISCLOSURE_ICON_SIZE,
                    ))
                })
                .child(title);
            tabs = tabs.when(current, |tabs| tabs.selected_index(index)).child(
                design::tab_with_disabled("", current, self.busy)
                    .aria_label(title)
                    .min_h(height)
                    .when(compact, |tab| tab.flex_1())
                    .child(label)
                    // Listen on the whole tab so the glyph and title brighten together.
                    .on_hover(move |inside, _, cx| {
                        hovered.update(cx, |state, cx| {
                            *state = *inside;
                            cx.notify();
                        });
                    })
                    .on_click(cx.listener(move |v, event: &ClickEvent, w, cx| {
                        if v.busy || !matches!(v.page, Page::History) {
                            return;
                        }
                        if v.kind != kind {
                            v.select_kind(kind, cx);
                        }
                        if !matches!(event, ClickEvent::Keyboard(_)) {
                            v.query.read(cx).focus_handle(cx).focus(w, cx);
                        }
                        cx.notify();
                    })),
            );
        }
        design::field()
            .id("clipboard-filters")
            .role(Role::Group)
            .aria_label("按类型筛选")
            .flex_shrink_0()
            .child(tabs.when(actions, |tabs| tabs.suffix(self.filter_tools(compact, cx))))
            .on_key_down(cx.listener(|v, event: &KeyDownEvent, w, cx| {
                if !v.busy && event.keystroke.key == "down" && !event.keystroke.modifiers.modified()
                {
                    v.query.read(cx).focus_handle(cx).focus(w, cx);
                    cx.stop_propagation();
                    w.prevent_default();
                }
            }))
    }

    fn filter_tools(&self, compact: bool, cx: &mut Context<Self>) -> Div {
        let pinned = self.panel_icon(
            "pinned",
            if self.pinned_only {
                IconName::PinOff
            } else {
                IconName::Pin
            },
            if self.pinned_only {
                "取消固定筛选"
            } else {
                "仅看固定"
            },
            (!compact).then_some("仅看固定"),
            cx,
            |v, w, cx| {
                // Multi-select can also be entered directly with Insert.
                v.filter_actions = true;
                v.pinned_only = !v.pinned_only;
                v.select_kind(v.kind, cx);
                v.query.read(cx).focus_handle(cx).focus(w, cx);
            },
        );
        let multi = self.panel_icon(
            "multi",
            if self.multi {
                IconName::ListX
            } else {
                IconName::ListChecks
            },
            if self.multi { "结束多选" } else { "多选" },
            (!compact).then_some(if self.multi { "取消" } else { "多选" }),
            cx,
            |v, w, cx| v.set_multi(!v.multi, w, cx),
        );
        design::inline_row()
            .flex_shrink_0()
            .gap(design::COMPACT_INSET)
            .child(design::filter_control(pinned, self.pinned_only, cx))
            .child(design::filter_control(multi, self.multi, cx))
    }

    fn empty_history(&self, cx: &mut Context<Self>) -> Div {
        // Empty-state text and controls belong to the displayed result, too.
        let filtered = self.result_filtered;
        let (icon, message) = if matches!(self.list, ListRead::Failed(_) | ListRead::Disconnected) {
            (IconName::CircleAlert, "历史列表尚未载入")
        } else if matches!(self.list, ListRead::Loading(None)) {
            (IconName::ClipboardList, "正在读取历史…")
        } else if filtered {
            (IconName::SearchX, "没有匹配的记录")
        } else if !self.status.authorized {
            (
                IconName::CirclePause,
                "请在插件页开启后台运行，以记录新内容",
            )
        } else if self.status.paused {
            (IconName::CirclePause, "记录已暂停，可在插件页恢复")
        } else if !self.status.listening {
            (IconName::CircleAlert, "记录未启动，可在插件页重试")
        } else {
            (
                IconName::ClipboardList,
                "还没有记录，复制一段文字后再来查看",
            )
        };
        let pending = self.list.previous().is_some();
        let action = if (matches!(self.list, ListRead::Ready) || pending) && filtered {
            Some(
                self.control("reset-filters", "清除搜索和筛选", cx, |v, w, cx| {
                    if !matches!(v.list, ListRead::Ready) {
                        return;
                    }
                    v.pinned_only = false;
                    v.text.clear();
                    v.query.update(cx, |query, cx| query.set_value("", w, cx));
                    v.select_kind(None, cx);
                    v.query.read(cx).focus_handle(cx).focus(w, cx);
                })
                .disabled(self.busy || pending),
            )
        } else {
            None
        };
        design::field()
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .text_color(cx.theme().muted_foreground)
            .child(design::sized_icon(kit_icon(icon), design::HEADER_ICON_SIZE))
            .child(design::auxiliary(Label::new(message), self.text_scale).whitespace_normal())
            .children(action)
    }

    fn multi_actions(&self, compact: bool, hidden: usize, cx: &mut Context<Self>) -> Div {
        let count = self.marks.len();
        let summary = if self.paging.revision.is_some() && self.debounce.is_none() && hidden > 0 {
            format!("已选 {count} 项 · 筛选外 {hidden} 项")
        } else {
            format!("已选 {count} 项")
        };
        let auto = self.status.auto_paste;
        let label = if auto { "合并粘贴" } else { "合并复制" };
        let actions = design::filters()
            .ml_auto()
            .justify_end()
            .when(auto, |actions| {
                actions.child(
                    self.control(
                        "copy-marks",
                        if compact { "仅复制" } else { "合并复制" },
                        cx,
                        |v, w, _| v.use_items(false, true, w),
                    )
                    .disabled(self.busy || count == 0 || self.list.previous().is_some()),
                )
            })
            .child(
                self.control("combine", label, cx, |v, w, _| v.use_items(false, false, w))
                    .primary()
                    .tooltip("Enter 按勾选顺序合并，文字转为纯文本")
                    .disabled(self.busy || count == 0 || self.list.previous().is_some()),
            );
        design::actions()
            .w_full()
            .flex_shrink_0()
            .px(design::space::XL)
            .pt(design::COMPACT_INSET)
            .child(design::caption(Label::new(summary), self.text_scale))
            .child(actions)
    }
}
