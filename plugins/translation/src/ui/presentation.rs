use super::*;
use gpui_kit::component::{
    ActiveTheme, Disableable,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    input::Textarea,
    label::Label,
    radio::RadioGroup,
};
use lesportal_ui::{ReadingSurface, SECONDARY_TEXT_SIZE, ScrollContainer};

fn card(surface: ReadingSurface, window: &Window, cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .p(px(16.))
        .gap(px(8.))
        .rounded(cx.theme().radius_lg)
        .bg(surface.color(window, cx))
        .border_1()
        .border_color(cx.theme().border)
}

#[track_caller]
fn heading(text: &'static str) -> Label {
    Label::new(text).font_weight(FontWeight::SEMIBOLD)
}

#[track_caller]
fn secondary(text: impl Into<SharedString>, cx: &App) -> Label {
    Label::new(text)
        .text_size(SECONDARY_TEXT_SIZE)
        .line_height(px(20.))
        .text_color(cx.theme().muted_foreground)
}

#[track_caller]
fn body(text: impl Into<SharedString>) -> Label {
    Label::new(text).line_height(px(22.))
}

impl TranslationWindow {
    fn source_card(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let sources = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(16.))
            .child(secondary("翻译来源", cx))
            .child(
                Checkbox::new("enable-ai")
                    .tab_stop(true)
                    .label("平台 AI")
                    .checked(self.selected.ai)
                    .on_change(cx.listener(|v, on, _, cx| v.set_selected(Source::Ai, *on, cx))),
            )
            .child(
                Checkbox::new("enable-youdao")
                    .tab_stop(true)
                    .label("有道词典")
                    .checked(self.selected.youdao)
                    .on_change(cx.listener(|v, on, _, cx| v.set_selected(Source::Youdao, *on, cx))),
            );
        let enabled = self.selected.ai || self.selected.youdao;
        let controls = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .flex_wrap()
            .when(self.selected.ai, |row| {
                let directions = [
                    Direction::Auto,
                    Direction::EnglishToChinese,
                    Direction::ChineseToEnglish,
                ];
                let options = RadioGroup::horizontal("translation-direction")
                    .children(["自动识别", "英译中", "中译英"])
                    .selected_index(directions.iter().position(|d| *d == self.direction))
                    .on_change(cx.listener(move |v, index: &usize, _, cx| {
                        if let Some(&direction) = directions.get(*index)
                            && v.direction != direction
                        {
                            v.direction = direction;
                            v.invalidate(Source::Ai);
                            cx.notify();
                        }
                    }));
                row.child(secondary("AI 方向", cx)).child(options)
            })
            .child(
                Button::new("translate")
                    .primary()
                    .label("翻译")
                    .tooltip("Ctrl+Enter")
                    .tab_stop(true)
                    .disabled(!enabled || self.source.trim().is_empty() || self.opening())
                    .on_click(cx.listener(|v, _, _, cx| v.submit(cx))),
            );
        card(ReadingSurface::Group, window, cx)
            .flex_shrink_0()
            .child(heading("原文"))
            .child(Textarea::new(&self.input).aria_label("翻译原文"))
            .child(sources)
            .when_some(self.preference_notice, |card, notice| {
                card.child(secondary(notice, cx).text_color(cx.theme().danger))
            })
            .child(controls)
    }

    fn result_content(&self, provider: Source, cx: &App) -> Div {
        let content = div().flex().flex_col().min_w_0().gap(px(8.));
        match &self.panel(provider).result {
            ResultView::Idle => {
                let hint = match (provider, self.source.trim().is_empty()) {
                    (Source::Ai, true) => "输入中文或英文后开始翻译。",
                    (Source::Ai, false) => "点击「翻译」或按 Ctrl+Enter。",
                    (Source::Youdao, true) => "输入单词、短语或句子后查询有道。",
                    (Source::Youdao, false) => "点击「翻译」或按 Ctrl+Enter。",
                };
                content.child(secondary(hint, cx))
            }
            ResultView::Loading => content.child(secondary(
                match provider {
                    Source::Ai => "正在翻译…",
                    Source::Youdao => "正在查询有道…",
                },
                cx,
            )),
            ResultView::NotFound => content.child(body("有道词典未收录这个词条。")),
            ResultView::NoTranslation => content.child(body("有道未返回这段原文的完整译文。")),
            ResultView::Error(message) => {
                content.child(body(message.clone()).text_color(cx.theme().danger))
            }
            ResultView::Entry(entry) => dictionary(entry, cx),
            ResultView::Ready(Translation::EnglishToChinese { meanings, examples }) => {
                let mut rows =
                    content.child(body(self.source.clone()).font_weight(FontWeight::SEMIBOLD));
                for (index, item) in meanings.iter().enumerate() {
                    let row = div()
                        .id(("meaning", index))
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .when_some(item.part_of_speech.as_ref(), |row, pos| {
                            row.child(secondary(pos.clone(), cx))
                        })
                        .child(body(item.text.clone()));
                    rows = rows.child(row);
                }
                if !examples.is_empty() {
                    rows = rows.child(heading("例句").text_size(SECONDARY_TEXT_SIZE).mt_2());
                }
                for (index, item) in examples.iter().enumerate() {
                    let row = div()
                        .id(("example", index))
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(body(item.text.clone()))
                        .when_some(item.translation.as_ref(), |row, text| {
                            row.child(secondary(text.clone(), cx))
                        });
                    rows = rows.child(row);
                }
                rows
            }
            ResultView::Ready(Translation::ChineseToEnglish { alternatives }) => {
                content.children(alternatives.iter().enumerate().map(|(index, item)| {
                    div()
                        .id(("alternative", index))
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(body(item.text.clone()))
                        .when_some(item.context.as_ref(), |row, text| {
                            row.child(secondary(text.clone(), cx))
                        })
                }))
            }
        }
    }
}

fn dictionary(entry: &Entry, cx: &App) -> Div {
    let mut content = div().flex().flex_col().min_w_0().gap(px(8.));
    if !entry.headword.is_empty() && entry_has_dictionary_data(entry) {
        content = content.child(body(entry.headword.clone()).font_weight(FontWeight::SEMIBOLD));
    }
    if entry.uk_phonetic.is_some() || entry.us_phonetic.is_some() {
        content = content.child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(12.))
                .when_some(entry.uk_phonetic.as_ref(), |row, s| {
                    row.child(secondary(format!("英  {s}"), cx))
                })
                .when_some(entry.us_phonetic.as_ref(), |row, s| {
                    row.child(secondary(format!("美  {s}"), cx))
                }),
        );
    } else if let Some(phonetic) = &entry.phonetic {
        content = content.child(secondary(phonetic.clone(), cx));
    }
    for (index, item) in entry.meanings.iter().enumerate() {
        let row = div()
            .id(("youdao-meaning", index))
            .flex()
            .items_start()
            .min_w_0()
            .gap(px(8.))
            .when_some(item.part_of_speech.as_ref(), |row, pos| {
                row.child(secondary(pos.clone(), cx))
            })
            .child(div().min_w_0().flex_1().child(body(item.text.clone())));
        content = content.child(row);
    }
    if let Some(sentence) = &entry.translation {
        content = content
            .child(heading("整句译文").text_size(SECONDARY_TEXT_SIZE))
            .child(body(sentence.clone()));
    }
    if !entry.examples.is_empty() {
        content = content.child(heading("例句").text_size(SECONDARY_TEXT_SIZE));
        for (index, example) in entry.examples.iter().enumerate() {
            content = content.child(
                div()
                    .id(("youdao-example", index))
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .child(body(example.text.clone()))
                    .when_some(example.translation.as_ref(), |row, s| {
                        row.child(secondary(s.clone(), cx))
                    }),
            );
        }
    }
    content
}

impl TranslationWindow {
    fn result_card(
        &self,
        provider: Source,
        scroll_inside: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let panel = self.panel(provider);
        let sequence = panel.request;
        let mut actions = div().flex().items_center().flex_wrap().gap(px(6.));
        match &panel.result {
            ResultView::Ready(_) => {
                actions = actions.child(
                    Button::new("copy-ai")
                        .outline()
                        .label("复制译文")
                        .tab_stop(true)
                        .on_click(cx.listener(move |v, _, w, cx| v.copy_ai(sequence, w, cx))),
                );
            }
            ResultView::Entry(entry) => {
                if entry_has_dictionary_data(entry) {
                    actions =
                        actions.child(
                            Button::new("copy-entry")
                                .outline()
                                .label("复制词条")
                                .tab_stop(true)
                                .on_click(cx.listener(move |v, _, w, cx| {
                                    v.copy_entry(sequence, false, w, cx)
                                })),
                        );
                }
                if entry.translation.is_some() {
                    actions = actions.child(
                        Button::new("copy-translation")
                            .outline()
                            .label("复制译文")
                            .tab_stop(true)
                            .on_click(
                                cx.listener(move |v, _, w, cx| v.copy_entry(sequence, true, w, cx)),
                            ),
                    );
                }
            }
            _ => {}
        }
        let (title, region, viewport) = match provider {
            Source::Ai => ("平台 AI", "ai-result", "ai-viewport"),
            Source::Youdao => ("有道词典", "youdao-result", "youdao-viewport"),
        };
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(px(8.))
            .child(heading(title))
            .child(actions);
        let content = div()
            .id((viewport, sequence))
            .min_w_0()
            .child(self.result_content(provider, cx))
            .when(self.can_retry(provider), |result| {
                result.child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap(px(8.))
                        .mt_2()
                        .child(
                            Button::new("retry")
                                .outline()
                                .label("重试")
                                .tab_stop(true)
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    if v.same_result(provider, sequence, cx)
                                        && v.can_retry(provider)
                                    {
                                        v.submit_to(provider);
                                        cx.notify();
                                    }
                                })),
                        )
                        .when(provider == Source::Youdao, |row| {
                            row.child(
                                Button::new("open-youdao")
                                    .ghost()
                                    .label("复制原文并打开有道原站")
                                    .tab_stop(true)
                                    .on_click(cx.listener(move |v, _, w, cx| {
                                        v.copy_and_open(sequence, w, cx)
                                    })),
                            )
                        }),
                )
            });
        let card = card(ReadingSurface::Text, window, cx)
            .id(region)
            .child(header)
            .when_some(panel.notice.as_ref(), |card, notice| {
                let label = secondary(notice.message, cx);
                card.child(if notice.failed {
                    label.text_color(cx.theme().danger)
                } else {
                    label
                })
            });
        if scroll_inside {
            card.flex_1()
                .min_h_0()
                .child(ScrollContainer::vertical(content.flex_1().min_h_0()))
        } else {
            card.child(content)
        }
    }
}

impl Render for TranslationWindow {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let size = w.viewport_size();
        let columns = self.selected.ai && self.selected.youdao && size.width >= px(620.);
        // Short or narrow windows scroll as a page, so the editor cannot squeeze out a result.
        let page_scroll = size.height < px(460.) || size.width < px(620.);
        let mut panels = div()
            .min_w_0()
            .flex()
            .gap(px(12.))
            .when(!columns, |group| group.flex_col())
            .when(page_scroll, |group| group.flex_shrink_0())
            .when(!page_scroll, |group| group.flex_1().min_h_0());
        for provider in [Source::Ai, Source::Youdao] {
            if self.selected(provider) {
                panels = panels.child(
                    self.result_card(provider, !page_scroll, w, cx)
                        .when(page_scroll && columns, |card| card.flex_1())
                        .when(page_scroll && !columns, |card| {
                            card.w_full().flex_shrink_0()
                        }),
                );
            }
        }
        let page = div()
            .id("translation-page")
            .size_full()
            .flex()
            .flex_col()
            .min_w_0()
            .min_h_0()
            .gap(px(12.))
            .p(px(12.))
            .text_color(cx.theme().foreground)
            .child(self.source_card(w, cx))
            .child(if self.selected.ai || self.selected.youdao {
                panels
            } else {
                div().child(secondary("请勾选至少一个翻译来源。", cx))
            });
        if page_scroll {
            ScrollContainer::vertical(page).into_any_element()
        } else {
            page.into_any_element()
        }
    }
}
