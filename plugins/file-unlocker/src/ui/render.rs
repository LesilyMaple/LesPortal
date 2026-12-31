use super::*;
use d::Disableable;
use gpui_kit::{
    assets::IconName,
    component::button::{Button, ButtonVariants},
};
use lesportal_ui::{ScrollContainer, kit_icon};

pub(super) fn tool(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    cx: &Context<Unlocker>,
    f: impl Fn(&mut Unlocker, &mut Window, &mut Context<Unlocker>) + 'static,
) -> Button {
    d::tool_button(id)
        .outline()
        .tab_stop(true)
        .label(label.into())
        .disabled(!active)
        .on_click(cx.listener(move |v, _, w, cx| f(v, w, cx)))
}
pub(super) fn icon_tool(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: IconName,
    enabled: bool,
    cx: &Context<Unlocker>,
    f: impl Fn(&mut Unlocker, &mut Window, &mut Context<Unlocker>) + 'static,
) -> Button {
    tool(id, label, enabled, cx, f).icon(kit_icon(icon))
}
pub(super) fn scroll(id: &'static str, body: Div) -> AnyElement {
    ScrollContainer::vertical(div().id(id).size_full().child(body))
        .with_scrollbar()
        .into_any_element()
}
pub(super) fn heading(label: impl Into<SharedString>) -> Div {
    d::card_title(div().min_w_0().truncate(), 1.).child(label.into())
}
pub(super) fn icon(i: IconName) -> impl IntoElement {
    d::sized_icon(kit_icon(i), d::ACTION_ICON_SIZE).flex_shrink_0()
}
pub(super) fn copy(
    id: &'static str,
    label: &'static str,
    value: String,
    cx: &Context<Unlocker>,
) -> Button {
    tool(id, label, true, cx, move |v, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
        v.notice = Some((Tone::Success, "已复制到剪贴板。".into()));
        cx.notify();
    })
}
pub(super) fn pages(page: usize, total: usize, detail: bool, cx: &Context<Unlocker>) -> Div {
    let count = total.div_ceil(if detail { RELATED } else { PAGE });
    if count <= 1 {
        return div();
    }
    let change = move |next: bool| {
        let target = if next {
            page + 1
        } else {
            page.saturating_sub(1)
        };
        tool(
            ("turn-page", detail as usize * 2 + next as usize),
            if next { "下一页" } else { "上一页" },
            target < count && target != page,
            cx,
            move |v, _, cx| {
                if detail {
                    v.detail_page = target
                } else {
                    v.page = target
                };
                cx.notify()
            },
        )
    };
    d::actions()
        .justify_center()
        .child(change(false))
        .child(d::hint(format!("{} / {count}", page + 1), cx))
        .child(change(true))
}

impl Unlocker {
    fn copied_paths(&self, w: &Window, cx: &Context<Self>) -> Div {
        let mut card = d::group_card(w, cx)
            .w_full()
            .max_w(px(680.))
            .child(heading("核对复制的路径"))
            .child(d::paragraph(
                "以下路径来自模拟复制。请核对完整路径，每次只检查你确认的一项。",
            ));
        for (i, path) in self.choices.iter().enumerate() {
            let label = format!("确认并检查 {}", path.display());
            let path = path.clone();
            card = card.child(
                d::divided_group(cx).child(
                    d::inline_row()
                        .child(
                            d::paragraph(path.display().to_string())
                                .whitespace_normal()
                                .min_w_0()
                                .flex_1(),
                        )
                        .child(
                            tool(
                                ("confirm-path", i),
                                "确认并检查",
                                self.idle(),
                                cx,
                                move |v, w, cx| v.open(path.clone(), w, cx),
                            )
                            .accessibility_label(label),
                        ),
                ),
            );
        }
        card
    }

    fn picker(&self, w: &Window, cx: &Context<Self>) -> AnyElement {
        let idle = self.idle();
        let mut body = d::group_card(w, cx)
            .w_full()
            .max_w(px(680.))
            .child(d::inline_row().child(icon(IconName::Folder)).child(heading(
                if self.choices.len() > 1 && !self.confirm_files {
                    "选择一个目标检查"
                } else {
                    "拖入文件或文件夹"
                },
            )))
            .child(d::paragraph(
                "查看本地文件、目录和已加载模块的使用方。也可以直接粘贴路径。",
            ))
            .child(
                d::input(&self.entry)
                    .aria_label("本地完整路径")
                    .cleanable(true)
                    .disabled(!idle),
            )
            .child(
                d::actions()
                    .child(
                        d::window_button("inspect-path")
                            .primary()
                            .label("检查占用")
                            .tab_stop(true)
                            .disabled(!idle)
                            .on_click(cx.listener(|v, _, w, cx| v.open_entry(w, cx))),
                    )
                    .child(tool("choose-file", "选择文件", idle, cx, |v, w, cx| {
                        v.choose(false, false, w, cx)
                    }))
                    .child(tool(
                        "choose-dir",
                        "选择文件夹",
                        idle,
                        cx,
                        |v, w, cx| v.choose(true, false, w, cx),
                    )),
            );
        if !self.choices.is_empty() && !self.confirm_files {
            let mut list = d::list_surface(w, cx);
            for (i, path) in self.choices.iter().enumerate() {
                let path = path.clone();
                list = list.child(
                    d::list_row(("chosen-path", i), false, !idle, cx)
                        .accessibility_label(path.display().to_string())
                        .child(
                            d::compact_field()
                                .child(heading(name(&path)))
                                .child(d::hint(path.display().to_string(), cx)),
                        )
                        .on_click(cx.listener(move |v, _, w, cx| v.open(path.clone(), w, cx))),
                );
            }
            body = body
                .child(d::hint(
                    format!("已选中 {} 项，每次检查一个目标", self.choices.len()),
                    cx,
                ))
                .child(list);
        }
        scroll(
            "start-page",
            d::group()
                .items_center()
                .p(lesportal_ui::design::CARD_PADDING)
                .when(self.confirm_files, |page| {
                    page.child(self.copied_paths(w, cx))
                })
                .child(body),
        )
    }
}

impl Render for Unlocker {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut root = d::compact_page()
            .id("unlocker")
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(|v, e: &KeyDownEvent, w, cx| {
                let key = &e.keystroke;
                if key.key == "/"
                    && !key.modifiers.modified()
                    && !e.is_held
                    && v.idle()
                    && v.pending.is_none()
                    && v.edit.is_none()
                    && v.data.as_ref().is_some_and(|s| !s.locks.is_empty())
                    && !v.search.read(cx).focus_handle(cx).is_focused(w)
                    && !v.detail_only
                {
                    cx.stop_propagation();
                    w.prevent_default();
                    v.search.read(cx).focus_handle(cx).focus(w, cx);
                    return;
                }
                if key.modifiers.modified()
                    || !matches!(key.key.as_str(), "escape" | "f5")
                    || [&v.entry, &v.search, &v.value].iter().any(|field| {
                        field.read(cx).focus_handle(cx).is_focused(w)
                            && field
                                .update(cx, |input, cx| input.marked_text_range(w, cx).is_some())
                    })
                {
                    return;
                }
                cx.stop_propagation();
                w.prevent_default();
                if !e.is_held {
                    if key.key == "escape" {
                        v.back(w, cx);
                    } else {
                        v.check(false, cx);
                    }
                }
            }))
            .on_drop(cx.listener(|v, paths: &ExternalPaths, w, cx| {
                if !v.idle() || v.edit.is_some() || v.pending.is_some() {
                    return;
                }
                match paths.paths() {
                    [] => {}
                    [path] => {
                        v.confirm_files = false;
                        v.choices.clear();
                        v.open(path.clone(), w, cx)
                    }
                    items if items.len() <= 128 => {
                        v.confirm_files = false;
                        v.choices = items.to_vec();
                        v.home(w, cx)
                    }
                    _ => {
                        v.issue = Some("一次最多选择 128 项。".into());
                        cx.notify()
                    }
                }
            }));
        if let Some((tone, message)) = &self.notice {
            root = root.child(d::feedback_row(*tone, message.clone(), 1., cx))
        }
        if let Some(message) = &self.issue {
            root = root.child(d::feedback_row(Tone::Warning, message.clone(), 1., cx))
        }
        let body = if !self.ready {
            div().into_any_element()
        } else if self.edit.is_some() || self.pending.is_some() {
            self.prompt(w, cx)
        } else if self.target.is_none() {
            self.picker(w, cx)
        } else {
            self.results(w, cx)
        };
        root.child(div().flex_1().min_h_0().child(body))
    }
}
