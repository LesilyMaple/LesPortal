//! The row opens the editor. Run and overflow actions have their own hit targets.
use super::{Embedded, PAGE_SIZE};
use crate::{
    model::Source,
    ui::{
        Entry, TRUNCATED_DEFINITION,
        editor::{Editor, Navigation},
        shortcut::chord_caps,
    },
};
use gpui_kit::{
    assets::IconName,
    component::{ActiveTheme, Sizable, button::ButtonVariants, label::Label},
    prelude::*,
    *,
};
use lesportal_ui::{
    ScrollContainer,
    design::{self, Disableable, field as column, inline_row as row},
    kit_icon,
};

fn read_only(item: &Entry) -> bool {
    item.pending.iter().any(|why| why == TRUNCATED_DEFINITION)
}

// Keep the drive and file name in a long path error. The tooltip and editor
// retain the complete location, and unrelated diagnostic text stays intact.
fn short_location(message: &str) -> Option<String> {
    let (prefix, rest) = message.split_once('「')?;
    let (path, suffix) = rest.rsplit_once('」')?;
    let file = std::path::Path::new(path).file_name()?.to_str()?;
    if path.chars().count() <= 36 || path.len() <= file.len() + 8 {
        return None;
    }
    let start: String = path.chars().take(3).collect();
    Some(format!("{prefix}「{start}…\\{file}」{suffix}"))
}

impl Embedded {
    pub(super) fn scroll_toolbar(&self, w: &Window) -> bool {
        w.viewport_size().height < px(540.) * self.text_scale
            || (self.hooks.content_width)(w) < px(600.) * self.text_scale
    }

    pub(super) fn needs_configuration(&self, item: &Entry) -> bool {
        !read_only(item) && (!item.pending.is_empty() || !self.health.for_entry(item).is_empty())
    }

    pub(super) fn matches_list(&self, item: &Entry, query: &str) -> bool {
        (!self.pending_only || self.needs_configuration(item))
            && (query.is_empty() || item.script.name.to_lowercase().contains(query))
    }

    fn filter_pending(&mut self, pending: bool, cx: &App) {
        self.pending_only = pending;
        self.page = 0;
        self.list_scroll.read(cx).scroll_to_item(0);
    }
}

impl Editor {
    fn list_toolbar(&self, e: &Embedded, count: usize, w: &Window, cx: &mut Context<Self>) -> Div {
        let scale = e.text_scale;
        let total = self.entries.len();
        let counter = if count == total {
            total.to_string()
        } else {
            format!("{count} / {total}")
        };
        let title = row()
            .flex_none()
            .child(design::card_title(Label::new("我的动作"), scale))
            .child(design::count_badge(counter, scale, cx));
        let mut actions = design::actions().justify_end();
        if total == 0 {
            actions = actions.child(self.import_button(cx));
        }
        actions = actions.child(self.new_action_menu("create-script-action", cx));
        let mut tools = design::group().flex_none();
        if total == 0 {
            tools = tools.child(design::form_row().flex_wrap().child(title).child(actions));
        } else {
            actions = actions.child(self.transfer_menu(cx));
            let pending = self
                .entries
                .iter()
                .filter(|item| e.needs_configuration(item))
                .count();
            let mut filters = row().flex_1().child(
                div().min_w_0().flex_1().max_w(px(280.) * scale).child(
                    design::input(&e.query)
                        .prefix(
                            kit_icon(IconName::Search)
                                .size(design::space::LG)
                                .text_color(cx.theme().muted_foreground),
                        )
                        .cleanable(true)
                        .aria_label("搜索动作名称"),
                ),
            );
            if pending > 0 || e.pending_only {
                let label = format!("待配置 {pending}");
                filters = filters.child(
                    design::filter_button("scripts-pending", e.pending_only, cx)
                        .icon(kit_icon(IconName::CircleAlert).text_color(cx.theme().warning))
                        .label(label)
                        .tooltip(if e.pending_only {
                            "取消待配置筛选"
                        } else {
                            "只看待配置动作"
                        })
                        .tab_stop(true)
                        .on_click(cx.listener(|v, _, _, cx| {
                            if let Some(e) = &mut v.embedded {
                                e.filter_pending(!e.pending_only, cx);
                                cx.notify();
                            }
                        })),
                );
            }
            if (e.hooks.content_width)(w) >= px(720.) * scale {
                tools = tools.child(
                    row()
                        .gap(design::GROUP_GAP)
                        .child(title)
                        .child(filters)
                        .child(actions),
                );
            } else {
                tools = tools
                    .child(design::form_row().flex_wrap().child(title).child(actions))
                    .child(filters.flex_none());
            }
        }
        tools
            .when(self.needs_sync, |bar| bar.child(self.retry_sync_button(cx)))
            .when(!self.notice.is_empty(), |bar| {
                bar.child(design::muted(self.notice.clone(), scale, cx))
            })
    }

    pub(super) fn embedded_list(&self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let e = self.embedded.as_ref().unwrap();
        let query = e.query.read(cx).value().trim().to_lowercase();
        let rows: Vec<_> = self
            .entries
            .iter()
            .filter(|item| e.matches_list(item, &query))
            .collect();
        let pages = rows.len().div_ceil(PAGE_SIZE);
        let current = e.page.min(pages.saturating_sub(1));
        let toolbar = self.list_toolbar(e, rows.len(), w, cx);
        let mut page = column().size_full().min_h_0().gap(design::space::LG);
        // A row remains one direct scroll child even when its controls wrap.
        let mut viewport = column()
            .gap_0()
            .min_h_0()
            .flex_initial()
            .pr(design::SCROLL_GUTTER)
            .id("embedded-script-list");
        if e.scroll_toolbar(w) {
            viewport = viewport.child(toolbar.mb(design::GROUP_GAP));
        } else {
            page = page.child(toolbar.pr(design::SCROLL_GUTTER));
        }
        if rows.is_empty() {
            let (title, help) = if self.entries.is_empty() {
                (
                    "创建第一个动作",
                    "从「新建动作」选择类型，或导入本地脚本和动作包。",
                )
            } else if e.pending_only && query.is_empty() {
                ("没有待配置的动作", "清除筛选后可查看全部动作。")
            } else {
                ("没有匹配的动作", "换个名称试试，或清除筛选查看全部动作。")
            };
            viewport = viewport.child(
                design::group_card(w, cx)
                    .flex_none()
                    .items_center()
                    .py(design::space::LG * 2.)
                    .child(design::section_title(title, e.text_scale))
                    .child(design::muted(help, e.text_scale, cx))
                    .when(!self.entries.is_empty(), |empty| {
                        empty.child(
                            self.button("scripts-clear-filters")
                                .outline()
                                .tab_stop(true)
                                .label("清除筛选")
                                .on_click(cx.listener(|v, _, w, cx| {
                                    if let Some(e) = &mut v.embedded {
                                        e.filter_pending(false, cx);
                                        e.query.update(cx, |query, cx| query.set_value("", w, cx));
                                        e.query.focus_handle(cx).focus(w, cx);
                                        cx.notify();
                                    }
                                })),
                        )
                    }),
            );
        }
        let visible = &rows[current * PAGE_SIZE..rows.len().min((current + 1) * PAGE_SIZE)];
        for (index, entry) in visible.iter().enumerate() {
            let segment = design::ListSegment {
                first: index == 0,
                last: index + 1 == visible.len(),
            };
            viewport = viewport.child(
                column()
                    .flex_none()
                    .child(self.embedded_row(entry, segment, w, cx)),
            );
        }
        if pages > 1 {
            let turn = |id: &'static str, label: &'static str, destination: Option<usize>| {
                self.button(id)
                    .outline()
                    .small()
                    .label(label)
                    .tab_stop(true)
                    .disabled(destination.is_none())
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if let (Some(e), Some(p)) = (&mut v.embedded, destination) {
                            e.page = p;
                            e.list_scroll.read(cx).scroll_to_item(0);
                            cx.notify();
                        }
                    }))
            };
            viewport = viewport.child(
                design::actions()
                    .flex_none()
                    .justify_center()
                    .py(design::ROW_PADDING_Y)
                    .child(turn("script-prev", "上一页", current.checked_sub(1)))
                    .child(design::muted(
                        format!("第 {} / {pages} 页", current + 1),
                        e.text_scale,
                        cx,
                    ))
                    .child(turn(
                        "script-next",
                        "下一页",
                        (current + 1 < pages).then_some(current + 1),
                    )),
            );
        }
        let list =
            ScrollContainer::tracked_vertical("embedded-script-list", &e.list_scroll, viewport, cx)
                .with_subtle_scrollbar();
        // Let the page shrink the viewport itself when the rows exceed the available height.
        page.child(list)
    }

    fn script_details(&self, item: &Entry, e: &Embedded, cx: &App) -> Div {
        let scale = e.text_scale;
        let script = &item.script;
        let restricted = read_only(item);
        let mut title = row().w_full().child(
            div()
                .id(format!("script-name-{}", item.id))
                .min_w_0()
                .tooltip({
                    let name = script.name.clone();
                    move |w, cx| design::tooltip(name.clone(), w, cx)
                })
                .child(design::section_title(script.name.clone(), scale).truncate()),
        );
        if restricted {
            title = title.child(
                row()
                    .flex_none()
                    .gap(design::COMPACT_INSET)
                    .child(
                        kit_icon(IconName::Lock)
                            .size(design::space::LG)
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child(design::muted("只读", scale, cx)),
            );
        } else if e.needs_configuration(item) {
            title = title.child(
                row()
                    .flex_none()
                    .gap(design::COMPACT_INSET)
                    .child(
                        kit_icon(IconName::CircleAlert)
                            .size(design::space::LG)
                            .text_color(cx.theme().warning),
                    )
                    .child(
                        design::emphasized_auxiliary(Label::new("待配置"), scale)
                            .text_color(cx.theme().warning),
                    ),
            );
        }
        let mut text = design::compact_field().flex_1().child(title);
        if script.source == Source::Shortcut
            && let Some(keys) = script.chord
        {
            text = text.child(
                design::actions()
                    .gap_y(design::COMPACT_INSET)
                    .child(design::muted("发送按键", scale, cx))
                    .child(chord_caps(&keys.to_string(), false, scale, cx)),
            );
        } else {
            let mut meta = vec![script.source.label()];
            if matches!(script.source, Source::Inline | Source::File) {
                meta.push(script.interpreter.label());
            }
            if script.source != Source::Shortcut {
                meta.push(script.mode.label());
            }
            text = text.child(design::muted(meta.join(" · "), scale, cx));
        }
        let mut issues = item.pending.clone();
        for (_, why) in e.health.for_entry(item) {
            if !issues.contains(why) {
                issues.push(why.clone());
            }
        }
        for (index, why) in issues.into_iter().enumerate() {
            if why == TRUNCATED_DEFINITION {
                text = text.child(design::muted(super::READ_ONLY_HINT, scale, cx));
            } else if let Some(compact) = short_location(&why) {
                text = text.child(
                    div()
                        .id(format!("script-issue-{}-{index}", item.id))
                        .min_w_0()
                        .tooltip(move |w, cx| design::tooltip(why.clone(), w, cx))
                        .child(design::muted(compact, scale, cx).text_color(cx.theme().warning)),
                );
            } else {
                text = text.child(design::muted(why, scale, cx).text_color(cx.theme().warning));
            }
        }
        // Older plugins send only a summary. Keep unknown results and truncation notices visible.
        if let Some(r) = self.run_for(&item.id)
            && (r.active
                || !matches!(
                    r.summary.as_str(),
                    "按键已发送" | "已启动应用" | "已打开终端" | "脚本执行完成"
                ))
        {
            text = text.child(design::muted(r.summary.clone(), scale, cx));
        }
        row()
            .w_full()
            .gap(design::GROUP_GAP)
            .when(e.hooks.supports_icons, |line| {
                line.child(self.list_icon(&item.id, script.source, cx))
            })
            .child(text)
    }

    fn script_controls(&self, item: &Entry, e: &Embedded, cx: &mut Context<Self>) -> Div {
        let scale = e.text_scale;
        let locked = self.is_busy() || self.confirmation.is_some();
        let id = item.id.clone();
        let revision = item.revision;
        let script = &item.script;
        let mut controls = design::actions()
            .justify_end()
            .max_w_full()
            .block_mouse_except_scroll()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        if script.elevated && script.source != Source::Shortcut {
            controls = controls.child(
                row()
                    .gap(design::COMPACT_INSET)
                    .flex_none()
                    .id(format!("script-admin-{id}"))
                    .tooltip(|w, cx| design::tooltip("运行时将申请管理员权限", w, cx))
                    .child(
                        kit_icon(IconName::Shield)
                            .size(design::space::LG)
                            .text_color(cx.theme().warning),
                    )
                    .child(
                        design::emphasized_auxiliary(Label::new("管理员"), scale)
                            .text_color(cx.theme().warning),
                    ),
            );
        }
        if let Some(r) = self.run_for(&id).filter(|r| r.active) {
            let execution = r.execution.clone();
            controls = controls.child(
                self.button(format!("stop-script-{id}"))
                    .outline()
                    .label("停止")
                    .tab_stop(true)
                    .disabled(locked)
                    .accessibility_label(format!("停止 {}", script.name))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.stop_run(&execution);
                        cx.notify();
                    })),
            );
        } else if e.needs_configuration(item) {
            controls = controls.child(
                self.button(format!("configure-script-{id}"))
                    .outline()
                    .label("去配置")
                    .tab_stop(true)
                    .disabled(locked)
                    .accessibility_label(format!("配置 {}", script.name))
                    .on_click(cx.listener({
                        let id = id.clone();
                        move |v, _, w, cx| v.navigate(Navigation::Select(id.clone()), w, cx)
                    })),
            );
        } else if !read_only(item) && script.source != Source::Shortcut {
            let invoke = e.hooks.run.clone();
            let label = if script.elevated {
                "以管理员身份运行"
            } else {
                "运行"
            };
            controls = controls.child(
                self.button(format!("run-script-{id}"))
                    .outline()
                    .icon(kit_icon(IconName::Play))
                    .label("运行")
                    .tab_stop(true)
                    .disabled(locked)
                    .accessibility_label(format!("{label} {}", script.name))
                    .on_click({
                        let id = id.clone();
                        move |_, w, cx| invoke(&id, revision, w, cx)
                    }),
            );
        }
        let mut choices = vec!["导出动作包…".to_owned()];
        let native = crate::filenames::native_filename(script).is_some();
        if native {
            choices.push("另存为普通脚本…".into());
        }
        choices.push("删除…".into());
        let more = self.popup(
            self.button(format!("script-menu-{id}"))
                .ghost()
                .icon(kit_icon(IconName::Ellipsis))
                .size(design::CONTROL_HEIGHT)
                .tooltip("更多")
                .accessibility_label(format!("{}的更多操作", script.name)),
            choices,
            None,
            cx,
            move |view, index, w, cx| {
                if view.is_busy() || !view.ready() {
                    return;
                }
                if !view
                    .entries
                    .iter()
                    .any(|entry| entry.id == id && entry.revision == revision)
                {
                    view.notice = "动作已更改或删除，请重新选择。".into();
                    return;
                }
                view.selected = Some(id.clone());
                if index == 0 || (native && index == 1) {
                    view.open_export(index == 1, cx);
                } else {
                    view.revision = revision;
                    view.navigate(Navigation::Delete, w, cx);
                }
            },
        );
        controls.child(more)
    }

    fn embedded_row(
        &self,
        item: &Entry,
        segment: design::ListSegment,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let e = self.embedded.as_ref().unwrap();
        let script = &item.script;
        let id = item.id.clone();
        let threshold = if script.elevated { px(540.) } else { px(460.) };
        let stacked = (e.hooks.content_width)(w) < threshold * e.text_scale
            || e.stack_through
                .is_some_and(|limit| w.viewport_size().width <= limit);
        let details = self.script_details(item, e, cx);
        let controls = self.script_controls(item, e, cx);
        let content = if read_only(item) {
            design::SplitContent::Summary {
                content: details,
                controls: Some(controls),
            }
        } else {
            let locked = self.is_busy() || self.confirmation.is_some();
            let mut label = format!("编辑 {}", script.name);
            if script.source == Source::Shortcut
                && let Some(keys) = script.chord
            {
                label.push_str(&format!("，发送按键 {keys}"));
            } else if script.elevated {
                label.push_str("，管理员");
            }
            if e.needs_configuration(item) {
                label.push_str("，待配置");
            }
            let row = design::list_row(format!("edit-script-{id}"), false, locked, cx)
                .role(Role::Button)
                .accessibility_label(label)
                .child(details)
                .when(!locked, |row| {
                    let row = if self.selected.as_ref() == Some(&id) {
                        row.track_focus(&e.row_focus)
                    } else {
                        row.focusable()
                    };
                    row.tab_stop(true).on_click(cx.listener(move |v, _, w, cx| {
                        cx.stop_propagation();
                        v.navigate(Navigation::Select(id.clone()), w, cx)
                    }))
                });
            design::SplitContent::Details {
                row,
                controls,
                located: false,
            }
        };
        let owner = cx.weak_entity();
        design::split_list_segment(
            design::Surfaces::for_window(w, cx),
            content,
            segment,
            stacked,
            move |window, app| {
                let width = window.viewport_size().width;
                let owner = owner.clone();
                app.defer(move |app| {
                    let _ = owner.update(app, |view, cx| {
                        if let Some(e) = &mut view.embedded
                            && e.stack_through.is_none_or(|limit| width > limit)
                        {
                            e.stack_through = Some(width);
                            cx.notify();
                        }
                    });
                });
            },
            cx,
        )
    }
}
