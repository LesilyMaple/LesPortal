use super::{
    render::{copy, heading, icon, icon_tool, pages, tool},
    *,
};
use crate::presentation::{Art, art, short_name, size_label};
use gpui_kit::{
    assets::IconName,
    component::button::{Button, ButtonVariants},
};

impl Unlocker {
    pub(super) fn details(&self, s: &Scan, rows: &[usize], w: &Window, cx: &Context<Self>) -> Div {
        let mut body = d::group();
        if self.compact && s.issues.len() > 1 {
            body = body.child(d::muted(s.issues[1..].join(" "), 1., cx));
        }
        let Some(i) = self.selected.filter(|i| rows.contains(i)) else {
            let message = if s.locks.is_empty() {
                "已检查的范围内未发现占用。如果文件操作仍然失败，请检查权限和文件属性。"
            } else if rows.is_empty() {
                "没有匹配项。请清除筛选，或尝试搜索进程编号。"
            } else {
                "请选择资源、进程或一组关联查看详情。"
            };
            return body
                .child(heading("目标详情"))
                .child(d::paragraph(s.target.display().to_string()))
                .child(d::muted(message, 1., cx))
                .when(self.filter.active(), |view| {
                    view.child(icon_tool(
                        "restore-details",
                        "返回全部关联",
                        IconName::ArrowLeft,
                        true,
                        cx,
                        |v, w, cx| {
                            v.clear_filters(w, cx);
                            v.detail_only = false;
                        },
                    ))
                });
        };

        // The graph may hide a second user of the same file. Show the complete
        // scan in the inspector and clear filters only when navigating outside.
        let all;
        let indices = if self.filter.active() {
            all = (0..s.locks.len()).collect::<Vec<_>>();
            &all[..]
        } else {
            rows
        };
        let pane = Inspector {
            view: self,
            s,
            w,
            cx,
        };
        let item = &s.locks[i];
        let related = self.related(indices);
        body.child(match self.scope {
            Scope::Edge => pane.relation(i, item),
            Scope::Process => pane.process(item, related),
            Scope::Directory | Scope::File => pane.resource(item, related),
        })
    }
}

struct Inspector<'a, 'app> {
    view: &'a Unlocker,
    s: &'a Scan,
    w: &'a Window,
    cx: &'a Context<'app, Unlocker>,
}

fn role_label(role: Role) -> &'static str {
    match role {
        Role::Protected => "操作受限",
        Role::Shell => "桌面外壳",
        Role::User => "普通程序",
    }
}

fn resource_info(lock: &Lock) -> String {
    let category = match Art::for_lock(lock) {
        Art::Folder => return "目录本身".into(),
        Art::Video => "视频",
        Art::Image => "图片",
        Art::Audio => "音频",
        Art::Spreadsheet => "表格",
        Art::Archive => "压缩包",
        Art::Text => "文档",
        _ if lock.kind == Kind::Module => "模块",
        _ => "文件",
    };
    let mut label = match lock.path.extension().and_then(|ext| ext.to_str()) {
        Some(ext) if !ext.is_empty() && ext.len() <= 8 => {
            format!("{} {category}", ext.to_uppercase())
        }
        _ => category.to_string(),
    };
    if let Some(size) = size_label(lock) {
        label.push_str(" · ");
        label.push_str(&size);
    }
    label
}

impl Inspector<'_, '_> {
    fn title(&self, title: &'static str, tag: &'static str, accent: bool) -> Div {
        let colors = d::RelationColors::new(self.cx);
        d::actions().justify_between().child(heading(title)).child(
            d::count_badge(tag, 1., self.cx).when(accent, |badge| {
                badge
                    .bg(colors.tint.color())
                    .text_color(colors.accent.color())
            }),
        )
    }

    fn identity(&self, image: Art, title: String, meta: String) -> Div {
        d::inline_row()
            .items_start()
            .child(art(image, 40., self.cx))
            .child(
                d::compact_field()
                    .flex_1()
                    .child(d::section_title(title, 1.).whitespace_normal())
                    .child(d::muted(meta, 1., self.cx)),
            )
    }

    fn row(&self, index: usize, scope: Scope, meta: String) -> d::ListRow {
        let lock = &self.s.locks[index];
        let cx = self.cx;
        let (id, image, title, full) = if scope == Scope::Process {
            (
                "owner",
                Art::process(lock),
                lock.name.clone(),
                lock.exe
                    .as_ref()
                    .map_or_else(|| lock.name.clone(), |path| path.display().to_string()),
            )
        } else {
            (
                "resource",
                Art::for_lock(lock),
                short_name(&lock.path, &self.s.locks),
                lock.path.display().to_string(),
            )
        };
        d::inset_row((id, index), cx)
            .focusable()
            .tab_stop(true)
            .accessibility_label(format!("{full} · {meta}"))
            .tooltip(move |w, cx| d::tooltip(full.clone(), w, cx))
            .child(
                d::inline_row()
                    .w_full()
                    .child(art(image, 28., cx))
                    .child(
                        d::compact_field()
                            .flex_1()
                            .child(d::field_label(title).whitespace_normal())
                            .child(d::muted(meta, 1., cx)),
                    )
                    .child(icon(IconName::ChevronRight)),
            )
            .on_click(cx.listener(move |v, _, w, cx| {
                if !v.visible().contains(&index) {
                    v.clear_filters(w, cx);
                }
                v.select(index, scope, cx);
            }))
    }

    fn branch(&self, indices: Vec<usize>) -> Button {
        let focused = self.view.filter.subset.as_ref().is_some_and(|selected| {
            selected.len() == indices.len() && indices.iter().all(|i| selected.contains(i))
        });
        let (label, symbol) = if focused {
            ("返回全部关联", IconName::ArrowLeft)
        } else {
            ("只看这组关联", IconName::Scan)
        };
        icon_tool("branch", label, symbol, true, self.cx, move |v, w, cx| {
            v.clear_filters(w, cx);
            if !focused {
                v.filter.subset = Some(indices.iter().copied().collect());
                v.refilter(cx);
            }
            v.detail_only = false;
        })
        .w_full()
    }

    fn location(&self, path: &Path, folder: bool) -> Div {
        let p = path.to_path_buf();
        d::actions()
            .child(copy(
                "copy-resource",
                "复制路径",
                p.display().to_string(),
                self.cx,
            ))
            .child(icon_tool(
                "show-item",
                if folder {
                    "定位目录"
                } else {
                    "定位文件"
                },
                IconName::FolderSearch,
                true,
                self.cx,
                move |v, w, cx| v.prepare(Intent::Reveal(p.clone()), w, cx),
            ))
    }

    // Directory users and children share one pager. A child opened by several
    // processes appears once, with a count, and each owner remains reachable.
    fn section(
        &self,
        title: &'static str,
        indices: &[usize],
        offset: usize,
        scope: Scope,
        meta: impl Fn(&Lock) -> String,
    ) -> Option<Div> {
        let start = self.view.detail_page * RELATED;
        let from = start.saturating_sub(offset);
        let to = (start + RELATED).saturating_sub(offset).min(indices.len());
        if from >= to {
            return None;
        }
        let mut list = d::list_surface(self.w, self.cx);
        for &i in &indices[from..to] {
            list = list.child(self.row(i, scope, meta(&self.s.locks[i])));
        }
        Some(
            d::divided_group(self.cx)
                .child(
                    d::actions()
                        .child(d::field_label(title))
                        .child(d::count_badge(indices.len().to_string(), 1., self.cx)),
                )
                .child(list),
        )
    }

    fn note(&self, title: impl Into<SharedString>, text: &'static str) -> Div {
        let colors = d::RelationColors::new(self.cx);
        d::field()
            .bg(colors.tint.color())
            .p(lesportal_ui::design::COMPACT_PADDING)
            .rounded(lesportal_ui::design::CONTROL_RADIUS)
            .child(
                d::inline_row()
                    .text_color(colors.accent.color())
                    .child(icon(IconName::Info))
                    .child(d::field_label(title).whitespace_normal()),
            )
            .child(d::muted(text, 1., self.cx))
    }

    fn resource(&self, item: &Lock, mut related: Vec<usize>) -> Div {
        let cx = self.cx;
        let locks = &self.s.locks;
        let directory = self.view.scope == Scope::Directory;
        let folder = directory || item.kind == Kind::Directory;
        let path = if directory {
            item.path.parent().unwrap_or(&self.s.target)
        } else {
            &item.path
        };
        let mut children = Vec::new();
        let mut uses = HashMap::<_, usize>::new();
        let mut owners = Vec::new();
        if folder {
            for (i, lock) in locks.iter().enumerate() {
                if lock.path == path {
                    owners.push(i);
                } else if lock.path.parent() == Some(path) {
                    let count = uses.entry(&lock.path).or_insert(0);
                    if *count == 0 {
                        children.push(i);
                    }
                    *count += 1;
                    if !directory {
                        related.push(i);
                    }
                }
            }
            if directory {
                related.extend_from_slice(&owners);
            }
        } else {
            owners.clone_from(&related);
        }
        let shared = owners.len() > 1;
        let (title, tag, image, meta) = if folder {
            (
                "目录详情",
                if owners.is_empty() {
                    "目录归属"
                } else {
                    "目录引用"
                },
                Art::Folder,
                if path == self.s.target.as_path() {
                    "目标文件夹"
                } else {
                    "子文件夹"
                }
                .to_string(),
            )
        } else {
            (
                "文件详情",
                if shared { "共同占用" } else { kind(item) },
                Art::for_lock(item),
                resource_info(item),
            )
        };
        let mut body = d::group()
            .child(self.title(title, tag, shared))
            .child(self.identity(image, name(path), meta))
            .when_some(
                path.parent().filter(|&parent| {
                    parent != self.s.target.as_path() && path != self.s.target.as_path()
                }),
                |part, parent| part.child(d::muted(parent.display().to_string(), 1., cx)),
            )
            .child(self.location(path, folder));
        if owners.is_empty() {
            body = body.child(d::muted("本次未发现目录本身的引用。", 1., cx));
        } else {
            body = body.children(self.section(
                if folder {
                    "引用此目录的程序"
                } else {
                    "使用此文件的进程"
                },
                &owners,
                0,
                Scope::Process,
                |l| {
                    let role = actions::role(l);
                    let status = if role == Role::Protected {
                        "操作受限"
                    } else {
                        kind(l)
                    };
                    format!("PID {} · {status}", l.pid)
                },
            ));
        }
        if !children.is_empty() {
            let videos = children
                .iter()
                .all(|&i| matches!(Art::for_lock(&locks[i]), Art::Video));
            body = body.children(self.section(
                if videos {
                    "目录内的相关视频"
                } else {
                    "目录内的直属资源"
                },
                &children,
                owners.len(),
                Scope::File,
                |l| format!("{} 个进程使用", uses[&l.path]),
            ));
        }
        let note = if folder {
            self.note(
                "目录与文件分开检查",
                "点线表示目录归属。引用目录的程序不一定打开了其中的文件。",
            )
        } else if shared {
            self.note(
                format!("{} 个进程正在使用", owners.len()),
                "只关闭其中一个，其他进程仍可能使用此文件。选择上方进程可查看它还使用了哪些资源。",
            )
        } else if item.kind == Kind::Module {
            self.note(
                "已加载模块",
                "请先保存工作并退出使用此模块的程序，再按 F5 重新检查。",
            )
        } else {
            self.note(
                "处理建议",
                "先在对应程序中关闭此文件，再按 F5 重新检查。检测到关联不一定会阻止文件操作。",
            )
        };
        body.child(pages(
            self.view.detail_page,
            owners.len() + children.len(),
            true,
            cx,
        ))
        .child(self.branch(related))
        .child(note)
    }

    fn process(&self, item: &Lock, related: Vec<usize>) -> Div {
        let cx = self.cx;
        let role = actions::role(item);
        d::group()
            .child(self.title("进程详情", role_label(role), false))
            .child(self.identity(
                Art::process(item),
                item.name.clone(),
                format!("PID {}", item.pid),
            ))
            .child(self.program_location(item))
            .child(self.branch(related.clone()))
            .children(self.section(
                "原目标内使用的资源",
                &related,
                0,
                Scope::File,
                |l| {
                    size_label(l).map_or_else(
                        || kind(l).to_string(),
                        |size| format!("{} · {size}", kind(l)),
                    )
                },
            ))
            .child(pages(self.view.detail_page, related.len(), true, cx))
            .child(self.operations(item, role))
    }

    fn relation(&self, i: usize, item: &Lock) -> Div {
        let cx = self.cx;
        let role = actions::role(item);
        let explanation = match item.kind {
            Kind::Directory => {
                "此进程引用了目录本身。单凭这条关联，无法判断它是否打开了目录中的文件。"
            }
            Kind::Module => "此程序已加载该模块。请先保存工作并退出程序，再重新检查。",
            Kind::File => "此进程正在使用这份文件。仅凭使用记录，无法判断它是否会阻止移动或改名。",
        };
        let relation = format!(
            "{}\n{} · {}",
            program(item),
            kind(item),
            item.path.display()
        );
        d::group()
            .child(self.title("关联详情", kind(item), true))
            .child(d::field_label("使用方"))
            .child(d::list_surface(self.w, cx).child(self.row(
                i,
                Scope::Process,
                format!("PID {} · {}", item.pid, role_label(role)),
            )))
            .child(d::field_label("被使用的资源"))
            .child(d::list_surface(self.w, cx).child(self.row(i, Scope::File, resource_info(item))))
            .child(self.branch(vec![i]))
            .child(self.note("如何判断", explanation))
            .child(copy("copy-relation", "复制关联信息", relation, cx))
            .child(d::muted(item.path.display().to_string(), 1., cx))
            .child(self.location(&item.path, item.kind == Kind::Directory))
            .child(self.program_location(item))
            .child(self.operations(item, role))
    }

    fn program_location(&self, item: &Lock) -> Div {
        let cx = self.cx;
        let mut buttons = d::filters().child(copy("pid", "复制 PID", item.pid.to_string(), cx));
        let path = if let Some(path) = item.exe.clone() {
            let text = path.display().to_string();
            buttons = buttons
                .child(copy("program-path", "复制程序路径", text.clone(), cx))
                .child(icon_tool(
                    "reveal",
                    "定位程序",
                    IconName::FolderSearch,
                    true,
                    cx,
                    move |v, w, cx| v.prepare(Intent::Reveal(path.clone()), w, cx),
                ));
            text
        } else {
            "程序路径不可读".into()
        };
        d::field().child(d::muted(path, 1., cx)).child(buttons)
    }

    fn operations(&self, item: &Lock, role: Role) -> Div {
        let cx = self.cx;
        if role == Role::Protected || item.identity.1 == 0 {
            let reason = if item.identity.1 == 0 || item.created == 0 || item.exe.is_none() {
                "无法核实资源或进程身份，仅可查看。请在对应程序内处理后重新检查。"
            } else {
                "插件的保护规则限制了对此进程的操作。请在对应程序内关闭相关文件，再按 F5 重新检查。"
            };
            return d::feedback_row(Tone::Warning, reason, 1., cx);
        }
        let mut panel = if role == Role::Shell {
            self.note(
                "桌面外壳",
                "先关闭相关文件夹窗口或预览窗格，再重新检查。重启资源管理器会影响桌面和任务栏。",
            )
        } else {
            self.note(
                "处理建议",
                "先切换到程序，保存并关闭对应文件。进程操作会影响它的所有窗口。",
            )
        };
        if !self.view.allowed {
            panel = panel.child(d::muted(
                "主程序未授权本次操作，不能关闭或重启程序。",
                1.,
                cx,
            ));
        }
        let mut buttons = d::filters();
        for (i, action) in [Action::Switch, Action::Close, Action::End, Action::Restart]
            .into_iter()
            .enumerate()
        {
            if (role == Role::Shell) != (action == Action::Restart)
                || (!self.view.allowed && action != Action::Switch)
            {
                continue;
            }
            let l = item.clone();
            buttons = buttons.child(
                tool(("process", i), action.label(), true, cx, move |v, w, cx| {
                    v.prepare(Intent::Program(action, l.clone()), w, cx)
                })
                .when(action == Action::End, |button| button.danger()),
            );
        }
        d::group().child(panel).child(buttons)
    }
}
