//! Inspection workspace. Counts always describe the scan, independent of view filters.
use super::{render::*, *};
use crate::presentation::{Art, art, short_name, size_label};
use d::{Disableable, RelationColors, RelationStyle};
use gpui_kit::{
    assets::IconName,
    component::{ActiveTheme, button::ButtonVariants, menu::DropdownMenu},
};
use lesportal_ui::{design, kit_icon};

#[derive(Default)]
struct Stats {
    processes: usize,
    resources: usize,
    shared: usize,
    headline: String,
    emphasis: String,
}

impl Stats {
    fn from_scan(s: &Scan) -> Self {
        let mut users = HashSet::new();
        let mut paths = HashMap::new();
        for lock in &s.locks {
            let key = instance(lock);
            users.insert(key);
            let (first, shared) = paths.entry(&lock.path).or_insert((key, false));
            *shared |= *first != key;
        }
        let processes = users.len();
        let resources = paths.len();
        let shared = paths.values().filter(|(_, many)| *many).count();
        let mut stats = Self {
            processes,
            resources,
            shared,
            ..Self::default()
        };
        if resources == 0 {
            stats.headline = if s.issues.is_empty() {
                "未检测到占用"
            } else {
                "已检查的范围内未发现占用"
            }
            .into();
            return stats;
        }
        let own = paths.contains_key(&s.target);
        let children = resources - usize::from(own);
        let videos = s.is_dir
            && children != 0
            && s.locks
                .iter()
                .filter(|l| l.path != s.target)
                .all(|l| Art::for_lock(l) == Art::Video);
        let noun = if videos {
            "视频"
        } else if s
            .locks
            .iter()
            .any(|l| l.kind == Kind::Directory && l.path != s.target)
        {
            "资源"
        } else {
            "文件"
        };
        let what = if !s.is_dir {
            "此文件".to_owned()
        } else if children == 0 {
            "此文件夹".to_owned()
        } else {
            format!(
                "{} {children} 个{noun}",
                if own {
                    "此文件夹及其中的"
                } else {
                    "文件夹内的"
                }
            )
        };
        stats.headline = format!("{processes} 个进程正在使用{what}");
        if shared > 0 && s.is_dir {
            let unit = if paths.get(&s.target).is_some_and(|(_, multi)| *multi) {
                "资源"
            } else {
                noun
            };
            stats.emphasis = format!("，{shared} 个{unit}被共同占用");
        }
        stats
    }
}

impl Unlocker {
    fn header(&self, target: &Path, stats: &Stats, stack: bool, cx: &Context<Self>) -> Div {
        let idle = self.idle();
        let path = target.display().to_string();
        let image = if self.data.as_ref().is_some_and(|s| s.is_dir) {
            Art::Folder
        } else {
            Art::for_path(target)
        };
        let title = d::compact_field()
            .min_w_0()
            .flex_1()
            .child(d::page_title(div().truncate(), 1.).child(name(target)))
            .child(
                d::inline_row()
                    .child(
                        d::caption(div().truncate(), 1.)
                            .text_color(cx.theme().muted_foreground)
                            .child(path.clone()),
                    )
                    .child(
                        d::icon_button("copy-target")
                            .icon(kit_icon(IconName::Copy))
                            .tab_stop(true)
                            .accessibility_label("复制目标路径")
                            .tooltip("复制目标路径")
                            .on_click(cx.listener(move |v, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(path.clone()));
                                v.notice = Some((Tone::Success, "已复制目标路径。".into()));
                                cx.notify()
                            })),
                    ),
            )
            .when(!stats.headline.is_empty(), |item| {
                item.child(
                    d::actions()
                        .gap(lesportal_ui::design::space::ZERO)
                        .child(d::body(div(), 1.).child(stats.headline.clone()))
                        .when(!stats.emphasis.is_empty(), |row| {
                            row.child(
                                d::medium_body(div(), 1.)
                                    .text_color(RelationColors::new(cx).accent.color())
                                    .child(stats.emphasis.clone()),
                            )
                        }),
                )
            });
        let info = d::inline_row()
            .gap(design::GROUP_GAP)
            .when(!stack, |i| i.flex_1())
            .child(art(image, if stack { 40. } else { 52. }, cx))
            .child(title);
        let mut actions = d::actions().flex_none();
        if self.cancel.is_some() {
            actions = actions.child(tool("stop", "停止检查", true, cx, |v, w, cx| {
                v.back(w, cx)
            }));
        } else {
            actions = actions.child(
                icon_tool(
                    "another",
                    "更换目标",
                    IconName::FolderOpen,
                    idle,
                    cx,
                    |v, w, cx| v.home(w, cx),
                )
                .ghost(),
            );
            if self.allowed && self.data.as_ref().is_some_and(|s| s.identity.1 != 0) {
                let owner = cx.weak_entity();
                actions = actions.child(
                    d::window_button("original-actions")
                        .outline()
                        .label("处理目标")
                        .tab_stop(true)
                        .disabled(!idle)
                        .dropdown_caret(true)
                        .dropdown_menu(move |mut menu, _, _| {
                            for edit in [Edit::Rename, Edit::Move, Edit::Copy, Edit::Recycle] {
                                let owner = owner.clone();
                                menu = menu.item(d::menu_item(edit.title()).on_click(
                                    move |_, w, cx| {
                                        let _ = owner.update(cx, |v, cx| v.form(edit, w, cx));
                                    },
                                ));
                            }
                            menu
                        }),
                );
            }
            actions = actions.child(
                d::window_button("refresh")
                    .primary()
                    .tab_stop(true)
                    .icon(kit_icon(IconName::RefreshCw))
                    .label("重新检查  F5")
                    .disabled(!idle)
                    .on_click(cx.listener(|v, _, _, cx| v.check(false, cx))),
            );
        }
        (if stack { d::field() } else { d::inline_row() })
            .px(design::FIELD_GAP)
            .py(design::COMPACT_INSET)
            .flex_none()
            .child(info)
            .child(actions)
    }

    fn toolbar(&self, s: &Scan, stats: &Stats, cx: &Context<Self>) -> Div {
        let mut views = d::inline_row().flex_none();
        for (map, label, symbol) in [
            (true, "关系图", IconName::Network),
            (false, "列表", IconName::List),
        ] {
            views = views.child(
                d::filter_button(("view", map as usize), map == self.map, cx)
                    .tab_stop(true)
                    .icon(kit_icon(symbol))
                    .label(label)
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if v.map != map {
                            v.diagram = Default::default();
                            v.map = map;
                            v.select_visible();
                            cx.notify()
                        }
                    })),
            );
        }
        let mut filters = d::actions().child(
            d::filter_button("shared", self.filter.shared, cx)
                .icon(kit_icon(IconName::Users))
                .label("共同占用")
                .tab_stop(true)
                .disabled(stats.shared == 0 && !self.filter.shared)
                .tooltip("只显示被多个进程使用的资源")
                .on_click(cx.listener(|v, _, _, cx| {
                    v.filter.shared = !v.filter.shared;
                    v.filter.subset = None;
                    if v.filter.shared {
                        v.selected = None;
                    }
                    v.refilter(cx)
                })),
        );
        if s.is_dir && self.map {
            filters = filters.child(
                d::filter_button("levels", self.deep, cx)
                    .icon(kit_icon(IconName::FolderTree))
                    .tab_stop(true)
                    .label(if self.deep {
                        "收起层级"
                    } else {
                        "展开层级"
                    })
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.deep = !v.deep;
                        v.refilter(cx)
                    })),
            );
            if s.locks.len() > 10 {
                filters = filters.child(
                    d::filter_button("bundles", self.grouped, cx)
                        .label("同类分组")
                        .tab_stop(true)
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.grouped = !v.grouped;
                            v.refilter(cx)
                        })),
                );
            }
        }
        if self.compact {
            filters = filters.child(tool(
                "toggle-detail",
                "详情",
                self.selected.is_some(),
                cx,
                |v, _, cx| {
                    v.detail_only = true;
                    cx.notify()
                },
            ));
        }
        d::actions()
            .justify_between()
            .flex_none()
            .px(design::GROUP_GAP)
            .py(design::FIELD_GAP)
            .border_b(design::HAIRLINE.pixels())
            .border_color(cx.theme().border)
            .child(views)
            .child(
                div().min_w(px(148.)).flex_1().max_w(px(352.)).child(
                    d::input(&self.search)
                        .aria_label("搜索文件、路径、进程或 PID")
                        .prefix(kit_icon(IconName::Search))
                        .cleanable(true),
                ),
            )
            .child(filters)
    }

    fn map_controls(&self, s: &Scan, tight: bool, cx: &Context<Self>) -> Div {
        let mut keys = d::actions().gap(design::GROUP_GAP);
        for (style, active, label) in [
            (RelationStyle::Hierarchy, false, "目录包含"),
            (RelationStyle::Direct, false, "程序使用"),
            (RelationStyle::Indirect, false, "模块加载"),
            (RelationStyle::Direct, true, "当前关联"),
        ] {
            if (style == RelationStyle::Indirect && !s.locks.iter().any(|l| l.kind == Kind::Module))
                || (style == RelationStyle::Hierarchy && !s.is_dir)
            {
                continue;
            }
            keys = keys.child(
                d::inline_row()
                    .child(d::relation_sample(style, active))
                    .child(d::hint(label, cx)),
            );
        }
        let step = |inc: bool| {
            let (id, icon, label, amount) = if inc {
                ("in", IconName::Plus, "放大", 0.1)
            } else {
                ("out", IconName::Minus, "缩小", -0.1)
            };
            let next = (self.zoom + amount).clamp(0.5, 1.7);
            d::icon_button(id)
                .icon(kit_icon(icon))
                .accessibility_label(label)
                .tooltip(label)
                .disabled(self.zoom == next)
                .tab_stop(true)
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.zoom = next;
                    cx.notify()
                }))
        };
        let zoom = d::inline_row()
            .flex_none()
            .child(step(false))
            .child(
                tool(
                    "zoom",
                    format!("{:.0}%", self.zoom * 100.),
                    true,
                    cx,
                    |v, _, cx| {
                        v.zoom = 1.;
                        cx.notify()
                    },
                )
                .ghost()
                .tooltip("重置为 100%"),
            )
            .child(step(true))
            .child(
                icon_tool(
                    "fit",
                    if tight { "适应" } else { "适应窗口" },
                    IconName::Scan,
                    true,
                    cx,
                    |v, _, cx| {
                        v.zoom = v.diagram.fit_zoom();
                        v.diagram.reset();
                        cx.notify()
                    },
                )
                .ghost()
                .tooltip("适应窗口 · Ctrl + 滚轮缩放"),
            );
        d::actions()
            .justify_between()
            .flex_none()
            .border_t(design::HAIRLINE.pixels())
            .border_color(cx.theme().border)
            .px(design::GROUP_GAP)
            .py(design::COMPACT_INSET)
            .when(!tight, |row| row.child(keys))
            .child(zoom)
    }

    fn table(&self, s: &Scan, rows: &[usize], cx: &Context<Self>) -> AnyElement {
        let mut body = d::compact_field();
        let selected = self.related(rows).into_iter().collect::<HashSet<_>>();
        let mut users = HashMap::<_, HashSet<_>>::new();
        for l in &s.locks {
            users.entry(&l.path).or_default().insert(instance(l));
        }
        for &i in rows.iter().skip(self.page * PAGE).take(PAGE) {
            let l = &s.locks[i];
            let key = format!("{} · {} · {}", l.path.display(), program(l), kind(l));
            let meta = if l.kind == Kind::Directory {
                "目录本身".to_owned()
            } else {
                format!(
                    "{}{}",
                    size_label(l)
                        .map(|size| format!("{size} · "))
                        .unwrap_or_default(),
                    if users[&l.path].len() > 1 {
                        "共同占用"
                    } else {
                        "1 个进程"
                    }
                )
            };
            let cell = |image, title: String, info: String| {
                d::inline_row().flex_1().child(art(image, 28., cx)).child(
                    d::compact_field()
                        .flex_1()
                        .child(d::medium_body(div().truncate(), 1.).child(title))
                        .child(
                            d::caption(div().truncate(), 1.)
                                .text_color(cx.theme().muted_foreground)
                                .child(info),
                        ),
                )
            };
            body = body.child(
                d::list_row(("relation", i), selected.contains(&i), false, cx)
                    .focusable()
                    .tab_stop(true)
                    .accessibility_label(key)
                    .child(
                        d::inline_row()
                            .w_full()
                            .child(cell(Art::for_lock(l), short_name(&l.path, &s.locks), meta))
                            .child(cell(
                                Art::process(l),
                                l.name.clone(),
                                format!("PID {}", l.pid),
                            ))
                            .child(d::hint(kind(l), cx))
                            .child(icon(IconName::ChevronRight)),
                    )
                    .on_click(cx.listener(move |v, _, _, cx| v.select(i, Scope::Edge, cx))),
            );
        }
        d::field()
            .size_full()
            .min_h_0()
            .p(design::FIELD_GAP)
            .child(div().min_h_0().flex_1().child(scroll("records", body)))
            .child(pages(self.page, rows.len(), false, cx))
            .into_any_element()
    }

    fn status(&self, stats: &Stats, cx: &Context<Self>) -> Div {
        let mut bar = d::actions()
            .flex_none()
            .justify_between()
            .px(design::FIELD_GAP);
        if let Some(s) = &self.data {
            let (mark, status) = if s.issues.is_empty() {
                (
                    div()
                        .text_color(cx.theme().success)
                        .child(icon(IconName::CircleCheck)),
                    if s.elevated {
                        "管理员复查完成"
                    } else {
                        "检查完成"
                    },
                )
            } else {
                (
                    div()
                        .text_color(cx.theme().warning)
                        .child(icon(IconName::CircleAlert)),
                    "检查不完整",
                )
            };
            let counts = format!(
                "已检查 {} 项   ·   {} 个相关资源   ·   {} 个进程   ·   {} 组关联",
                s.files_checked,
                stats.resources,
                stats.processes,
                s.locks.len()
            );
            bar = bar.child(
                d::actions()
                    .gap(design::GROUP_GAP)
                    .child(
                        d::inline_row()
                            .child(mark)
                            .child(d::caption(div(), 1.).child(status)),
                    )
                    .child(d::hint(counts, cx)),
            );
        }
        if !self.allowed {
            bar = bar.child(d::hint("仅可查看 · 主程序未授权处理操作", cx));
        } else if self.data.as_ref().is_some_and(|s| s.identity.1 == 0) {
            bar = bar.child(d::hint("无法核实目标身份，已停用文件操作", cx));
        }
        if self.allowed && !self.data.as_ref().is_some_and(|s| s.elevated) {
            bar = bar.child(
                icon_tool(
                    "admin",
                    "管理员复查",
                    IconName::Shield,
                    self.idle(),
                    cx,
                    |v, w, cx| v.prepare(Intent::Admin, w, cx),
                )
                .ghost(),
            );
        }
        bar
    }

    pub(super) fn results(&mut self, w: &Window, cx: &mut Context<Self>) -> AnyElement {
        let scale = lesportal_ui::system_text_scale().max(1.);
        let width = f32::from(w.viewport_size().width);
        let height = f32::from(w.viewport_size().height);
        let compact_width = width / scale < 800.;
        let mut min_height = if compact_width { 625. } else { 496. };
        if self.filter.active() {
            min_height += 44.;
        }
        if self.deep && self.map {
            min_height += 34.;
        }
        if self.data.as_ref().is_some_and(|s| !s.issues.is_empty()) {
            min_height += 52.;
        }
        min_height *= scale;
        let allowance = if self.issue.is_some() || self.notice.is_some() {
            112.
        } else {
            58.
        };
        let body = self.workspace(w, cx);
        if height - allowance < min_height {
            return scroll("short-window", body.h(px(min_height)).flex_none());
        }
        body.into_any_element()
    }

    fn workspace(&mut self, w: &Window, cx: &mut Context<Self>) -> Div {
        let target = self.target.as_deref().unwrap();
        let width = f32::from(w.viewport_size().width);
        let scale = lesportal_ui::system_text_scale();
        let effective = width / scale.max(1.);
        self.compact = effective < 1010.;
        self.detail_only &= self.compact;
        let stats = self
            .data
            .as_ref()
            .filter(|_| self.idle())
            .map(Stats::from_scan)
            .unwrap_or_default();
        let mut page = d::field().size_full().min_h_0().child(self.header(
            target,
            &stats,
            effective < 800.,
            cx,
        ));
        if self.cancel.is_some() || self.acting {
            return page.child(d::feedback_row(
                Tone::Information,
                if self.acting {
                    "正在核对并执行操作，请稍候…"
                } else {
                    "正在检查目标和使用它的进程…"
                },
                1.,
                cx,
            ));
        }
        let Some(s) = &self.data else {
            return page.child(self.status(&stats, cx));
        };
        let rows = self.visible();
        let colors = RelationColors::new(cx);
        if let Some(problem) = s.issues.first() {
            let issue = if self.compact {
                problem.clone()
            } else {
                s.issues.join(" ")
            };
            page = page.child(d::feedback_row(Tone::Warning, issue, 1., cx));
        }
        let status = self.status(&stats, cx);
        let side_width = if self.compact {
            0.
        } else {
            (width * 0.27).clamp(344., 426.)
        };
        let board_width = width - side_width - if self.compact { 26. } else { 36. };
        let side = d::group_card(w, cx)
            .pr(design::COMPACT_INSET)
            .bg(colors.panel.color())
            .min_h_0()
            .overflow_hidden()
            .when(self.compact, |d| d.flex_1())
            .when(!self.compact, |d| d.w(px(side_width)).flex_none())
            .child(scroll("inspector", self.details(s, &rows, w, cx)));
        if self.compact && (self.detail_only || s.locks.is_empty()) {
            if self.detail_only {
                page = page.child(
                    d::inline_row().child(
                        icon_tool(
                            "back-to-map",
                            "返回检查结果",
                            IconName::ArrowLeft,
                            true,
                            cx,
                            |v, w, cx| {
                                v.focus.focus(w, cx);
                                v.detail_only = false;
                                cx.notify()
                            },
                        )
                        .ghost(),
                    ),
                );
            }
            return page.child(side).child(status);
        }
        let mut left = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .rounded(design::CARD_RADIUS)
            .border(design::HAIRLINE.pixels())
            .border_color(cx.theme().border)
            .bg(colors.panel.color())
            .overflow_hidden();
        if !s.locks.is_empty() {
            left = left.child(self.toolbar(s, &stats, cx));
        }
        if self.deep && self.map && s.is_dir {
            let path = self
                .selected
                .and_then(|i| s.locks.get(i))
                .map(|l| l.path.as_path())
                .filter(|p| *p != target)
                .and_then(Path::parent)
                .unwrap_or(target);
            let crumbs = path
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("  ›  ");
            left = left.child(
                d::inline_row()
                    .px(design::GROUP_GAP)
                    .py(design::COMPACT_INSET)
                    .child(icon(IconName::FolderTree))
                    .child(
                        d::caption(div().truncate(), 1.)
                            .text_color(cx.theme().muted_foreground)
                            .child(crumbs),
                    ),
            );
        }
        if self.filter.active() {
            let scope = if self.filter.subset.is_some() {
                "已聚焦"
            } else if self.filter.shared {
                "共同占用"
            } else {
                "搜索结果"
            };
            left = left.child(
                d::inline_row()
                    .flex_none()
                    .justify_between()
                    .px(design::GROUP_GAP)
                    .py(design::COMPACT_INSET)
                    .bg(colors.tint.color())
                    .child(
                        d::caption(div(), 1.)
                            .text_color(colors.accent.color())
                            .child(format!(
                                "{scope}   ·   {} / {} 组关联",
                                rows.len(),
                                s.locks.len()
                            )),
                    )
                    .child(
                        icon_tool(
                            "clear",
                            "恢复全部",
                            IconName::Close,
                            true,
                            cx,
                            |v, w, cx| v.clear_filters(w, cx),
                        )
                        .ghost(),
                    ),
            );
        }
        let view = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(colors.canvas.color());
        if rows.is_empty() {
            let (symbol, title) = if !s.locks.is_empty() {
                (IconName::SearchX, "当前筛选没有匹配项")
            } else if s.issues.is_empty() {
                (IconName::CircleCheck, "未检测到占用")
            } else {
                (IconName::CircleAlert, "已检查的范围内未发现占用")
            };
            left = left.child(
                view.flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(design::GROUP_GAP)
                    .child(icon(symbol))
                    .child(heading(title))
                    .when(self.filter.active(), |d| {
                        d.child(tool("show-all", "恢复全部", true, cx, |v, w, cx| {
                            v.clear_filters(w, cx)
                        }))
                    }),
            );
        } else if self.map {
            let chart = graph::graph(
                target,
                &s.locks,
                &rows,
                self.selected,
                self.scope,
                self.zoom,
                self.deep,
                self.grouped,
                scale,
                &mut self.diagram,
                cx,
            );
            left = left.child(view.child(chart)).child(self.map_controls(
                s,
                board_width / scale.max(1.) < 610.,
                cx,
            ));
        } else {
            left = left.child(view.child(self.table(s, &rows, cx)));
        }
        let split = div()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .gap(design::GROUP_GAP)
            .child(left)
            .when(!self.compact, |d| d.child(side));
        page.child(split).child(status)
    }
}
