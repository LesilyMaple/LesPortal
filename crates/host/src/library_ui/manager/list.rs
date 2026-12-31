use super::*;
use gpui_kit::component::WindowExt;

const STATUS: [(&str, &str); 6] = [
    ("all", zh!("host.governance.filterAll")),
    ("enabled", zh!("host.governance.filterEnabled")),
    ("disabled", zh!("manager.disabled")),
    ("updates", zh!("official.available")),
    ("attention", zh!("host.governance.filterAttention")),
    ("failed", zh!("manager.failedFilter")),
];
const KINDS: [(&str, &str); 3] = [
    ("all", zh!("manager.sourceAll")),
    ("service", zh!("host.governance.filterBackground")),
    ("provider", zh!("host.governance.filterProvider")),
];
const SORT: [(&str, &str); 2] = [
    ("name", zh!("manager.sortName")),
    ("status", zh!("manager.sortStatus")),
];

#[derive(Default)]
pub(super) struct SearchFields {
    name: OnceCell<String>,
    details: OnceCell<[String; 4]>,
}

#[derive(Default)]
pub(super) struct FilteredPlugins {
    pub(super) items: Vec<usize>,
    updates: usize,
    pub(super) visible_updates: usize,
    attention: usize,
}

impl LibraryWindow {
    fn manager_fields(&self, index: usize) -> &SearchFields {
        &self.manager.search.get_or_init(|| {
            self.state
                .packages
                .iter()
                .map(|_| SearchFields::default())
                .collect()
        })[index]
    }

    fn manager_name_key(&self, index: usize) -> &str {
        self.manager_fields(index)
            .name
            .get_or_init(|| self.state.packages[index].manifest.name.to_lowercase())
    }

    pub(super) fn manager_query(&self, cx: &App) -> String {
        self.manager.query.read(cx).value().trim().to_lowercase()
    }

    pub(super) fn matches_manager_filter(&self, index: usize, query: &str) -> bool {
        self.manager_scope(index, query) && self.manager_status_matches(index)
    }

    fn manager_scope(&self, index: usize, query: &str) -> bool {
        let p = &self.state.packages[index];
        let m = &p.manifest;
        // Keep a pending confirmation reachable even if its row no longer matches.
        if self.uninstall_delete_data.is_some() && self.selected == m.plugin_id {
            return true;
        }
        let kind = match self.manager.kind {
            "service" => m.roles.iter().any(|r| r == "backgroundServices"),
            "provider" => !m.capabilities.is_empty(),
            _ => true,
        };
        kind && (query.is_empty()
            || self.manager_name_key(index).contains(query)
            || self
                .manager_fields(index)
                .details
                .get_or_init(|| {
                    [
                        m.description.as_str(),
                        &m.plugin_id,
                        &m.publisher.name,
                        m.author().unwrap_or_default(),
                    ]
                    .map(str::to_lowercase)
                })
                .iter()
                .any(|field| field.contains(query)))
    }

    fn manager_status_matches(&self, index: usize) -> bool {
        let p = &self.state.packages[index];
        let id = &p.manifest.plugin_id;
        (self.uninstall_delete_data.is_some() && &self.selected == id)
            || match self.manager.filter {
                "enabled" => p.enabled,
                "disabled" => !p.enabled,
                "updates" => self.state.official.updates.contains_key(id),
                "attention" => self.manager_attention(index),
                "failed" => self.state.official.update_error(id).is_some(),
                _ => true,
            }
    }

    pub(super) fn filtered_plugins(&self, cx: &App) -> FilteredPlugins {
        let query = self.manager_query(cx);
        let mut results = FilteredPlugins::default();
        // Status badges follow the search and type. The batch notice also accounts
        // for updates hidden by the selected status.
        for (index, p) in self.state.packages.iter().enumerate() {
            if !self.manager_scope(index, &query) {
                continue;
            }
            let update = self
                .state
                .official
                .updates
                .contains_key(&p.manifest.plugin_id);
            results.updates += usize::from(update);
            results.attention += usize::from(self.manager_attention(index));
            if self.manager_status_matches(index) {
                results.visible_updates += usize::from(update);
                results.items.push(index);
            }
        }
        results.items.sort_by_cached_key(|&index| {
            let p = &self.state.packages[index];
            let rank = match self.manager.sort {
                "status" if self.manager_attention(index) => 0,
                "status"
                    if self
                        .state
                        .official
                        .updates
                        .contains_key(&p.manifest.plugin_id) =>
                {
                    1
                }
                "status" if !p.enabled => 3,
                _ => 2,
            };
            (
                rank,
                self.manager_name_key(index),
                p.manifest.plugin_id.as_str(),
            )
        });
        results
    }

    pub(super) fn clear_manager_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.manager.located = None;
        self.manager.filter = "all";
        self.manager.kind = "all";
        self.manager
            .query
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.manager_scroll.read(cx).scroll_to_item(0);
        cx.notify();
    }

    pub(in crate::library_ui) fn show_manager_updates(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page == ShellPage::Manage && !self.state.official.updates.is_empty() {
            self.clear_manager_search(window, cx);
            self.manager.filter = "updates";
        }
    }

    pub(in crate::library_ui) fn update_failure_summary(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let state = &self.state.official;
        if !state.has_update_errors() {
            return None;
        }
        let mut summary = design::actions();
        let scale = self.manager.text_scale;
        if !state.errors.is_empty() {
            summary = summary.child(design::error(
                format!(zh!("manager.checkFailed"), state.errors.len()),
                scale,
                cx,
            ));
        }
        if !state.download_errors.is_empty() {
            summary = summary.child(design::error(
                format!(zh!("manager.updateFailed"), state.download_errors.len()),
                scale,
                cx,
            ));
        }
        if self.manager.filter != "failed"
            || self.manager.kind != "all"
            || !self.manager_query(cx).is_empty()
        {
            summary = summary.child(
                main_style::button("official-show-failures")
                    .link()
                    .label(zh!("manager.viewFailures"))
                    .on_click(cx.listener(|v, _, window, cx| {
                        if v.page == ShellPage::Manage && v.state.official.has_update_errors() {
                            v.clear_manager_search(window, cx);
                            v.manager.filter = "failed";
                        }
                    })),
            );
        }
        Some(summary)
    }

    fn choices(&self, sort: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (values, current) = if sort {
            (&SORT[..], self.manager.sort)
        } else {
            (&KINDS[..], self.manager.kind)
        };
        let active = !sort && current != "all";
        let title = values
            .iter()
            .find(|p| p.0 == current)
            .unwrap_or(&values[0])
            .1;
        let label = match (sort, current) {
            (true, "name") => zh!("manager.byName"),
            (true, _) => zh!("manager.byStatus"),
            (false, "all") => zh!("manager.kind"),
            _ => title,
        };
        let owner = cx.weak_entity();
        main_style::button(if sort { "manager-sort" } else { "manager-kind" })
            .ghost()
            .icon(palette::kit_icon(if sort {
                IconName::ArrowUpDown
            } else {
                IconName::ListFilter
            }))
            .label(label)
            .tooltip(title)
            .accessibility_label(if sort {
                title.to_owned()
            } else {
                format!(zh!("manager.filter"), title)
            })
            .dropdown_caret(true)
            .selected(active)
            .toggled(active)
            .dropdown_menu(move |mut menu, _, _| {
                for &(value, title) in values {
                    let owner = owner.clone();
                    menu = menu.item(design::menu_item(title).checked(current == value).on_click(
                        move |_, _, app| {
                            let _ = owner.update(app, |v, cx| {
                                if sort {
                                    v.manager.sort = value;
                                } else {
                                    v.manager.kind = value;
                                }
                                v.manager.located = None;
                                v.manager_scroll.read(cx).scroll_to_item(0);
                                cx.notify();
                            });
                        },
                    ));
                }
                menu
            })
    }

    pub(super) fn manager_filters(
        &self,
        results: &FilteredPlugins,
        pane: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let search = main_style::input(&self.manager.query)
            .cleanable(true)
            .prefix(palette::kit_icon(IconName::Search))
            .aria_label(zh!("manager.find"));
        let choices = design::actions()
            .child(self.choices(false, cx))
            .child(self.choices(true, cx));
        let mut filters = design::filters();
        for (value, title) in STATUS {
            let active = self.manager.filter == value;
            // Enter from the failure summary. Keep the active filter visible during retries.
            if value == "failed" && !active {
                continue;
            }
            let count = match value {
                "attention" => results.attention,
                "updates" => results.updates,
                _ => 0,
            };
            filters = filters.child(
                design::filter_button(format!("manager-filter-{value}"), active, cx)
                    .label(if count > 0 {
                        format!("{title} {count}")
                    } else {
                        title.to_owned()
                    })
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.manager.located = None;
                        v.manager.filter = value;
                        v.manager_scroll.read(cx).scroll_to_item(0);
                        cx.notify();
                    })),
            );
        }
        // Keep type and sort together. Below the one-line width the whole
        // status group moves to the next line, retaining its own wrap points.
        let scale = self.manager.text_scale;
        let search_field = if pane < px(520.) * scale {
            div().w_full().flex_none()
        } else {
            div().flex_1().min_w(px(220.) * scale)
        };
        let toolbar = design::actions().child(search_field.child(search));
        if pane < px(850.) * scale {
            design::field().child(toolbar.child(choices)).child(filters)
        } else {
            toolbar.child(filters).child(choices)
        }
    }

    // An in-flight package can disappear from the current "enabled" or "updates"
    // filter before its operation finishes. Keep a route to it outside the list.
    fn pending_operations(&self, visible: &[usize], cx: &mut Context<Self>) -> Option<Div> {
        let mut section = None;
        for (index, p) in self.state.packages.iter().enumerate() {
            let id = &p.manifest.plugin_id;
            // A filtered-out package without an operation needs no status or dependency scan.
            if !self.manager_stop_pending(p) && !self.state.upgrade_pending(id) {
                continue;
            }
            let summary = self.installed_summary(index);
            let Some(status) = &summary.operation else {
                continue;
            };
            if !summary.attention && visible.contains(&index) {
                continue;
            }
            let plugin = id.to_owned();
            section = Some(
                section.unwrap_or_else(design::actions).child(
                    main_style::button(format!("recover-{id}"))
                        .outline()
                        .label(format!("{} · {}", p.manifest.name, status))
                        .disabled(self.uninstall_delete_data.is_some())
                        .on_click(cx.listener(move |v, _, w, cx| v.manage_plugin(&plugin, w, cx))),
                ),
            );
        }
        section
    }

    pub(super) fn installed_list(
        &mut self,
        items: Vec<usize>,
        tools: Option<Div>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let reveal = self.manager.reveal.take();
        let narrow = self.stack_plugin_controls(window);
        // Omitting the tooltip builder clears both visible and pending row hints in GPUI.
        let show_tooltips = !window.has_active_dialog(cx);
        let mut list = design::field()
            .gap_0()
            .id("installed-plugins")
            .size_full()
            .pr(design::SCROLL_GUTTER);
        let mut offset = 0;
        for section in [tools, self.pending_operations(&items, cx)]
            .into_iter()
            .flatten()
        {
            list = list.child(section.flex_none().mb(design::GROUP_GAP));
            offset += 1;
        }
        if items.is_empty() {
            let mut empty = self
                .surfaces
                .card(cx)
                .items_center()
                .py(design::PAGE_PADDING);
            let scale = self.manager.text_scale;
            if let Some((title, hint)) = self.plugin_read_status() {
                empty = empty
                    .child(design::section_title(title, scale))
                    .child(design::muted(hint, scale, cx));
            } else if self.state.packages.is_empty() {
                empty = empty
                    .child(design::section_title(zh!("manager.empty"), scale))
                    .child(design::muted(zh!("manager.emptyHint"), scale, cx));
            } else {
                let official = &self.state.official;
                let title = match self.manager.filter {
                    "failed" if !official.has_update_errors() => match official.busy.as_deref() {
                        Some("") => zh!("official.checking"),
                        Some(_) => zh!("official.working"),
                        None => zh!("manager.noFailures"),
                    },
                    "updates" if official.busy.as_deref() == Some("") => zh!("official.checking"),
                    "updates"
                        if official.updates.is_empty()
                            && official.has_sources
                            && !official.checked
                            && official.error.is_none() =>
                    {
                        zh!("manager.checkFirst")
                    }
                    "updates"
                        if official.checked
                            && official.updates.is_empty()
                            && official.errors.is_empty()
                            && official.error.is_none() =>
                    {
                        zh!("manager.noUpdates")
                    }
                    "attention"
                        if self.manager.kind == "all" && self.manager_query(cx).is_empty() =>
                    {
                        zh!("manager.noAttention")
                    }
                    _ => zh!("manager.noMatches"),
                };
                empty = empty.child(design::section_title(title, scale)).child(
                    main_style::button("clear-manager-search")
                        .outline()
                        .label(zh!("manager.clear"))
                        .on_click(cx.listener(|v, _, w, cx| v.clear_manager_search(w, cx))),
                );
            }
            list = list.child(empty.flex_none());
        }
        let mut counts = std::collections::HashMap::new();
        for p in &self.state.packages {
            *counts.entry(p.manifest.name.as_str()).or_insert(0) += 1;
        }
        let total = items.len();
        let mut first = true;
        for (i, index) in items.into_iter().enumerate() {
            let p = &self.state.packages[index];
            let id = &p.manifest.plugin_id;
            let same_name = counts[p.manifest.name.as_str()] > 1;
            if reveal.as_ref() == Some(id) {
                self.manager_scroll
                    .read(cx)
                    .scroll_to_top_of_item(offset + i);
            }
            // Keep one scroll child per plugin for restore/reveal. Expanded
            // operations break the continuous list and have their own card.
            let operation = if &self.selected == id {
                self.plugin_operation(p, cx)
            } else {
                None
            };
            let segment = design::ListSegment {
                first,
                last: i + 1 == total || operation.is_some(),
            };
            first = operation.is_some();
            let row = design::field()
                .gap(design::ROW_GAP)
                .id(format!("installed-{id}"))
                .flex_none()
                .child(self.installed_row(index, segment, narrow, same_name, show_tooltips, cx))
                .when(operation.is_some(), |row| row.mb(design::ROW_GAP))
                .children(operation);
            list = list.child(row);
        }
        let maintenance = self.maintenance_entries(cx);
        if !maintenance.is_empty() {
            list = list.child(
                design::group()
                    .flex_none()
                    .mt(design::GROUP_GAP)
                    .children(maintenance),
            );
        }
        div().flex_1().min_h_0().min_w_0().child(
            ScrollContainer::tracked_vertical("installed-scroll", &self.manager_scroll, list, cx)
                .with_scrollbar(),
        )
    }
}
