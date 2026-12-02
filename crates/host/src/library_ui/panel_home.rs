use super::palette::{Candidate, Choice, PaletteStart, build_index, search_index};
use super::*;
use crate::desktop::{Navigation, TargetContext};
use crate::library::PanelContext;
use gpui_kit::component::{Sizable, input::InputEvent, list::ListItem};
use gpui_kit::{
    Div, EntityInputHandler, Focusable, InputPreference, ScrollStrategy, Subscription,
    UniformListScrollHandle, uniform_list,
};
use lesportal_ui::zh;

pub(super) struct PanelHome {
    query: Entity<InputState>,
    snapshot: Option<Arc<LibraryState>>,
    candidates: Arc<Vec<Candidate>>,
    visible: Vec<usize>,
    selected: Option<Choice>,
    handoff_key: Option<(String, Choice)>,
    last_query: Option<String>,
    browse_all: bool,
    scroll: UniformListScrollHandle,
    _keys: Subscription,
}

impl PanelHome {
    pub(super) fn new(window: &mut Window, cx: &mut Context<LibraryWindow>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(zh!("palette.query")));
        query.read(cx).focus_handle(cx).focus(window, cx);
        cx.subscribe_in(&query, window, |v, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::Change) {
                v.home.handoff_key = None;
                ScrollContainer::cancel(window, cx);
                cx.notify();
            }
        })
        .detach();
        let own = window.window_handle();
        let view = cx.weak_entity();
        let keys = cx.intercept_keystrokes(move |event, window, app| {
            if window.window_handle() != own
                || event.input_preference == InputPreference::CharacterInput
            {
                return;
            }
            let _ = view.update(app, |v, cx| {
                if v.page != ShellPage::Panel
                    || v.exit_requested
                    || v.state.activity.closing
                    || v.state.install_review.is_some()
                    || v.state
                        .activity
                        .prompt
                        .as_ref()
                        .is_some_and(|p| !p.is_panel())
                    || !v.home.query.read(cx).focus_handle(cx).is_focused(window)
                    || v.home.query.update(cx, |input, cx| {
                        input.marked_text_range(window, cx).is_some()
                    })
                {
                    return;
                }
                let Some(nav) = v
                    .state
                    .activity
                    .desktop
                    .navigation(&event.keystroke, |binding| {
                        cx.keyboard_mapper().map_key_equivalent(binding, true)
                    })
                else {
                    return;
                };
                v.home.sync(&v.state, cx);
                match nav {
                    Navigation::Previous | Navigation::Next => {
                        v.home.handoff_key = None;
                        v.home.move_selection(matches!(nav, Navigation::Next));
                        cx.notify();
                    }
                    Navigation::Submit => {
                        let Some(choice) = v.home.selected.clone() else {
                            return;
                        };
                        // Keep key repeat in the preview until the originating key is released.
                        v.home
                            .handoff_key
                            .get_or_insert_with(|| (event.keystroke.key.clone(), choice));
                    }
                    _ => return,
                }
                cx.stop_propagation();
                window.prevent_default();
            });
        });
        Self {
            query,
            snapshot: None,
            candidates: Arc::default(),
            visible: vec![],
            selected: None,
            handoff_key: None,
            last_query: None,
            browse_all: false,
            scroll: UniformListScrollHandle::new(),
            _keys: keys,
        }
    }

    pub(super) fn index(
        &mut self,
        state: &Arc<LibraryState>,
        cx: &Context<LibraryWindow>,
    ) -> Arc<Vec<Candidate>> {
        self.sync(state, cx);
        self.candidates.clone()
    }

    fn sync(&mut self, state: &Arc<LibraryState>, cx: &Context<LibraryWindow>) {
        let query = self.query.read(cx).value();
        let query_changed = self.last_query.as_deref() != Some(query.as_ref());
        if !query_changed
            && self
                .snapshot
                .as_ref()
                .is_some_and(|old| Arc::ptr_eq(old, state))
        {
            return;
        }
        let entries_changed = self
            .snapshot
            .as_ref()
            .is_none_or(|old| state.panel_index_changed(old));
        let ranking_changed = query.trim().is_empty()
            && self
                .snapshot
                .as_ref()
                .is_none_or(|old| state.panel_ranking_changed(old));
        self.snapshot = Some(state.clone());
        if entries_changed {
            self.candidates = Arc::new(build_index(state));
        }
        if !entries_changed && !ranking_changed && !query_changed {
            return;
        }
        let context = PanelContext::default();
        let previous = if entries_changed {
            None
        } else {
            self.last_query.as_deref()
        };
        search_index(
            &self.candidates,
            &query,
            false,
            &context,
            state,
            previous,
            &mut self.visible,
        );
        // On a fresh install there is no usage history. Show the real catalog and
        // pass the same browsing mode into the standalone palette.
        self.browse_all = self.visible.is_empty() && query.trim().is_empty();
        if self.browse_all {
            search_index(
                &self.candidates,
                &query,
                true,
                &context,
                state,
                None,
                &mut self.visible,
            );
        }
        if query_changed || self.selected.is_none() {
            self.selected = self.visible.first().map(|&i| self.candidates[i].choice());
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        self.last_query = Some(query.to_string());
    }

    fn move_selection(&mut self, next: bool) {
        let Some(last) = self.visible.len().checked_sub(1) else {
            return;
        };
        let current = self
            .visible
            .iter()
            .position(|&i| Some(self.candidates[i].choice()) == self.selected);
        let row = match (current, next) {
            (Some(i), true) => (i + 1).min(last),
            (Some(i), false) => i.saturating_sub(1),
            (None, true) => 0,
            (None, false) => last,
        };
        self.selected = Some(self.candidates[self.visible[row]].choice());
        self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
    }
}

impl LibraryWindow {
    fn open_home_result(&mut self, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        self.home.selected = Some(choice.clone());
        self.home.handoff_key = None;
        self.open_palette_with(
            TargetContext::default(),
            PaletteStart::Preview {
                query: self.home.query.read(cx).value().to_string(),
                selected: choice,
                browse_all: self.home.browse_all,
            },
            window,
            cx,
        );
    }

    pub(super) fn panel_home_view(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> Div {
        self.home.sync(&self.state, cx);
        let mut card = shell::section(cx)
            .capture_key_up(cx.listener(|v, event: &gpui_kit::KeyUpEvent, window, cx| {
                if v.home
                    .handoff_key
                    .as_ref()
                    .is_some_and(|(key, _)| key == &event.keystroke.key)
                    && let Some((_, choice)) = v.home.handoff_key.take()
                    && v.home.query.read(cx).focus_handle(cx).is_focused(window)
                {
                    v.open_home_result(choice, window, cx);
                    cx.stop_propagation();
                    window.prevent_default();
                }
            }))
            .child(Label::new(zh!("panelHome.preview")).text_lg())
            .child(
                Input::new(&self.home.query)
                    .large()
                    .aria_label(zh!("palette.query"))
                    .bg(cx.theme().colors.list),
            )
            .child(
                Label::new(format!(
                    zh!("panelHome.handoff"),
                    self.state.activity.desktop.nav_key(Navigation::Submit)
                ))
                .text_size(lesportal_ui::SECONDARY_TEXT_SIZE)
                .text_color(cx.theme().muted_foreground),
            );
        if self.home.visible.is_empty() {
            let title = if !self.state.writable && self.state.notice.is_none() {
                zh!("palette.loadingTitle")
            } else if self.home.candidates.is_empty() {
                zh!("palette.empty")
            } else {
                zh!("palette.noMatch")
            };
            let mut empty = Empty::new()
                .header(EmptyHeader::new().title(EmptyTitle::new().child(Label::new(title))));
            if self.home.candidates.is_empty() && self.state.writable {
                empty = empty.content(
                    EmptyContent::new().child(
                        Button::new("home-manage")
                            .outline()
                            .label(zh!("palette.import"))
                            .on_click(cx.listener(|v, _, _, cx| v.navigate(ShellPage::Manage, cx))),
                    ),
                );
            }
            return card.child(empty);
        }
        let rows = cx.processor(|v, range: std::ops::Range<usize>, _, cx| {
            range
                .map(|i| {
                    let candidate = &v.home.candidates[v.home.visible[i]];
                    let entry = &candidate.entry;
                    let choice = candidate.choice();
                    let description = if entry.target.config.is_some() {
                        format!("{} · {}", entry.plugin_name, entry.action_title)
                    } else {
                        entry.plugin_name.clone()
                    };
                    let uses = v.state.panel_ranking(&entry.target).uses;
                    let description = if uses > 0 {
                        format!(zh!("panelHome.history"), description, uses)
                    } else {
                        description
                    };
                    let title = candidate.row_title();
                    let row_id = format!("home-result-{:?}-{}", entry.target, candidate.use_query);
                    ListItem::new(row_id)
                        .selected(v.home.selected.as_ref() == Some(&choice))
                        .accessibility_label(format!("{title} · {description}"))
                        .h(lesportal_ui::RESULT_ROW_HEIGHT)
                        .w_full()
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .child(Label::new(title).truncate())
                                .child(
                                    Label::new(description)
                                        .truncate()
                                        .text_size(lesportal_ui::SECONDARY_TEXT_SIZE)
                                        .text_color(cx.theme().muted_foreground),
                                ),
                        )
                        .when(v.home.selected.as_ref() == Some(&choice), |row| {
                            row.child(
                                Label::new(
                                    v.state
                                        .activity
                                        .desktop
                                        .nav_key(Navigation::Submit)
                                        .to_owned(),
                                )
                                .text_size(lesportal_ui::SECONDARY_TEXT_SIZE)
                                .text_color(cx.theme().muted_foreground),
                            )
                        })
                        .on_click(cx.listener(move |v, _, window, cx| {
                            v.open_home_result(choice.clone(), window, cx)
                        }))
                })
                .collect::<Vec<_>>()
        });
        let count = self.home.visible.len();
        let list = uniform_list("home-results", count, rows).size_full();
        card = card.child(
            div()
                .w_full()
                .bg(cx.theme().colors.list)
                .rounded_lg()
                .overflow_hidden()
                .h(lesportal_ui::RESULT_ROW_HEIGHT * count.min(4) as f32)
                .child(ScrollContainer::uniform_list(list, &self.home.scroll)),
        );
        card
    }
}
