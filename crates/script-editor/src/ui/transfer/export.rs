use super::*;
use crate::{filenames, model::Source, ui::Entry};

use lesportal_ui::{IconSurface, ScrollContainer};

struct Item {
    id: String,
    revision: u64,
    name: String,
    source: Source,
    detail: String,
    plain_name: Option<String>,
    selected: bool,
    attach: bool,
}

pub(in crate::ui) struct ExportPanel {
    items: Vec<Item>,
    plain: bool,
    page: usize,
    pub(super) busy: bool,
    scroll: UniformListScrollHandle,
}

impl ExportPanel {
    pub(super) fn new(selected: Option<&String>, entries: &[Entry], plain: bool) -> Self {
        let items = entries
            .iter()
            .map(|e| Item {
                id: e.id.clone(),
                revision: e.revision,
                name: e.script.name.clone(),
                source: e.script.source,
                detail: match e.script.source {
                    Source::Inline => e.script.source.label().to_owned(),
                    Source::Shortcut => format!(
                        "{} · {}",
                        e.script.source.label(),
                        e.script
                            .chord
                            .map(|chord| chord.to_string())
                            .unwrap_or_default()
                    ),
                    Source::File | Source::Program => {
                        format!("{} · {}", e.script.source.label(), e.script.path)
                    }
                },
                plain_name: filenames::native_filename(&e.script),
                selected: selected == Some(&e.id) || (selected.is_none() && entries.len() == 1),
                attach: e.script.source == Source::File,
            })
            .collect();
        Self {
            items,
            plain,
            page: 0,
            busy: false,
            scroll: UniformListScrollHandle::new(),
        }
    }

    fn plain_filename(&self) -> Option<&str> {
        let mut rows = self.items.iter().filter(|i| i.selected);
        let first = rows.next()?;
        if rows.next().is_some() {
            return None;
        }
        first.plain_name.as_deref()
    }

    fn summary(&self, icons: usize, with_style: bool) -> String {
        if self.plain
            && let Some(name) = self.plain_filename()
        {
            return format!("只导出正文 · {name}");
        }
        let mut included = Vec::new();
        let mut attached = 0;
        let mut references = 0;
        for item in self.items.iter().filter(|item| item.selected) {
            match item.source {
                Source::File if item.attach => attached += 1,
                Source::File | Source::Program => references += 1,
                _ => {}
            }
        }
        if attached > 0 {
            included.push(format!("附带主脚本 {attached}"));
        }
        if references > 0 {
            included.push(format!("仅引用路径 {references}"));
        }
        if icons > 0 {
            let label = if with_style {
                "含图标或配色"
            } else {
                "含图标"
            };
            included.push(format!("{label} {icons}"));
        }
        included.join(" · ")
    }

    fn selection_changed(&mut self) {
        if self.plain_filename().is_none() {
            self.plain = false;
        }
    }
}

impl Editor {
    fn export_item(&self, i: usize, p: &ExportPanel, compact: bool, cx: &mut Context<Self>) -> Div {
        let item = &p.items[i];
        let locked = p.busy || self.picking;
        row()
            .when(!compact, |row| {
                row.h(design::ROW_MIN_HEIGHT.pixels() + design::ROW_GAP.pixels())
            })
            .when(compact, |row| row.flex_wrap().py(design::COMPACT_INSET))
            .pl(design::LIST_INSET)
            .when(!compact, |row| row.pr(design::LIST_INSET))
            .min_w_0()
            .justify_between()
            .when(!p.plain && self.supports_icons(), |r| {
                let icon = self.icons.snapshot.icons.get(&item.id);
                r.child(
                    div()
                        .size(px(IconSurface::List.side()))
                        .flex_shrink_0()
                        .when_some(icon, |slot, icon| {
                            // The parent action's local overrides do not travel with this package.
                            slot.child(self.render_icon(
                                icon.clone(),
                                item.source,
                                IconSurface::List,
                                &Default::default(),
                                cx,
                            ))
                        }),
                )
            })
            .child(
                design::check_surface(
                    ("export-item", i),
                    item.selected,
                    locked,
                    design::CheckLayout::Export { compact },
                    cx,
                )
                .accessibility_label(format!("{}，{}", item.name, item.detail))
                .tooltip(format!("{} · {}", item.name, item.detail))
                .child(Label::new(item.name.clone()).truncate())
                .child(hint(item.detail.clone(), cx).truncate())
                .on_change(cx.listener(move |v, on, _, cx| {
                    if let Transfer::Export(p) = &mut v.transfer
                        && let Some(item) = p.items.get_mut(i)
                    {
                        item.selected = *on;
                        p.selection_changed();
                    }
                    cx.notify();
                })),
            )
            .when(!p.plain && item.source == Source::File, |r| {
                r.child(
                    design::checkbox(("export-attach", i))
                        .label("附带主脚本")
                        .tooltip(format!(
                            "随包保存主脚本文件，取消后只保留路径 · {}",
                            item.name
                        ))
                        .checked(item.attach)
                        .disabled(locked || !item.selected)
                        .tab_stop(true)
                        .on_change(cx.listener(move |v, on, _, cx| {
                            if let Transfer::Export(p) = &mut v.transfer
                                && let Some(item) = p.items.get_mut(i)
                            {
                                item.attach = *on;
                            }
                            cx.notify();
                        })),
                )
            })
    }

    pub(super) fn export_page(
        &self,
        panel: &ExportPanel,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let count = panel.items.iter().filter(|i| i.selected).count();
        let with_icon = panel
            .items
            .iter()
            .filter(|i| i.selected && self.icons.snapshot.icons.contains_key(&i.id))
            .count();
        let all = count == panel.items.len();
        let locked = panel.busy || self.picking;
        let summary = panel.summary(with_icon, self.supports_icon_style());
        let header = design::compact_field()
            .p(design::COMPACT_PADDING)
            .flex_shrink_0()
            .child(
                design::form_row()
                    .flex_wrap()
                    .child(
                        design::actions()
                            .child(design::card_title(Label::new("导出脚本动作"), 1.))
                            .child(hint(format!("已选 {count} / {}", panel.items.len()), cx)),
                    )
                    .child(
                        self.button("select-export-all")
                            .ghost()
                            .small()
                            .label(if all { "清除选择" } else { "全选" })
                            .tab_stop(true)
                            .disabled(locked)
                            .tooltip("应用到所有页")
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if let Transfer::Export(p) = &mut v.transfer {
                                    for item in &mut p.items {
                                        item.selected = !all;
                                    }
                                    p.selection_changed();
                                }
                                cx.notify();
                            })),
                    ),
            )
            .when(self.dirty(cx), |h| {
                h.child(Label::new("当前草稿尚未保存，本次导出使用已保存的版本。"))
            })
            .child(
                design::filters()
                    .child(
                        design::filter_control(self.button("export-bundle"), !panel.plain, cx)
                            .label("动作包 .lescripts")
                            .tab_stop(true)
                            .disabled(locked)
                            .on_click(cx.listener(|v, _, _, cx| {
                                if let Transfer::Export(p) = &mut v.transfer {
                                    p.plain = false;
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        design::filter_control(self.button("export-plain"), panel.plain, cx)
                            .label("普通脚本文件")
                            .tab_stop(true)
                            .disabled(locked || panel.plain_filename().is_none())
                            .tooltip("仅支持单条内联脚本或脚本文件，导出脚本正文。")
                            .on_click(cx.listener(|v, _, _, cx| {
                                if let Transfer::Export(p) = &mut v.transfer
                                    && p.plain_filename().is_some()
                                {
                                    p.plain = true;
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(hint(
                if panel.plain {
                    "图标、动作名称、运行参数和管理员设置保留在本机。"
                } else if count == 0 {
                    "请勾选要导出的动作。单选内联脚本或脚本文件时也能导出普通文件。"
                } else {
                    "动作包保存动作和运行设置。主脚本可逐项附带，程序和其他依赖只保留路径。"
                },
                cx,
            ))
            .when(!summary.is_empty(), |bar| bar.child(Label::new(summary)));
        let render = cx.processor(|v, range: std::ops::Range<usize>, _, cx| {
            let Transfer::Export(p) = &v.transfer else {
                return Vec::new();
            };
            range
                .map(|i| v.export_item(i, p, false, cx))
                .collect::<Vec<_>>()
        });
        let primary = self
            .button("export-confirm")
            .primary()
            .label(if panel.busy {
                "正在导出…".into()
            } else if panel.plain {
                "另存为脚本文件…".into()
            } else {
                format!("导出动作包（{count}）…")
            })
            .tab_stop(true)
            .disabled(locked || count == 0)
            .on_click(cx.listener(|v, _, w, cx| {
                let Transfer::Export(p) = &v.transfer else {
                    return;
                };
                let name = if p.plain {
                    let Some(s) = p.plain_filename() else {
                        return;
                    };
                    s.to_owned()
                } else {
                    "脚本动作.lescripts".to_owned()
                };
                let items = p
                    .items
                    .iter()
                    .filter(|i| i.selected)
                    .map(|i| (i.id.clone(), i.revision, i.attach && !p.plain))
                    .collect();
                v.save_destination(name, items, p.plain, w, cx);
            }));
        if self.compact_transfer(window) {
            let pages = panel.items.len().div_ceil(12);
            let current = panel.page.min(pages.saturating_sub(1));
            let mut content = column()
                .id("compact-export")
                .flex_1()
                .min_h_0()
                .child(header.pr_0());
            for index in current * 12..((current + 1) * 12).min(panel.items.len()) {
                content = content.child(self.export_item(index, panel, true, cx));
            }
            if pages > 1 {
                let turn = |id: &'static str, label: &'static str, page: Option<usize>| {
                    self.button(id)
                        .small()
                        .outline()
                        .label(label)
                        .disabled(locked || page.is_none())
                        .tab_stop(true)
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if let (Transfer::Export(p), Some(index)) = (&mut v.transfer, page) {
                                p.page = index;
                                cx.notify();
                            }
                        }))
                };
                content = content.child(
                    design::actions()
                        .child(turn("export-prev", "上一页", current.checked_sub(1)))
                        .child(hint(format!("第 {} / {pages} 页", current + 1), cx))
                        .child(turn(
                            "export-next",
                            "下一页",
                            (current + 1 < pages).then_some(current + 1),
                        )),
                );
            }
            return column().size_full().min_h_0().child(
                ScrollContainer::vertical(content.child(self.transfer_footer(primary, cx).pr_0()))
                    .with_scrollbar(),
            );
        }
        column()
            .size_full()
            .min_h_0()
            .gap_0()
            .child(header)
            .child(
                ScrollContainer::uniform_list(
                    uniform_list("export-items", panel.items.len(), render)
                        .w_full()
                        .flex_1()
                        .min_h_0(),
                    &panel.scroll,
                )
                .with_scrollbar(),
            )
            .child(self.transfer_footer(primary, cx))
    }
}
