use super::*;
use crate::{filenames, model::Source, ui::Entry};
use gpui_kit::component::checkbox::Checkbox;
use lesportal_ui::ScrollContainer;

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
            .when(!compact, |row| row.h(px(64.)))
            .when(compact, |row| row.flex_wrap().py(px(6.)))
            .px(px(16.))
            .min_w_0()
            .justify_between()
            .child(
                column()
                    .gap_0()
                    .flex_1()
                    .child(
                        Checkbox::new(("export-item", i))
                            .label(item.name.clone())
                            .checked(item.selected)
                            .disabled(locked)
                            .tab_stop(true)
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
                    .child(hint(item.detail.clone(), cx).truncate()),
            )
            .when(!p.plain && item.source == Source::File, |r| {
                r.child(
                    Checkbox::new(("export-attach", i))
                        .label("附带主脚本")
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
        let all = count == panel.items.len();
        let locked = panel.busy || self.picking;
        let header = column()
            .p(px(16.))
            .when(self.dirty(cx), |h| {
                h.child(hint("当前草稿有未保存的修改，本次导出使用已保存版本。", cx))
            })
            .child(
                Label::new("导出脚本动作")
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(
                row()
                    .flex_wrap()
                    .child(
                        self.button("export-bundle")
                            .outline()
                            .label("动作包 .lescripts")
                            .toggled(!panel.plain)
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
                        self.button("export-plain")
                            .outline()
                            .label("普通脚本文件")
                            .toggled(panel.plain)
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
                    "仅保存脚本正文。动作名称、运行参数和管理员设置保留在本机。"
                } else {
                    "动作包包含所选动作的运行设置。可逐项附带主脚本；程序和其他依赖保留路径引用。"
                },
                cx,
            ))
            .child(
                row()
                    .justify_between()
                    .child(hint(format!("已选 {count} / {}", panel.items.len()), cx))
                    .child(
                        self.button("select-export-all")
                            .ghost()
                            .small()
                            .label(if all { "清除选择" } else { "全选" })
                            .tab_stop(true)
                            .disabled(locked)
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
            );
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
            } else {
                format!("另存为…（{count} 项）")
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
                .child(header);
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
                    row()
                        .flex_wrap()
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
                ScrollContainer::vertical(content.child(self.transfer_footer(primary, cx)))
                    .with_scrollbar(),
            );
        }
        column()
            .size_full()
            .min_h_0()
            .gap_0()
            .child(header)
            .child(ScrollContainer::uniform_list(
                uniform_list("export-items", panel.items.len(), render)
                    .w_full()
                    .flex_1()
                    .min_h_0(),
                &panel.scroll,
            ))
            .child(self.transfer_footer(primary, cx))
    }
}
