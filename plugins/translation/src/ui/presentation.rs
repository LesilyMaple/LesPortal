mod anchor;
mod navigation;

pub(super) use anchor::ResultRows;

use super::reading::translated_text;
use super::*;
use gpui_kit::{
    assets::IconName,
    component::{ActiveTheme, button::ButtonVariants, label::Label},
};
use lesportal_ui::{ScrollContainer, design, kit_icon};

fn name(provider: Source) -> &'static str {
    match provider {
        Source::Ai => "平台 AI",
        Source::Uapi => "UApiPro",
        Source::IndexTranslate => "B站翻译",
        Source::Qq => "腾讯翻译君",
        Source::MyMemory => "MyMemory",
    }
}

impl ResultView {
    pub(super) fn readable(&self) -> bool {
        matches!(self, Self::Ready(_) | Self::Text(_))
    }
}

impl TranslationWindow {
    pub(super) fn reading_colors(&self) -> design::ReadingColors {
        match self.reading.palette {
            ReadingPalette::SoftDark => design::ReadingColors::SOFT_DARK,
            ReadingPalette::StandardDark => design::ReadingColors::STANDARD_DARK,
            ReadingPalette::SoftLight => design::ReadingColors::SOFT_LIGHT,
        }
    }

    fn action_ink(&self, provider: Source) -> design::ColorToken {
        let colors = self.reading_colors();
        if self.hovered_result == Some(provider) {
            colors.heading
        } else {
            colors.subdued
        }
    }

    fn copy_icon(
        &self,
        provider: Source,
        index: Option<usize>,
        cx: &App,
    ) -> gpui_kit::component::Icon {
        if self
            .copied
            .as_ref()
            .is_some_and(|copy| copy.provider == provider && copy.index == index)
        {
            kit_icon(IconName::Check).text_color(cx.theme().primary)
        } else {
            kit_icon(IconName::Copy).text_color(self.action_ink(provider).color())
        }
    }

    fn translation_row(
        &self,
        index: usize,
        count: usize,
        kind: &str,
        body: Div,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let request = self.panel(Source::Ai).request;
        design::inline_row()
            .id(("translation-item", index))
            .items_start()
            .flex_shrink_0()
            .when(index != 0, |row| {
                row.pt(design::GROUP_GAP)
                    .border_t(design::HAIRLINE.pixels())
                    .border_color(cx.theme().border)
            })
            .child(body.flex_1())
            .when(count > 1, |row| {
                let label = format!("复制第 {} 条{kind}", index + 1);
                row.child(
                    design::icon_button(("copy-item", index))
                        .icon(self.copy_icon(Source::Ai, Some(index), cx))
                        .accessibility_label(label.clone())
                        .tooltip(label)
                        .tab_stop(true)
                        .on_click(cx.listener(move |v, _, w, cx| {
                            v.copy_result(Source::Ai, request, Some(index), w, cx)
                        })),
                )
            })
    }

    fn result_content(
        &self,
        provider: Source,
        ink: design::ColorToken,
        cx: &mut Context<Self>,
    ) -> Div {
        let content = design::group().gap(design::space::LG);
        match &self.panel(provider).result {
            // Idle, loading and errors share a compact status line with the source.
            ResultView::Idle | ResultView::Loading | ResultView::Error(_) => content,
            ResultView::Text(text) => content.child(translated_text(text, ink)),
            ResultView::Ready(Translation::EnglishToChinese { meanings, examples }) => {
                let mut rows = content;
                for (index, item) in meanings.iter().enumerate() {
                    let body = design::compact_field()
                        .when_some(item.part_of_speech.as_ref(), |row, pos| {
                            row.child(design::muted(pos.clone(), 1., cx))
                        })
                        .child(translated_text(&item.text, ink));
                    rows =
                        rows.child(self.translation_row(index, meanings.len(), "释义", body, cx));
                }
                if !examples.is_empty() {
                    let mut section = design::divided_group(cx).child(design::field_label("例句"));
                    for (index, item) in examples.iter().enumerate() {
                        let row = design::compact_field()
                            .id(("example", index))
                            .child(
                                design::body(Label::new(item.text.clone()), 1.)
                                    .text_color(ink.color()),
                            )
                            .when_some(item.translation.as_ref(), |row, text| {
                                row.child(design::muted(text.clone(), 1., cx))
                            });
                        section = section.child(row);
                    }
                    rows = rows.child(section);
                }
                rows
            }
            ResultView::Ready(Translation::ChineseToEnglish { alternatives }) => {
                content.children(alternatives.iter().enumerate().map(|(index, item)| {
                    let body = design::compact_field()
                        .child(translated_text(&item.text, ink))
                        .when_some(item.context.as_ref(), |row, text| {
                            row.child(design::muted(text.clone(), 1., cx))
                        });
                    self.translation_row(index, alternatives.len(), "译文", body, cx)
                }))
            }
        }
    }
}

impl TranslationWindow {
    fn result_card(
        &self,
        provider: Source,
        layout: ResultLayout,
        subdued: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let colors = self.reading_colors();
        let ink = if subdued { colors.subdued } else { colors.body };
        let panel = self.panel(provider);
        let sequence = panel.request;
        let title = name(provider);
        let readable = panel.result.readable();
        let fixed = layout == ResultLayout::Fixed;
        let collapsed = !fixed && readable && panel.collapsed;
        let heading_ink = if subdued || collapsed || !readable {
            colors.source
        } else {
            colors.heading
        };
        let heading = design::paragraph_title(title).text_color(heading_ink.color());
        let mut actions = design::filters();
        if fixed || (readable && layout == ResultLayout::Wide) {
            let label = if fixed {
                "退出对照".to_owned()
            } else {
                format!("对照{title}译文")
            };
            actions = actions.child(
                design::filter_control(
                    design::icon_button("compare").icon(
                        kit_icon(IconName::Columns2).when(!fixed, |icon| {
                            icon.text_color(self.action_ink(provider).color())
                        }),
                    ),
                    fixed,
                    cx,
                )
                .accessibility_label(label)
                .tooltip(if fixed {
                    "恢复单列阅读".to_owned()
                } else {
                    format!("将{title}固定在左侧，与其他译文对照")
                })
                .tab_stop(true)
                .on_click(cx.listener(move |v, _, w, cx| {
                    if v.same_result(provider, sequence, cx) {
                        v.comparison = (!fixed).then_some(provider);
                        v.panel_mut(provider).collapsed = false;
                        let mut sources = v.list_sources();
                        if fixed {
                            if let Some(index) = sources.iter().position(|&s| s == provider) {
                                v.jump_to(provider, index, w, cx);
                            }
                        } else {
                            v.preview_input(cx);
                            sources.retain(|&s| s != provider);
                            if let Some((index, &other)) = sources
                                .iter()
                                .enumerate()
                                .find(|(_, s)| v.panel(**s).result.readable())
                                .or_else(|| sources.first().map(|s| (0, s)))
                            {
                                v.jump_to(other, index, w, cx);
                            }
                        }
                        cx.notify();
                    }
                })),
            );
        }
        if readable {
            let multiple = match &panel.result {
                ResultView::Ready(Translation::EnglishToChinese { meanings, .. }) => {
                    meanings.len() > 1
                }
                ResultView::Ready(Translation::ChineseToEnglish { alternatives }) => {
                    alternatives.len() > 1
                }
                _ => false,
            };
            let label = if multiple {
                "复制全部"
            } else {
                "复制译文"
            };
            actions = actions.child(
                design::icon_button("copy-result")
                    .icon(self.copy_icon(provider, None, cx))
                    .accessibility_label(format!("{title} · {label}"))
                    .tooltip(label)
                    .tab_stop(true)
                    .on_click(cx.listener(move |v, _, w, cx| {
                        v.copy_result(provider, sequence, None, w, cx)
                    })),
            );
        }
        let mut header = design::inline_row()
            .flex_none()
            .min_h(design::COMPACT_HEIGHT);
        if readable && !fixed {
            let indicator = design::sized_icon(
                kit_icon(if collapsed {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                }),
                design::INDICATOR_ICON_SIZE,
            );
            header = header.child(
                design::tool_button("toggle-source")
                    .ghost()
                    .px_0()
                    .toggled(!collapsed)
                    .tab_stop(true)
                    .child(
                        design::inline_row()
                            .gap(design::space::XXS)
                            .child(design::metadata_caption(indicator, 1., collapsed, cx))
                            .child(heading),
                    )
                    .accessibility_label(format!(
                        "{}{title}译文",
                        if collapsed { "展开" } else { "收起" }
                    ))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if v.panel(provider).request == sequence {
                            v.panel_mut(provider).collapsed = !collapsed;
                            cx.notify();
                        }
                    })),
            );
        } else {
            header = header.pl(design::CARD_PADDING).child(heading.flex_none());
        }
        let status = match &panel.result {
            ResultView::Idle => Some("等待翻译"),
            ResultView::Loading => Some("等待响应"),
            ResultView::Error(error) => Some(error.message.as_str()),
            _ => None,
        };
        let status_area = div().flex_1().min_w_0().when_some(status, |area, text| {
            if matches!(panel.result, ResultView::Loading | ResultView::Idle) {
                area.child(design::hint(text.to_owned(), cx))
            } else {
                area.child(design::muted(text.to_owned(), 1., cx).whitespace_normal())
            }
        });
        let header = header.child(status_area).child(actions);
        let content = div()
            .id(("result-body", sequence))
            .min_w_0()
            .pl(design::CARD_PADDING)
            .when(!collapsed && status.is_none(), |body| {
                body.child(self.result_content(provider, ink, cx))
            })
            .when(self.can_retry(provider), |result| {
                result.child(
                    design::actions().mt(design::FIELD_GAP).child(
                        design::window_button("retry")
                            .outline()
                            .icon(kit_icon(IconName::RotateCw))
                            .label("重试")
                            .tab_stop(true)
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if v.same_result(provider, sequence, cx) && v.can_retry(provider) {
                                    v.submit_to(provider);
                                    cx.notify();
                                }
                            })),
                    ),
                )
            });
        let section = design::compact_field()
            .when(readable && panel.notice.is_none(), |section| {
                section.gap(design::space::ZERO)
            })
            .id(("translation-source", provider as usize))
            .on_hover(cx.listener(move |v, inside: &bool, _, cx| {
                if *inside {
                    v.hovered_result = Some(provider);
                } else if v.hovered_result == Some(provider) {
                    v.hovered_result = None;
                } else {
                    return;
                }
                cx.notify();
            }))
            .child(header)
            .when_some(panel.notice, |section, notice| {
                section.child(design::feedback_row(
                    design::FeedbackTone::Error,
                    notice,
                    1.,
                    cx,
                ))
            });
        let has_body = status.is_none() || self.can_retry(provider);
        if fixed {
            section.flex_1().min_h_0().when(has_body, |section| {
                section.child(
                    ScrollContainer::vertical(content.flex_1().min_h_0()).with_reading_scrollbar(),
                )
            })
        } else {
            section
                .flex_none()
                .when(has_body && !collapsed, |section| section.child(content))
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResultLayout {
    Single,
    Wide,
    Fixed,
}

impl TranslationWindow {
    fn source_card(&self, w: &Window, cx: &mut Context<Self>) -> Div {
        design::field()
            .flex_none()
            .child(self.editor(w, cx))
            .when_some(self.input_error.or(self.window_error), |area, message| {
                area.child(design::feedback_row(
                    design::FeedbackTone::Error,
                    message,
                    1.,
                    cx,
                ))
            })
    }

    fn empty(&self, providers: &[Source], cx: &App) -> Div {
        let row = design::field()
            .pt(design::FIELD_GAP)
            .px(design::CARD_PADDING);
        if self.preference_read_failed {
            return row.child(design::error(
                "翻译来源读取失败，请在插件设置中重新保存。",
                1.,
                cx,
            ));
        }
        if providers.is_empty() {
            return row.child(design::hint("请在插件设置中选择翻译来源。", cx));
        }
        let sources = providers
            .iter()
            .copied()
            .map(name)
            .collect::<Vec<_>>()
            .join("、");
        row.child(
            design::muted(
                format!("已启用 {} 个来源　{sources}", providers.len()),
                1.,
                cx,
            )
            .whitespace_normal(),
        )
    }

    fn results(
        &mut self,
        mut providers: Vec<Source>,
        fixed: Option<Source>,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let wide = providers.len() > 1 && w.viewport_size().width >= px(800.);
        let failed = providers
            .iter()
            .all(|&s| matches!(self.panel(s).result, ResultView::Error(_)));
        let mut area = design::field().flex_1().min_h_0().when(failed, |area| {
            area.child(design::feedback_row(
                design::FeedbackTone::Error,
                "所有来源均翻译失败，请查看各来源的提示。",
                1.,
                cx,
            ))
        });
        let mut columns = design::inline_row()
            .gap(design::GROUP_GAP)
            .items_stretch()
            .flex_1()
            .min_h_0();
        let layout = if let Some(provider) = fixed {
            providers.retain(|&p| p != provider);
            columns = columns.child(self.result_card(provider, ResultLayout::Fixed, false, cx));
            ResultLayout::Single
        } else if wide {
            ResultLayout::Wide
        } else {
            ResultLayout::Single
        };
        let show_tabs = providers.len() > 1 || self.inactive_ai().is_some();
        let scroll_handle = self.results_scroll.read(cx).clone();
        let target = self.reading_target;
        let focus_reading = self.reading.focus && fixed.is_none();
        let anchor = self.reading_anchor(&scroll_handle, &providers, fixed, w);
        let current = anchor.as_ref().map_or_else(
            || navigation::current_index(&scroll_handle, &providers, target, focus_reading, w),
            |anchor| anchor.index,
        );
        // Never mute both sides of a comparison or every visible result while
        // the selected source is collapsed, unavailable or still responding.
        let focus = focus_reading
            && providers.get(current).is_some_and(|&source| {
                let panel = self.panel(source);
                panel.result.readable() && !panel.collapsed
            });
        if show_tabs {
            area = area
                .when(!failed, |area| area.gap(design::COMPACT_INSET))
                .child(self.navigation(&providers, current, w, cx));
        }
        // Each direct child of the tracked viewport corresponds to one jump target.
        let mut list = design::field().id("translations").size_full().min_h_0();
        for (index, provider) in providers.iter().copied().enumerate() {
            let section = self
                .result_card(provider, layout, focus && index != current, cx)
                .when(index > 0, |section| {
                    // Keep the rule inside the target so the scroll index is
                    // unchanged and its left edge follows the translated text.
                    section.relative().pt(design::FIELD_GAP).child(
                        div()
                            .absolute()
                            .top_0()
                            .left(design::CARD_PADDING)
                            .right_0()
                            .h(design::HAIRLINE)
                            .bg(cx.theme().border),
                    )
                });
            list = list.child(section);
        }
        let scroll =
            ScrollContainer::tracked_vertical("translation-list", &self.results_scroll, list, cx)
                .with_reading_scrollbar();
        let right = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .when(fixed.is_some(), |column| {
                column
                    .border_l(design::HAIRLINE.pixels())
                    .border_color(cx.theme().border)
                    .pl(design::COMPACT_INSET)
            })
            .child(scroll);
        let view = cx.weak_entity();
        area.child(columns.child(right))
            .when(show_tabs || anchor.is_some(), |area| {
                let anchor = std::cell::Cell::new(anchor);
                // Programmatic jumps and resize clamping take effect during prepaint.
                area.on_children_prepainted(move |_, w, _| {
                    if let Some(anchor) = anchor.take() {
                        anchor.restore(&scroll_handle, w);
                    }
                    let visible = navigation::current_index(
                        &scroll_handle,
                        &providers,
                        target,
                        focus_reading,
                        w,
                    );
                    if current != visible {
                        w.request_animation_frame();
                    }
                    // A manual scroll ends the tie-break between short final sections.
                    if let Some(source) = target
                        && providers.get(visible) != Some(&source)
                    {
                        let view = view.clone();
                        let providers = providers.clone();
                        w.on_next_frame(move |w, cx| {
                            let _ = view.update(cx, |v, cx| {
                                let scroll = v.results_scroll.read(cx);
                                if v.reading_target == target
                                    && providers.get(navigation::current_index(
                                        scroll,
                                        &providers,
                                        target,
                                        focus_reading,
                                        w,
                                    )) != Some(&source)
                                {
                                    v.reading_target = None;
                                }
                            });
                        });
                    }
                })
            })
    }
}

impl Render for TranslationWindow {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let providers = self.list_sources();
        let fixed = self.comparison.filter(|source| {
            w.viewport_size().width >= px(800.)
                && providers.len() > 1
                && providers.contains(source)
                && self.panel(*source).result.readable()
        });
        let body = if self.all_idle() {
            self.empty(&providers, cx)
        } else {
            self.results(providers, fixed, w, cx)
        };
        // Use the whole content area at the default width. Only cap long lines
        // when resized beyond it, allowing the same measure in both columns.
        let column = px(880.);
        let measure = if fixed.is_some() { column * 2. } else { column };
        let reading = design::field()
            .w_full()
            .flex_1()
            .min_h_0()
            .max_w(measure)
            .child(self.source_card(w, cx))
            .child(body);
        design::compact_page()
            .bg(self.reading_colors().surface)
            .items_center()
            .px(design::CARD_PADDING)
            .pt(design::COMPACT_INSET)
            .gap(design::FIELD_GAP)
            .text_color(cx.theme().foreground)
            .capture_key_up(cx.listener(|v, event: &KeyUpEvent, _, _| {
                if event.keystroke.key == "enter" {
                    v.submit_held = false;
                }
            }))
            .child(self.toolbar(measure, w, cx).w_full())
            .child(reading)
    }
}
