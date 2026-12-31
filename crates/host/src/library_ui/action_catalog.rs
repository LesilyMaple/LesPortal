mod delete;
mod detail;
mod entries;
mod icon_editor;
mod shortcut;
mod wheel;

use super::plugin_actions::shortcut_failure;
use super::*;
use crate::{
    library::{PanelCommand, TargetId},
    main_style,
};
use entries::Entry;
use gpui_kit::{
    Div, EntityInputHandler, Focusable, KeyDownEvent, Pixels, Role, ScrollHandle, ScrollStrategy,
    UniformListScrollHandle,
    component::{TITLE_BAR_HEIGHT, input::InputEvent},
    px, uniform_list,
};
use lesportal_protocol::ActionEntrypoint;
use lesportal_ui::{design, zh};
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Favorite,
    Attention,
}

#[derive(Clone, Copy, PartialEq)]
enum Panes {
    Columns(Pixels),
    Stacked,
    Separate,
}

struct Layout {
    panes: Panes,
    width: Pixels,
    height: Pixels,
}

fn fits_trigger_icons(width: Pixels, scale: f32) -> bool {
    width - main_style::PAGE_PADDING * 2. >= px(480.) * scale
}

pub(super) struct ActionCatalog {
    query: Entity<InputState>,
    back: gpui_kit::FocusHandle,
    filter: Filter,
    plugin: Option<String>,
    snapshot: Option<Arc<LibraryState>>,
    registered: BTreeSet<String>,
    rows: Vec<Entry>,
    expanded: BTreeSet<TargetId>,
    filtered: bool,
    attention: usize,
    visible: Vec<usize>,
    current: Option<TargetId>,
    detail: bool,
    advanced: bool,
    scroll: UniformListScrollHandle,
    detail_scroll: Entity<ScrollHandle>,
}

impl ActionCatalog {
    // Row status includes disabled actions, legacy saved shortcuts and failure
    // reasons. Execution progress and task history are not row inputs.
    fn rows_changed(state: &LibraryState, old: &LibraryState) -> bool {
        // Feedback settings share the preferences snapshot with risk policy.
        // Discoverability already covers readiness, including a new process.
        let prefs_changed = !Arc::ptr_eq(&state.activity.prefs, &old.activity.prefs);
        let risk = |s: &LibraryState, id: &str| {
            s.activity.prefs.get(id).map(|p| p.risk).unwrap_or_default()
        };
        state.wheel_entries_changed(old)
            || !Arc::ptr_eq(&state.activity.bindings, &old.activity.bindings)
            || state.activity.desktop.app_blacklist != old.activity.desktop.app_blacklist
            || state.activity.desktop.panel_key != old.activity.desktop.panel_key
            || state.packages.iter().zip(&old.packages).any(|(p, prev)| {
                let id = &p.manifest.plugin_id;
                p.enabled != prev.enabled
                    || p.pending_uninstall != prev.pending_uninstall
                    || p.configs.keys().ne(prev.configs.keys())
                    || p.unavailable_configs
                        .keys()
                        .ne(prev.unavailable_configs.keys())
                    || (prefs_changed && risk(state, id) != risk(old, id))
                    || shortcut_failure(state, id) != shortcut_failure(old, id)
            })
    }

    pub(super) fn invalidate_key_status(&mut self) {
        self.snapshot = None;
    }

    pub(super) fn new(window: &mut Window, cx: &mut Context<LibraryWindow>) -> Self {
        let query =
            cx.new(|cx| InputState::new(window, cx).placeholder(zh!("host.catalog.search")));
        cx.subscribe_in(&query, window, |view, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::Change) {
                view.catalog_filter(view.catalog.filter, window, cx);
            }
        })
        .detach();
        Self {
            query,
            back: cx.focus_handle(),
            filter: Filter::All,
            plugin: None,
            snapshot: None,
            registered: BTreeSet::new(),
            rows: Vec::new(),
            expanded: BTreeSet::new(),
            filtered: false,
            attention: 0,
            visible: Vec::new(),
            current: None,
            detail: false,
            advanced: false,
            scroll: UniformListScrollHandle::new(),
            detail_scroll: cx.new(|_| ScrollHandle::new()),
        }
    }

    fn set_target(&mut self, target: Option<TargetId>, cx: &mut Context<LibraryWindow>) {
        self.current = target;
        self.advanced = false;
        self.detail_scroll = cx.new(|_| ScrollHandle::new());
    }

    fn refresh(&mut self, reset: bool, cx: &mut Context<LibraryWindow>) {
        let query = self.query.read(cx).value().to_lowercase();
        let words: Vec<_> = query.split_whitespace().collect();
        // Search, favorites and issues list individual matches, without changing
        // the groups the user expanded in the directory.
        self.filtered = self.filter != Filter::All || !words.is_empty();
        self.visible.clear();
        self.attention = 0;
        for (index, entry) in self.rows.iter().enumerate() {
            if self
                .plugin
                .as_ref()
                .is_some_and(|id| id != &entry.target.plugin)
            {
                continue;
            }
            // Count matching issues even on the favorites tab, without searching twice.
            let attention = entry.issue().is_some();
            let include = match self.filter {
                Filter::All => true,
                Filter::Favorite => entry.favorite,
                Filter::Attention => attention,
            };
            if (!include && !attention) || !entry.matches_query(&words) {
                continue;
            }
            self.attention += usize::from(attention);
            if self.filtered {
                if include {
                    self.visible.push(index);
                }
            } else if !entry.grouped {
                self.visible.push(index);
                if !entry.configs.is_empty() && self.expanded.contains(&entry.target) {
                    self.visible.extend_from_slice(&entry.configs);
                }
            }
        }
        if reset
            || !self
                .visible
                .iter()
                .any(|&i| self.current.as_ref() == Some(&self.rows[i].target))
        {
            // A selected configuration can disappear after collapse or deletion.
            let parent = self
                .current
                .as_ref()
                .filter(|target| !reset && target.config.is_some())
                .and_then(|target| {
                    let action = TargetId::action(&target.plugin, &target.action);
                    self.visible_index(&action)
                });
            let index = parent.unwrap_or_default();
            let next = self
                .visible
                .get(index)
                .map(|&i| self.rows[i].target.clone());
            if self.current != next || reset {
                self.detail = false;
                self.set_target(next, cx);
                if !self.visible.is_empty() {
                    let strategy = if parent.is_some() {
                        ScrollStrategy::Nearest
                    } else {
                        ScrollStrategy::Top
                    };
                    self.scroll.scroll_to_item(index, strategy);
                }
            }
        }
    }

    fn visible_index(&self, target: &TargetId) -> Option<usize> {
        self.visible
            .iter()
            .position(|&i| &self.rows[i].target == target)
    }

    fn selected(&self) -> Option<&Entry> {
        let index = self.visible_index(self.current.as_ref()?)?;
        Some(&self.rows[self.visible[index]])
    }
}

impl LibraryWindow {
    fn catalog_filter(&mut self, filter: Filter, window: &mut Window, cx: &mut Context<Self>) {
        ScrollContainer::cancel(window, cx);
        self.catalog.filter = filter;
        self.catalog.refresh(true, cx);
        cx.notify();
    }

    fn toggle_catalog_configs(
        &mut self,
        target: &TargetId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        ScrollContainer::cancel(window, cx);
        if !self.catalog.expanded.remove(target) {
            self.catalog.expanded.insert(target.clone());
        }
        self.catalog.refresh(false, cx);
        cx.notify();
    }

    fn choose_catalog_row(
        &mut self,
        index: usize,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(&row) = self.catalog.visible.get(index) else {
            return;
        };
        let target = self.catalog.rows[row].target.clone();
        ScrollContainer::cancel(window, cx);
        if self.catalog.current.as_ref() != Some(&target) {
            self.catalog.set_target(Some(target), cx);
        }
        self.catalog.detail = open;
        if open && self.catalog_layout(window, cx).panes == Panes::Separate {
            self.catalog.back.focus(window, cx);
        }
        self.catalog
            .scroll
            .scroll_to_item(index, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn catalog_search_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(event.keystroke.key.as_str(), "up" | "down" | "enter")
            || event.keystroke.modifiers != Default::default()
            || !self
                .catalog
                .query
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self.catalog.visible.is_empty()
            || self.catalog.query.update(cx, |input, cx| {
                input.marked_text_range(window, cx).is_some()
            })
        {
            return;
        }
        let index = self
            .catalog
            .current
            .as_ref()
            .and_then(|target| self.catalog.visible_index(target))
            .unwrap_or(0);
        let (index, open) = match event.keystroke.key.as_str() {
            "up" => (index.saturating_sub(1), false),
            "down" => ((index + 1).min(self.catalog.visible.len() - 1), false),
            "enter" => (index, true),
            _ => return,
        };
        self.choose_catalog_row(index, open, window, cx);
        window.prevent_default();
        cx.stop_propagation();
    }

    fn refresh_catalog_rows(&mut self, cx: &mut Context<Self>) {
        let registered = self.registered_action_keys();
        let previous = self.catalog.snapshot.replace(self.state.clone());
        if registered != self.catalog.registered
            || previous.as_ref().is_none_or(|old| {
                !Arc::ptr_eq(old, &self.state) && ActionCatalog::rows_changed(&self.state, old)
            })
        {
            self.catalog.rows = self.catalog_entries(&registered);
            self.catalog.registered = registered;
            self.catalog.refresh(false, cx);
        } else if previous.is_some_and(|old| !Arc::ptr_eq(&old.favorites, &self.state.favorites)) {
            for row in &mut self.catalog.rows {
                row.favorite = self.state.favorites.contains(&row.target);
            }
            if self.catalog.filter == Filter::Favorite {
                self.catalog.refresh(false, cx);
            }
        }
    }

    pub(super) fn open_plugin_actions(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.locate_plugin_action(id, None, window, cx);
    }

    pub(super) fn locate_action_repair(
        &mut self,
        target: &TargetId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.locate_plugin_action(&target.plugin, Some(target), window, cx);
        // Only an explicit repair request should retarget the parameter draft.
        // A legacy slot already shows its failure and delete confirmation.
        if target.config.is_some()
            || self.page != ShellPage::Catalog
            || self.catalog.current.as_ref() != Some(target)
            || !self.catalog.detail
            || self.saving_form()
            || self.target_edit_blocked(
                self.state
                    .packages
                    .iter()
                    .find(|p| p.manifest.plugin_id == target.plugin),
            )
        {
            return;
        }
        if self.selected != target.plugin {
            self.select(target.plugin.clone(), window, cx);
        }
        if self.action != target.action {
            self.select_action(target.action.clone(), window, cx);
        }
        self.catalog.advanced = true;
        cx.notify();
    }

    pub(super) fn locate_plugin_action(
        &mut self,
        id: &str,
        target: Option<&TargetId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.plugin_has_draft(cx)
            || self.state.activity.closing
            || !self
                .state
                .packages
                .iter()
                .any(|p| p.manifest.plugin_id == id)
        {
            return;
        }
        self.refresh_catalog_rows(cx);
        if !self.catalog.rows.iter().any(|row| row.target.plugin == id) {
            self.open_managed_info(id, super::detail::InfoTab::Features, window, cx);
            return;
        }
        self.navigate_window(ShellPage::Catalog, window, cx);
        if self.page != ShellPage::Catalog {
            return;
        }
        self.catalog.plugin = Some(id.to_owned());
        if let Some(target) = target.filter(|t| t.config.is_some() && !t.is_script()) {
            self.catalog
                .expanded
                .insert(TargetId::action(&target.plugin, &target.action));
        }
        self.catalog
            .query
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.catalog_filter(Filter::All, window, cx);
        if let Some(index) = target.and_then(|target| self.catalog.visible_index(target)) {
            self.choose_catalog_row(index, true, window, cx);
        }
        if !self.catalog.detail || self.catalog_layout(window, cx).panes != Panes::Separate {
            self.catalog
                .query
                .read(cx)
                .focus_handle(cx)
                .focus(window, cx);
        }
    }

    fn catalog_layout(&self, window: &Window, cx: &gpui_kit::App) -> Layout {
        let scale = self.manager.text_scale;
        let size = window.viewport_size();
        let width = size.width - super::shell::sidebar_layout(window).1;
        let mut height = size.height - TITLE_BAR_HEIGHT;
        if let Some(limit) = self.platform_notice_limit() {
            height -= limit + design::HAIRLINE.pixels();
        }
        if self.show_leave_notice {
            height -= main_style::CONTROL_HEIGHT * scale;
        }
        if let Some(error) = &self.local_error {
            let text_width = width - main_style::PAGE_PADDING * 2.;
            let error_height = design::wrapped_text_height(
                &error.clone().into(),
                (text_width * scale.recip()).max(design::HAIRLINE.pixels()),
                design::TYPE_AUXILIARY,
                window.text_system(),
                cx,
            );
            height -= error_height * scale + design::ROW_PADDING_Y * 2.;
        }
        // Reserve both the search filters and the binding controls. In a stack
        // each half needs room for its own header and several scrollable rows.
        let directory = (width * 0.33).max(px(302.) * scale).min(px(336.) * scale);
        let panes = if fits_trigger_icons(width - directory, scale) {
            Panes::Columns(directory)
        } else if height >= px(640.) * scale {
            Panes::Stacked
        } else {
            Panes::Separate
        };
        Layout {
            panes,
            width,
            height,
        }
    }

    pub(super) fn action_catalog(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        self.refresh_catalog_rows(cx);
        let layout = self.catalog_layout(window, cx);
        let separate = layout.panes == Panes::Separate;
        let selected = self.catalog.selected();
        let mut body = div()
            .size_full()
            .flex()
            .min_h_0()
            .min_w_0()
            .when(layout.panes == Panes::Stacked, |d| d.flex_col());
        if !separate || !self.catalog.detail || selected.is_none() {
            body = body.child(self.catalog_directory(&layout, cx));
        }
        if let Some(row) = selected
            && (!separate || self.catalog.detail)
        {
            let width = match layout.panes {
                Panes::Columns(directory) => layout.width - directory,
                _ => layout.width,
            };
            body = body.child(self.catalog_detail(row, separate, width, cx));
        }
        body
    }

    fn catalog_directory(&self, layout: &Layout, cx: &mut Context<Self>) -> Div {
        let scale = self.manager.text_scale;
        let catalog = &self.catalog;
        let mut attention = zh!("host.catalog.attention").to_owned();
        if catalog.attention > 0 {
            attention.push_str(&format!("  {}", catalog.attention));
        }
        let mut filters = design::filters().id("catalog-filters");
        for (filter, label) in [
            (Filter::All, zh!("host.governance.filterAll")),
            (Filter::Favorite, zh!("palette.favorite")),
            (Filter::Attention, attention.as_str()),
        ] {
            filters = filters.child(
                design::filter_button(
                    format!("catalog-filter-{}", filter as u8),
                    catalog.filter == filter,
                    cx,
                )
                .label(label.to_owned())
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.catalog_filter(filter, window, cx);
                })),
            );
        }
        let directory = design::field().gap_0().min_h_0();
        let directory = match layout.panes {
            Panes::Columns(width) => directory
                .w(width)
                .flex_none()
                .border_r(design::HAIRLINE.pixels())
                .border_color(cx.theme().border),
            Panes::Stacked if !catalog.visible.is_empty() => directory
                .flex_1()
                .border_b(design::HAIRLINE.pixels())
                .border_color(cx.theme().border),
            _ => directory.flex_1(),
        };
        let tools = design::group()
            .flex_shrink_0()
            .pt(main_style::CARD_PADDING)
            .px(design::ROW_PADDING_X)
            .pb(design::GROUP_GAP)
            .when_some(catalog.plugin.as_deref(), |d, id| {
                let name = super::activity::plugin_name(&self.state, id);
                d.child(
                    design::inline_row()
                        .child(
                            design::body(Label::new(name), scale)
                                .flex_1()
                                .min_w_0()
                                .truncate(),
                        )
                        .child(
                            main_style::button("catalog-clear-plugin")
                                .ghost()
                                .label(zh!("host.catalog.clearPlugin"))
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.catalog.plugin = None;
                                    view.catalog_filter(view.catalog.filter, window, cx);
                                    view.catalog
                                        .query
                                        .read(cx)
                                        .focus_handle(cx)
                                        .focus(window, cx);
                                })),
                        ),
                )
            })
            .child(
                div()
                    .capture_key_down(cx.listener(Self::catalog_search_key))
                    .child(
                        main_style::input(&catalog.query)
                            .prefix(
                                lesportal_ui::kit_icon(gpui_kit::assets::IconName::Search)
                                    .size_4()
                                    .text_color(cx.theme().muted_foreground),
                            )
                            .aria_label(zh!("host.catalog.search"))
                            .cleanable(true),
                    ),
            )
            .child(filters);
        // A short window can also have a startup notice and a plugin filter.
        // Keep at least one list row usable if the filter buttons wrap.
        let directory = if layout.height < px(280.) * scale {
            let room =
                (layout.height - main_style::ROW_MIN_HEIGHT * scale - design::LIST_INSET * 2.)
                    .max(main_style::CONTROL_HEIGHT.pixels());
            directory.child(
                ScrollContainer::vertical(div().id("catalog-tools").max_h(room).child(tools))
                    .with_subtle_scrollbar(),
            )
        } else {
            directory.child(tools)
        };
        if catalog.visible.is_empty() {
            let empty = catalog.rows.is_empty();
            let reading = self.plugin_read_status();
            let title = match (
                empty,
                catalog.query.read(cx).value().trim().is_empty(),
                catalog.filter,
            ) {
                (true, _, _) => reading.map_or(zh!("host.catalog.empty"), |(title, _)| title),
                (_, true, Filter::Favorite) => zh!("host.catalog.noFavorites"),
                (_, true, Filter::Attention) => zh!("host.catalog.noIssues"),
                _ => zh!("host.catalog.noMatch"),
            };
            let mut message = design::group()
                .items_center()
                .p(main_style::PAGE_PADDING)
                .pr(design::COMPACT_INSET)
                .child(design::body(Label::new(title), scale));
            if let Some((_, hint)) = reading {
                message = message.child(design::muted(hint, scale, cx));
                if let Some(Err(reason)) = &self.state.notice {
                    message = message.child(design::error(reason.clone(), scale, cx));
                }
            } else if empty {
                message = message
                    .child(design::muted(zh!("host.catalog.emptyHint"), scale, cx))
                    .child(self.settings_link(ShellPage::Manage, cx));
            } else {
                message = message.child(
                    main_style::button("catalog-reset")
                        .outline()
                        .label(zh!("host.catalog.reset"))
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.catalog.plugin = None;
                            view.catalog
                                .query
                                .update(cx, |i, cx| i.set_value("", window, cx));
                            view.catalog_filter(Filter::All, window, cx);
                            view.catalog
                                .query
                                .read(cx)
                                .focus_handle(cx)
                                .focus(window, cx);
                        })),
                );
            }
            return directory.child(
                div().flex_1().min_h_0().child(
                    ScrollContainer::vertical(div().id("catalog-empty").size_full().child(message))
                        .with_subtle_scrollbar(),
                ),
            );
        }
        let separate = layout.panes == Panes::Separate;
        let rows = cx.processor(move |view, range: std::ops::Range<usize>, _, cx| {
            range
                .map(|i| view.catalog_item(i, separate, cx))
                .collect::<Vec<_>>()
        });
        // Reserve the track on the viewport without changing the virtual row pitch.
        let list = uniform_list("catalog-results", catalog.visible.len(), rows)
            .size_full()
            .px(design::LIST_INSET);
        directory.child(
            div()
                .id("catalog-list")
                .flex_1()
                .min_h_0()
                .pb(design::LIST_INSET)
                .role(Role::ListBox)
                .aria_label(zh!("host.catalog.list"))
                .child(
                    ScrollContainer::uniform_list(list, &catalog.scroll).with_subtle_scrollbar(),
                ),
        )
    }

    fn catalog_subtitle(&self, row: &Entry) -> String {
        let mut parts = Vec::new();
        if row.title != row.plugin {
            parts.push(row.plugin.clone());
        }
        if row.grouped && self.catalog.filtered {
            if row.source != row.plugin {
                parts.push(row.source.clone());
            }
        } else if row.target.config.is_some() {
            parts.push(zh!("host.catalog.config").to_owned());
        }
        if let Some(issue) = row.issue() {
            parts.push(issue.to_owned());
        } else {
            if let Some(key) = &row.key
                && self
                    .state
                    .entrypoint_enabled(&row.target, ActionEntrypoint::Shortcut)
            {
                parts.push(key.clone());
            }
            if row.slots.count != 0
                && self
                    .state
                    .entrypoint_enabled(&row.target, ActionEntrypoint::Wheel)
            {
                parts.push(format!(zh!("action.slots"), row.slots.count));
            }
            if parts.is_empty() {
                parts.push(
                    if row.key.is_some() || row.slots.count != 0 {
                        zh!("host.catalog.paused")
                    } else {
                        zh!("action.unbound")
                    }
                    .to_owned(),
                );
            }
        }
        parts.join(" · ")
    }

    fn catalog_item(&self, index: usize, separate: bool, cx: &mut Context<Self>) -> Div {
        let scale = self.manager.text_scale;
        let row = &self.catalog.rows[self.catalog.visible[index]];
        let selected = self.catalog.current.as_ref() == Some(&row.target);
        let subtitle = self.catalog_subtitle(row);
        let mut description = format!("{} · {subtitle}", row.title);
        if row.favorite {
            description.push_str(&format!(" · {}", zh!("registry.favorite")));
        }
        let mut content = design::action_summary(
            palette::action_tile(&self.state, &row.target, cx),
            row.title.clone(),
            subtitle,
            scale,
            cx,
        );
        if row.issue().is_some() {
            content = content.child(
                lesportal_ui::kit_icon(gpui_kit::assets::IconName::CircleAlert)
                    .size_4()
                    .text_color(cx.theme().warning),
            );
        } else if row.favorite {
            content = content.child(
                lesportal_ui::kit_icon(gpui_kit::assets::IconName::StarFill)
                    .size_4()
                    .text_color(cx.theme().primary),
            );
        }
        if separate {
            description.push_str(&format!(" · {}", zh!("manager.seeDetails")));
            content = content.child(
                lesportal_ui::kit_icon(gpui_kit::assets::IconName::ChevronRight)
                    .size_4()
                    .text_color(cx.theme().muted_foreground),
            );
        }
        let clicked = row.target.clone();
        let item = design::list_row(format!("catalog-row-{clicked:?}"), selected, false, cx)
            .role(Role::ListBoxOption)
            .aria_selected(selected)
            .focusable()
            .tab_stop(true)
            .accessibility_label(description.clone())
            .tooltip(move |window, cx| design::tooltip(description.clone(), window, cx))
            .catalog(scale)
            .child(content)
            .on_click(cx.listener(move |view, _, window, cx| {
                // Search or expansion can reorder the list before a queued activation.
                if view.page == ShellPage::Catalog
                    && let Some(index) = view.catalog.visible_index(&clicked)
                {
                    view.choose_catalog_row(index, true, window, cx);
                }
            }));
        // Keep the disclosure and the selection target as siblings. Only the
        // catalog row determines the uniform list's height.
        let line = design::inline_row()
            .w_full()
            .gap(design::ROW_GAP)
            .when(row.grouped && !self.catalog.filtered, |d| {
                d.pl(design::CARD_PADDING)
            })
            .child(div().flex_1().min_w_0().child(item));
        if self.catalog.filtered || row.configs.is_empty() {
            return line;
        }
        let target = row.target.clone();
        let total = row.configs.len();
        let expanded = self.catalog.expanded.contains(&target);
        let label = if expanded {
            format!(zh!("detail.configShortcutsCollapse"), total = total)
        } else {
            format!(zh!("detail.configShortcutsExpand"), total = total)
        };
        line.pr(design::LIST_INSET).child(
            main_style::button(format!("catalog-configs-{target:?}"))
                .ghost()
                .icon(lesportal_ui::kit_icon(if expanded {
                    gpui_kit::assets::IconName::ChevronUp
                } else {
                    gpui_kit::assets::IconName::ChevronDown
                }))
                .label(total.to_string())
                .toggled(expanded)
                .tab_stop(true)
                .accessibility_label(format!("{} · {label}", row.title))
                .tooltip(label)
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.toggle_catalog_configs(&target, window, cx)
                })),
        )
    }
}
