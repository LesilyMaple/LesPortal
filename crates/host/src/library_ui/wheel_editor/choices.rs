use super::*;
use gpui_kit::component::list::ListItem;

impl WheelEditor {
    pub(super) fn search_pane(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let scale = lesportal_ui::system_text_scale();
        let mut pane = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(Label::new(zh!("wheel.bindToSlot")).text_size(px(16.) * scale))
                    .child(
                        Button::new("wheel-close-search")
                            .ghost()
                            .label(zh!("library.cancel"))
                            .on_click(cx.listener(|editor, _, w, cx| editor.close_search(w, cx))),
                    ),
            )
            .child(
                self.search
                    .control(zh!("wheel.targetFilter"), false, self.busy(), |input| {
                        input.cleanable(true)
                    }),
            );
        if self.matches.is_empty() {
            let no_candidates = self.candidates.is_empty();
            pane = pane.child(
                Label::new(if no_candidates {
                    zh!("wheel.overview.noCandidates")
                } else {
                    zh!("wheel.noMatches")
                })
                .text_size(px(14.) * scale)
                .text_color(cx.theme().muted_foreground),
            );
            let action = if no_candidates {
                Button::new("wheel-manage-plugins")
                    .outline()
                    .label(zh!("host.shell.manage"))
                    .on_click(cx.listener(|editor, _, _, cx| {
                        let (owner, handle) = &editor.owner;
                        let _ = handle.update(cx, |_, w, app| {
                            let _ = owner.update(app, |main, cx| {
                                main.navigate_window(ShellPage::Manage, w, cx);
                            });
                            w.activate_window();
                        });
                    }))
            } else {
                Button::new("wheel-clear-filter")
                    .outline()
                    .label(zh!("wheel.edit.clearFilter"))
                    .on_click(cx.listener(|editor, _, w, cx| {
                        editor.search.clear(w, cx);
                        editor.search.focus_handle(cx).focus(w, cx);
                    }))
            };
            return pane.child(div().child(action));
        }

        let render =
            cx.processor(move |editor, range: std::ops::Range<usize>, _, cx| {
                let current = editor
                    .draft
                    .layout
                    .effective(&editor.scope, editor.selected)
                    .0;
                range
                    .map(|row| {
                        let entry = &editor.candidates[editor.matches[row]];
                        let binding = entry.wheel_binding();
                        let is_current = current == Some(&binding);
                        let highlighted = editor.choice.as_ref() == Some(&binding);
                        let title = entry_title(entry);
                        let kind = if entry.target.config.is_some() {
                            zh!("wheel.edit.namedConfiguration")
                        } else {
                            zh!("wheel.rawAction")
                        };
                        let subtitle = format!("{} · {}", entry.plugin_name, kind);
                        let mut accessible = format!("{title} · {subtitle}");
                        if is_current {
                            accessible.push_str(" · ");
                            accessible.push_str(zh!("wheel.edit.currentBinding"));
                        }
                        ListItem::new(format!("wheel-candidate-{:?}", entry.target))
                            .accessibility_label(accessible)
                            .selected(highlighted)
                            .h(px(52.) * scale)
                            .w_full()
                            .pl_2()
                            .pr(SCROLLBAR_GUTTER)
                            .cursor_pointer()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(Label::new(title).truncate().text_size(px(16.) * scale))
                                    .child(
                                        Label::new(subtitle)
                                            .truncate()
                                            .text_size(px(14.) * scale)
                                            .text_color(cx.theme().muted_foreground),
                                    ),
                            )
                            .when(is_current, |item| {
                                item.child(
                                    Label::new(zh!("wheel.edit.currentBinding"))
                                        .text_size(px(14.) * scale),
                                )
                            })
                            .on_click(cx.listener(move |editor, _, w, cx| {
                                editor.bind_choice(&binding, w, cx)
                            }))
                    })
                    .collect::<Vec<_>>()
            });
        let list = uniform_list("wheel-candidates", self.matches.len(), render)
            .flex_1()
            .min_h_0();
        pane.child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .bg(ReadingSurface::List.color(window, cx))
                .child(ScrollContainer::uniform_list(list, &self.choices_scroll)),
        )
    }
}
