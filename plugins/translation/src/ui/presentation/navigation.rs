use super::*;
use gpui_kit::component::Sizable;

// The scroll handle indexes visible sections, not the configured source list.
// The final few short sections can share the same clamped scroll position.
pub(super) fn current_index(
    scroll: &ScrollHandle,
    sources: &[Source],
    target: Option<Source>,
    focus_reading: bool,
    w: &Window,
) -> usize {
    let offset = w.pixel_snap(scroll.offset().y);
    let limit = w.pixel_snap(scroll.max_offset().y).max(Pixels::ZERO);
    if let Some(index) = sources.iter().position(|&s| Some(s) == target)
        && let Some(bounds) = scroll.bounds_for_item(index)
        && w.pixel_snap(scroll.bounds().top() - bounds.top())
            .clamp(-limit, Pixels::ZERO)
            == offset
    {
        return index;
    }
    let last = sources.len().saturating_sub(1);
    if limit > Pixels::ZERO && offset <= -limit {
        return last;
    }
    let top = scroll.top_item().min(last);
    // A trailing line at the top should not dim the next translation. Keep
    // short results active until at least half of their height has scrolled out.
    if focus_reading
        && top < last
        && offset < Pixels::ZERO
        && let Some(section) = scroll.bounds_for_item(top)
    {
        let viewport = scroll.bounds();
        let remaining = section.bottom() + offset - viewport.top();
        if remaining < (viewport.size.height * 0.25).min(section.size.height * 0.5) {
            return top + 1;
        }
    }
    top
}

impl TranslationWindow {
    pub(super) fn inactive_ai(&self) -> Option<&str> {
        if let ResultView::Error(error) = &self.panel(Source::Ai).result
            && error.service_disabled
            && Source::ALL
                .into_iter()
                .any(|s| self.selected(s) && !matches!(self.panel(s).result, ResultView::Error(_)))
        {
            Some(&error.message)
        } else {
            None
        }
    }

    pub(in crate::ui) fn list_sources(&self) -> Vec<Source> {
        let hide_ai = self.inactive_ai().is_some();
        Source::ALL
            .into_iter()
            .filter(|&s| self.selected(s) && !(hide_ai && s == Source::Ai))
            .collect()
    }

    pub(super) fn jump_to(
        &mut self,
        provider: Source,
        index: usize,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        ScrollContainer::cancel(w, cx);
        self.show_ai_help = false;
        self.panel_mut(provider).collapsed = false;
        self.reading_target = Some(provider);
        self.results_scroll.read(cx).scroll_to_top_of_item(index);
        cx.notify();
    }

    pub(super) fn navigation(
        &self,
        providers: &[Source],
        current: usize,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let compact = w.viewport_size().width < px(700.);
        let mut tabs = design::tab_bar("translation-sources")
            .w_full()
            .flex_none()
            .when(compact, |tabs| tabs.small())
            .selected_index(current);
        for (index, provider) in providers.iter().copied().enumerate() {
            let panel = self.panel(provider);
            let (state, icon) = match panel.result {
                ResultView::Idle => ("等待翻译", Some(IconName::Clock)),
                ResultView::Loading => ("翻译中", Some(IconName::LoaderCircle)),
                ResultView::Error(_) => ("翻译失败", Some(IconName::CircleAlert)),
                _ if panel.collapsed => ("已收起", Some(IconName::ChevronRight)),
                _ => ("查看译文", None),
            };
            let title = name(provider);
            // Keep Kit's selected underline and roving focus. Reserve the
            // heavier labels for the section headers below the navigation.
            let selected = current == index;
            let color = if selected {
                cx.theme().primary
            } else {
                self.reading_colors().source.color()
            };
            let tab = design::tab("", false)
                .aria_label(format!("跳转到{title}，{state}"))
                .when(!compact && index + 1 < providers.len(), |tab| {
                    tab.mr(design::FIELD_GAP)
                })
                .child(design::caption(div(), 1.).text_color(color).child(title))
                .when_some(icon, |tab, icon| {
                    tab.suffix(
                        design::sized_icon(kit_icon(icon), design::DISCLOSURE_ICON_SIZE)
                            .text_color(color),
                    )
                })
                .on_click(cx.listener(move |v, _, w, cx| {
                    v.jump_to(provider, index, w, cx);
                }));
            tabs = tabs.child(tab);
        }
        let help = self.inactive_ai();
        if let Some(message) = help {
            tabs = tabs.suffix(
                design::tool_button("ai-service")
                    .ghost()
                    .child(
                        design::sized_icon(kit_icon(IconName::Info), design::INDICATOR_ICON_SIZE)
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child(
                        design::micro(div(), 1.)
                            .text_color(cx.theme().muted_foreground)
                            .child("AI 未开启"),
                    )
                    .toggled(self.show_ai_help)
                    .tooltip(message.to_owned())
                    .accessibility_label("平台 AI 未开启，查看设置说明")
                    .tab_stop(true)
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.show_ai_help = !v.show_ai_help;
                        cx.notify();
                    })),
            );
        }
        design::compact_field()
            .flex_none()
            .child(tabs)
            .when_some(help.filter(|_| self.show_ai_help), |row, message| {
                row.child(design::muted(message.to_owned(), 1., cx))
            })
    }
}
