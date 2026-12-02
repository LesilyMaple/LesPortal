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

fn heading(text: &'static str) -> Label {
    Label::new(text).font_weight(FontWeight::SEMIBOLD)
}

fn secondary(text: impl Into<SharedString>, cx: &App) -> Label {
    Label::new(text)
        .text_size(SECONDARY_TEXT_SIZE)
        .line_height(px(20.))
        .text_color(cx.theme().muted_foreground)
}

fn body(text: impl Into<SharedString>) -> Label {
    Label::new(text).line_height(px(22.))
}

impl TranslationWindow {
    fn source_card(&self, cx: &mut Context<Self>) -> Div {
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
            .child(heading("原文"))
            .child(Textarea::new(&self.input).aria_label("翻译原文"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .flex_wrap()
                    .child(options)
                    .child(
                        Button::new("translate")
                            .primary()
                            .label("翻译")
                            .tooltip("Ctrl+Enter")
                            .tab_stop(true)
                            .disabled(empty || self.handoff.is_some())
                            .on_click(cx.listener(|v, _, _, cx| v.submit(cx))),
                    ),
            )
    }

    fn result_content(&self, cx: &App) -> Div {
        let content = div().flex().flex_col().min_w_0().gap(px(8.));
        match &self.result {
            ResultView::Idle => {
                let hint = if self.source.trim().is_empty() {
                    "输入中文或英文后开始翻译。"
                } else {
                    "点击「翻译」或按 Ctrl+Enter。"
                };
                content.child(secondary(hint, cx))
            }
            ResultView::Loading(_) => content.child(secondary("正在翻译…", cx)),
            ResultView::Error(message) => {
                content.child(body(message.clone()).text_color(cx.theme().danger))
            }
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

impl Render for TranslationWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let input = self.source_card(cx);
        // A fresh result starts at the top even if the previous translation was scrolled.
        let results = div()
            .id(("translation-results", self.sequence))
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(self.result_content(cx));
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
                    .child(heading("翻译结果"))
                    .child(ScrollContainer::vertical(results)),
            )
    }
}
