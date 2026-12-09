use super::*;
use gpui_kit::{
    assets::IconName,
    component::{ActiveTheme, Icon, Sizable, label::Label, list::ListItem},
};
use lesportal_ui::ScrollContainer;
use std::path::Path;

fn row_text(item: &Item, query: &str) -> (String, String) {
    let mut metadata = Vec::new();
    let title = match item.kind {
        Kind::Files => {
            let path = item
                .files
                .iter()
                .find(|p| !query.is_empty() && p.to_uppercase().contains(query))
                .or(item.files.first())
                .map(Path::new);
            let name = path
                .and_then(Path::file_name)
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.map_or_else(|| "文件".into(), |p| p.display().to_string()));
            if let Some(parent) = path.and_then(Path::parent) {
                metadata.push(parent.display().to_string());
            }
            if item.files.len() > 1 {
                format!("{name} 等 {} 个文件", item.files.len())
            } else {
                name
            }
        }
        Kind::Image => format!("图片 · {} × {}", item.width, item.height),
        Kind::Text | Kind::Link => {
            let format = match (item.kind, item.rich) {
                (Kind::Link, true) => "富文本链接",
                (Kind::Link, false) => "链接",
                (_, true) => "富文本",
                (_, false) => "纯文本",
            };
            metadata.push(format.into());
            item.text.split_whitespace().collect::<Vec<_>>().join(" ")
        }
    };
    metadata.push(if item.source.is_empty() {
        "未知来源".into()
    } else {
        item.source.clone()
    });
    (title, metadata.join(" · "))
}

fn preview_slot(item: &Item, thumbnail: Option<Arc<Image>>, cx: &App) -> Div {
    let frame = div()
        .w(px(44.))
        .h(px(36.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .overflow_hidden();
    if let Some(image) = thumbnail {
        return frame.child(img(image).size_full().object_fit(ObjectFit::Contain));
    }
    let name = match item.kind {
        Kind::Text => IconName::FileText,
        Kind::Image => IconName::Image,
        Kind::Files => IconName::Files,
        Kind::Link => IconName::Link,
    };
    frame.child(
        Icon::new(name)
            .with_size(px(20.))
            .text_color(cx.theme().muted_foreground),
    )
}

impl HistoryWindow {
    pub(super) fn row_list(&self, compact: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.text.trim().to_uppercase();
        let render = cx.processor(move |v, range: std::ops::Range<usize>, _, cx| {
            let ids = v.thumbnails.visible(&v.rows[range.clone()]);
            if !ids.is_empty() {
                let seq = v.seq;
                v.send(|execution| UiAction::Thumbnails {
                    execution,
                    seq,
                    ids,
                });
            }
            let today = placement::today();
            range
                .map(|index| v.history_row(index, &query, today, compact, cx))
                .collect::<Vec<_>>()
        });
        ScrollContainer::uniform_list(
            uniform_list("clipboard-rows", self.rows.len(), render)
                .flex_1()
                .min_h_0()
                .w_full()
                .pr(px(20.)),
            &self.scroll,
        )
        .with_scrollbar()
    }

    fn history_row(
        &self,
        index: usize,
        query: &str,
        today: Option<u64>,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> ListItem {
        let item = &self.rows[index];
        let id = item.id;
        let (title, meta) = row_text(item, query);
        let (time, full_time) = placement::copy_time(item.copied_ms, today);
        let current = self.selected == Some(id);
        let ordinal = self.marks.iter().position(|m| m.0 == id).map(|i| i + 1);
        let mut name = format!("{title}，{meta}，复制于 {full_time}");
        if item.pinned {
            name.push_str("，已固定");
        }
        if self.multi {
            if current {
                name.push_str("，当前记录");
            }
            if let Some(n) = ordinal {
                name.push_str(&format!("，第 {n} 个勾选"));
            }
        }
        let theme = cx.theme();
        let scale = self.text_scale;
        let body_line = px(20.) * scale;
        let meta_line = px(18.) * scale;
        let secondary = |text: String| {
            Label::new(text)
                .text_color(theme.muted_foreground)
                .text_size(lesportal_ui::SECONDARY_TEXT_SIZE * scale)
                .line_height(meta_line)
                .truncate()
        };
        let mut content = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .w_full()
            .min_w_0()
            .overflow_hidden();
        if self.multi {
            let mark_width =
                px((self.marks.len().to_string().len() as f32 * 9. + 8.).max(22.)) * scale;
            let badge = div()
                .flex()
                .items_center()
                .justify_center()
                .w(mark_width)
                .h(px(20.) * scale)
                .flex_shrink_0()
                .when(item.kind != Kind::Image, |b| {
                    b.rounded(px(4.))
                        .border_1()
                        .border_color(if ordinal.is_some() {
                            theme.primary
                        } else {
                            theme.input
                        })
                })
                .when_some(ordinal, |b, n| {
                    b.child(
                        secondary(n.to_string())
                            .id("order")
                            .text_color(theme.primary)
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                });
            content = content.child(badge);
        }
        let summary = if compact {
            format!("{time} · {meta}")
        } else {
            meta
        };
        let metadata = div()
            .flex()
            .items_center()
            .min_w_0()
            .gap(px(8.))
            .child(secondary(summary).id("metadata").flex_1().min_w_0())
            .when(!compact, |line| {
                line.child(secondary(time).id("time").flex_shrink_0())
            });
        let heading = div()
            .flex()
            .items_center()
            .min_w_0()
            .gap(px(4.))
            .child(
                Label::new(title)
                    .min_w_0()
                    .flex_1()
                    .text_color(theme.foreground)
                    .text_size(px(14.) * scale)
                    .line_height(body_line)
                    .truncate(),
            )
            .when(item.pinned, |line| {
                line.child(
                    Icon::new(IconName::Pin)
                        .with_size(px(14.))
                        .text_color(theme.muted_foreground),
                )
            });
        let details = div()
            .min_w_0()
            .flex_1()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(heading)
            .child(metadata);
        content = content
            .child(preview_slot(item, self.thumbnails.image(id), cx))
            .child(details);
        ListItem::new(format!("clip-{id}"))
            .role(Role::ListItem)
            .accessibility_label(name)
            .aria_position_in_set(index + 1)
            .aria_size_of_set(self.rows.len())
            .aria_selected(if self.multi {
                ordinal.is_some()
            } else {
                current
            })
            .w_full()
            .h(body_line + meta_line + px(18.))
            .px(px(8.))
            .py_0()
            .rounded(px(6.))
            .border_l(px(3.))
            .border_color(if current {
                theme.primary
            } else {
                theme.transparent
            })
            .overflow_hidden()
            .selected(current)
            // ListItem wraps all direct children in a plain div. This single flex row
            // keeps both the measured and visible items within the same uniform height.
            .child(content)
            .on_click(cx.listener(move |v, e: &ClickEvent, w, cx| {
                if v.busy {
                    return;
                }
                v.selected = Some(id);
                if v.multi || e.modifiers().control {
                    v.toggle_mark(id);
                } else {
                    v.use_items(false, false, w);
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |v, _, _, cx| {
                    if v.busy {
                        return;
                    }
                    v.selected = Some(id);
                    v.details();
                    cx.notify();
                }),
            )
    }
}
