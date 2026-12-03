use super::*;
use gpui_kit::component::{
    ActiveTheme, Disableable,
    button::{Button, ButtonVariants},
    input::Textarea,
    label::Label,
    radio::RadioGroup,
};
use lesportal_ui::{SECONDARY_TEXT_SIZE, ScrollContainer};

fn card(cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .p(px(16.))
        .gap(px(8.))
        .rounded(cx.theme().radius_lg)
        .bg(cx.theme().popover)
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
    fn source_card(&self, cx: &mut Context<Self>) -> Div {
        let ai = self.provider == Source::Ai;
        let directions = [
            Direction::Auto,
            Direction::EnglishToChinese,
            Direction::ChineseToEnglish,
        ];
        let selected = directions.iter().position(|d| *d == self.direction);
        let options = RadioGroup::horizontal("translation-direction")
            .children(["自动识别", "英译中", "中译英"])
            .selected_index(selected)
            .on_change(cx.listener(move |v, index: &usize, _, cx| {
                let next = directions[*index];
                if v.direction != next {
                    v.direction = next;
                    v.invalidate();
                    cx.notify();
                }
            }));
        let empty = self.source.trim().is_empty();
        card(cx)
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(heading("原文"))
                    .child(secondary(if ai { "平台 AI" } else { "有道词典" }, cx)),
            )
            .child(Textarea::new(&self.input).aria_label("翻译原文"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .flex_wrap()
                    .when(ai, |row| row.child(options))
                    .when(!ai, |row| row.child(secondary("自动中英互译", cx)))
                    .child(
                        Button::new("translate")
                            .primary()
                            .label(if ai { "翻译" } else { "查询" })
                            .tooltip("Ctrl+Enter")
                            .tab_stop(true)
                            .disabled(empty || self.opening())
                            .on_click(cx.listener(|v, _, _, cx| v.submit(cx))),
                    ),
            )
    }

    fn result_content(&self, cx: &App) -> Div {
        let content = div().flex().flex_col().min_w_0().gap(px(8.));
        match &self.result {
            ResultView::Idle => {
                let hint = match (self.provider, self.source.trim().is_empty()) {
                    (Source::Ai, true) => "输入中文或英文后开始翻译。",
                    (Source::Ai, false) => "点击「翻译」或按 Ctrl+Enter。",
                    (Source::Youdao, true) => "输入单词、短语或句子后查询有道。",
                    (Source::Youdao, false) => "点击「查询」或按 Ctrl+Enter。",
                };
                content.child(secondary(hint, cx))
            }
            ResultView::Loading(_) => content.child(secondary(
                match self.provider {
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

impl Render for TranslationWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let input = self.source_card(cx);
        let sequence = self.sequence;
        let can_recover = self.can_recover_lookup();
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(px(8.))
            .child(heading(if self.provider == Source::Ai {
                "翻译结果"
            } else {
                "查询结果"
            }))
            .when_some(
                match &self.result {
                    ResultView::Entry(entry) => Some(entry),
                    _ => None,
                },
                |row, entry| {
                    let mut buttons = div().flex().items_center().flex_wrap().gap(px(6.));
                    if entry_has_dictionary_data(entry) {
                        buttons = buttons.child(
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
                        buttons = buttons.child(
                            Button::new("copy-translation")
                                .outline()
                                .label("复制译文")
                                .tab_stop(true)
                                .on_click(cx.listener(move |v, _, w, cx| {
                                    v.copy_entry(sequence, true, w, cx)
                                })),
                        );
                    }
                    row.child(buttons)
                },
            );
        // A fresh result starts at the top even if the previous translation was scrolled.
        let results =
            div()
                .id(("translation-results", self.sequence))
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(self.result_content(cx))
                .when(can_recover, |result| {
                    result.child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap(px(8.))
                            .mt_2()
                            .child(
                                Button::new("retry-lookup")
                                    .outline()
                                    .label("重试")
                                    .tab_stop(true)
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        if v.same_lookup(sequence, cx) && v.can_recover_lookup() {
                                            v.submit(cx);
                                        }
                                    })),
                            )
                            .child(
                                Button::new("open-youdao")
                                    .ghost()
                                    .label("复制原文并打开有道原站")
                                    .tab_stop(true)
                                    .on_click(cx.listener(move |v, _, w, cx| {
                                        v.copy_and_open(sequence, w, cx)
                                    })),
                            ),
                    )
                });
        div()
            .size_full()
            .flex()
            .flex_col()
            .min_w_0()
            .min_h_0()
            .gap(px(12.))
            .p(px(12.))
            .text_color(cx.theme().foreground)
            .child(input)
            .child(
                card(cx)
                    .flex_1()
                    .min_h_0()
                    .child(header)
                    .when_some(self.operation_notice.as_ref(), |card, notice| {
                        let label = secondary(notice.message, cx);
                        card.child(if notice.failed {
                            label.text_color(cx.theme().danger)
                        } else {
                            label
                        })
                    })
                    .child(ScrollContainer::vertical(results)),
            )
    }
}
