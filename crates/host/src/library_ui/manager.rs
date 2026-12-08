mod records;
mod row;
mod status;

use super::*;
use crate::main_style::{
    self, AUXILIARY, BODY, CARD_GAP, CARD_TITLE, CONTROL_RADIUS, ROW_MIN_HEIGHT, STATUS_RADIUS,
};
use gpui_kit::{
    Div, FocusHandle, Focusable, FontWeight, KeyDownEvent,
    component::{
        input::InputEvent,
        list::ListItem,
        menu::{DropdownMenu, PopupMenuItem},
    },
    px,
};
use lesportal_ui::{CompactButtonStyle, CompactControlSize, compact_button, zh};
use status::{RowAction, Summary};
use std::collections::HashMap;

struct RowFocus {
    name: FocusHandle,
    action: FocusHandle,
}

struct ToggleFocus {
    plugin: String,
    index: usize,
    filter: &'static str,
    sequence: u64,
}

pub(super) struct ManagerList {
    query: Entity<InputState>,
    pub(super) text_scale: f32,
    import_focus: FocusHandle,
    empty_focus: FocusHandle,
    reveal: std::rc::Rc<std::cell::RefCell<Option<String>>>,
    rows: HashMap<String, RowFocus>,
    wide_rows: bool,
    confirm_focus: FocusHandle,
    after_toggle: Option<ToggleFocus>,
    // Bind the inline approval to the bytes and source the user actually inspected.
    trust: Option<(String, String, String)>,
    retained_open: bool,
    force_open: bool,
}

impl ManagerList {
    fn control_size(&self) -> CompactControlSize {
        CompactControlSize::new(self.text_scale)
    }

    pub(super) fn new(window: &mut Window, cx: &mut Context<LibraryWindow>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx));
        // Windows can change its text size while the user is in Settings.
        cx.observe_window_activation(window, |view, window, cx| {
            if window.is_window_active() {
                let scale = system_text_scale();
                if scale != view.manager.text_scale {
                    view.manager.text_scale = scale;
                    cx.notify();
                }
            }
        })
        .detach();
        cx.subscribe_in(&query, window, |view, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                view.manager.trust = None;
                view.manager.after_toggle = None;
                cx.notify();
            }
        })
        .detach();
        Self {
            query,
            text_scale: system_text_scale(),
            import_focus: cx.focus_handle().tab_stop(true),
            empty_focus: cx.focus_handle().tab_stop(false),
            reveal: Default::default(),
            rows: HashMap::new(),
            wide_rows: false,
            confirm_focus: cx.focus_handle().tab_stop(true),
            after_toggle: None,
            trust: None,
            retained_open: false,
            force_open: false,
        }
    }
}

fn system_text_scale() -> f32 {
    #[cfg(windows)]
    if let Ok(scale) = windows::UI::ViewManagement::UISettings::new()
        .and_then(|settings| settings.TextScaleFactor())
    {
        return (scale as f32).max(1.);
    }
    1.
}

const FILTERS: [(&str, &str); 6] = [
    ("all", zh!("manager.all")),
    ("enabled", zh!("host.governance.filterEnabled")),
    ("disabled", zh!("manager.disabled")),
    ("attention", zh!("host.governance.filterAttention")),
    ("capability", zh!("host.governance.filterProvider")),
    ("service", zh!("host.governance.filterBackground")),
];

impl LibraryWindow {
    fn manager_matches(&self, p: &InstalledPackage, query: &str, attention: bool) -> bool {
        let filter = match self.package_filter {
            "enabled" => p.enabled,
            "disabled" => !p.enabled,
            "attention" => attention,
            "capability" => !p.manifest.capabilities.is_empty(),
            "service" => p.manifest.roles.iter().any(|r| r == "backgroundServices"),
            _ => true,
        };
        filter
            && (query.is_empty()
                || p.manifest.name.to_lowercase().contains(query)
                || p.manifest.plugin_id.to_lowercase().contains(query))
    }

    fn manager_filter_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let filter = self.package_filter;
        let label = FILTERS
            .iter()
            .find(|(key, _)| *key == filter)
            .map_or(FILTERS[0].1, |(_, label)| *label);
        let owner = cx.weak_entity();
        compact_button(
            "manager-filter",
            label,
            CompactButtonStyle::Outline,
            false,
            self.manager.control_size(),
            cx,
            |button| {
                button
                    .dropdown_caret(true)
                    .accessibility_label(format!(zh!("manager.filter"), label))
                    .dropdown_menu(move |mut menu, _, _| {
                        for (key, name) in FILTERS {
                            let owner = owner.clone();
                            menu = menu.item(
                                PopupMenuItem::new(name).checked(filter == key).on_click(
                                    move |_, _, app| {
                                        let _ = owner.update(app, |view, cx| {
                                            view.package_filter = key;
                                            view.manager.trust = None;
                                            view.manager.after_toggle = None;
                                            cx.notify();
                                        });
                                    },
                                ),
                            );
                        }
                        menu
                    })
            },
        )
    }

    fn manager_import_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let owner = cx.weak_entity();
        compact_button(
            "manager-import",
            zh!("manager.import"),
            CompactButtonStyle::Primary,
            !self.state.writable || self.pending.is_some() || self.picking,
            self.manager.control_size(),
            cx,
            |button| {
                button
                    .track_focus(&self.manager.import_focus)
                    .dropdown_caret(true)
                    .dropdown_menu(move |mut menu, _, _| {
                        for (zip, label) in [
                            (true, zh!("manager.importZip")),
                            (false, zh!("manager.importDirectory")),
                        ] {
                            let owner = owner.clone();
                            menu = menu.item(PopupMenuItem::new(label).on_click(
                                move |_, win, app| {
                                    let _ = owner.update(app, |v, cx| {
                                        v.pick_package_source(None, zip, win, cx)
                                    });
                                },
                            ));
                        }
                        menu
                    })
            },
        )
    }

    pub(super) fn clear_manager_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.package_filter = "all";
        self.manager.trust = None;
        self.manager.after_toggle = None;
        self.manager
            .query
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    pub(super) fn focus_manager_row(&self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.manager.query.read(cx).value().trim().to_lowercase();
        let mut visible = self.state.packages.iter().filter(|p| {
            self.manager_matches(
                p,
                &query,
                self.package_filter == "attention"
                    && self.manager_summary(p).action == RowAction::Inspect,
            )
        });
        let target = visible
            .clone()
            .find(|p| p.manifest.plugin_id == id)
            .or_else(|| visible.next());
        if let Some(package) = target
            && let Some(handle) = self.manager.rows.get(&package.manifest.plugin_id)
        {
            *self.manager.reveal.borrow_mut() = Some(package.manifest.plugin_id.clone());
            handle.name.focus(window, cx);
            cx.notify();
        } else if self.state.packages.is_empty() {
            if self.state.writable && self.pending.is_none() && !self.picking {
                self.manager.import_focus.focus(window, cx);
            } else {
                self.manager.empty_focus.focus(window, cx);
            }
        } else {
            self.manager
                .query
                .read(cx)
                .focus_handle(cx)
                .focus(window, cx);
        }
    }

    // The Kit leaves mouse focus where it was. Only carry keyboard focus when it is
    // actually inside the just-submitted control or its row.
    fn track_manager_toggle(
        &mut self,
        plugin: &str,
        index: usize,
        confirming: bool,
        win: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.manager.rows.get(plugin) else {
            return;
        };
        if !row.name.is_focused(win)
            && !row.action.is_focused(win)
            && !(confirming && self.manager.confirm_focus.is_focused(win))
        {
            return;
        }
        // The confirmation control disappears immediately. The name remains mounted
        // until the host reports the new enabled state.
        if confirming || matches!(self.package_filter, "enabled" | "disabled") {
            row.name.focus(win, cx);
        }
        if let Some(sequence) = self.pending
            && matches!(self.package_filter, "enabled" | "disabled")
        {
            self.manager.after_toggle = Some(ToggleFocus {
                plugin: plugin.to_owned(),
                index,
                filter: self.package_filter,
                sequence,
            });
        }
    }

    fn settle_manager_toggle(&mut self, query: &str, win: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.manager.after_toggle.take() else {
            return;
        };
        if pending.filter != self.package_filter
            || !self
                .manager
                .rows
                .get(&pending.plugin)
                .is_some_and(|row| row.name.is_focused(win))
        {
            return;
        }
        let visible: Vec<_> = self
            .state
            .packages
            .iter()
            .filter(|p| self.manager_matches(p, query, false))
            .collect();
        if visible
            .iter()
            .any(|p| p.manifest.plugin_id == pending.plugin)
        {
            if self.state.completed < pending.sequence {
                self.manager.after_toggle = Some(pending);
            }
        } else {
            let neighbor = visible.get(pending.index).or_else(|| visible.last());
            self.focus_manager_row(
                neighbor.map_or("", |p| p.manifest.plugin_id.as_str()),
                win,
                cx,
            );
        }
    }

    fn manager_empty(&self, cx: &mut Context<Self>) -> Empty {
        let (title, description) = if self.state.writable {
            (zh!("manager.empty"), zh!("manager.emptyHint"))
        } else if self.state.notice.is_some() {
            (zh!("library.readFailed"), zh!("library.readHelp"))
        } else {
            (zh!("library.loading"), zh!("library.loadingHint"))
        };
        let mut empty = Empty::new().header(
            EmptyHeader::new()
                .title(
                    EmptyTitle::new().child(
                        Label::new(title)
                            .text_size(CARD_TITLE * self.manager.text_scale)
                            .line_height(px(24.) * self.manager.text_scale),
                    ),
                )
                .description(
                    EmptyDescription::new().child(
                        Label::new(description)
                            .text_size(AUXILIARY * self.manager.text_scale)
                            .line_height(self.manager.control_size().line_height()),
                    ),
                ),
        );
        if self.state.writable {
            empty = empty.content(EmptyContent::new().child(self.manager_import_menu(cx)));
        }
        empty
    }

    pub(super) fn manager_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let query = self.manager.query.read(cx).value().trim().to_lowercase();
        let mut body = div().flex().flex_col().gap(CARD_GAP);
        for package in &self.state.packages {
            self.manager
                .rows
                .entry(package.manifest.plugin_id.clone())
                .or_insert_with(|| RowFocus {
                    name: cx.focus_handle().tab_stop(true),
                    action: cx.focus_handle().tab_stop(true),
                });
        }
        self.settle_manager_toggle(&query, window, cx);
        self.manager.rows.retain(|id, _| {
            self.state
                .packages
                .iter()
                .any(|p| p.manifest.plugin_id == *id)
        });
        let mut card = self.surfaces.card(cx);
        if self.state.packages.is_empty() {
            card = card.child(
                div()
                    .id("manager-empty-state")
                    .track_focus(&self.manager.empty_focus)
                    .border_2()
                    .rounded(CONTROL_RADIUS)
                    .border_color(cx.theme().transparent)
                    .focus(|s| s.border_color(cx.theme().ring))
                    .child(self.manager_empty(cx)),
            );
        } else {
            let title = format!(zh!("manager.installed"), self.state.packages.len());
            card = card.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        Label::new(title)
                            .text_size(CARD_TITLE * self.manager.text_scale)
                            .line_height(px(24.) * self.manager.text_scale)
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(self.manager_import_menu(cx)),
            );
            let search = Input::new(&self.manager.query)
                .compact_frame(self.manager.control_size(), CONTROL_RADIUS)
                .aria_label(zh!("manager.search"))
                .cleanable(true);
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        Label::new(zh!("manager.search"))
                            .text_size(AUXILIARY * self.manager.text_scale)
                            .line_height(self.manager.control_size().line_height())
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().min_w(px(140.)).child(search))
                            .child(self.manager_filter_menu(cx)),
                    ),
            );
            let rows: Vec<_> = self
                .state
                .packages
                .iter()
                .filter_map(|p| {
                    let summary = self.manager_summary(p);
                    self.manager_matches(p, &query, summary.action == RowAction::Inspect)
                        .then_some((p, summary))
                })
                .collect();
            if rows.is_empty() {
                card = card.child(
                    Empty::new()
                        .header(
                            EmptyHeader::new().title(
                                EmptyTitle::new().child(
                                    Label::new(zh!("manager.noMatches"))
                                        .text_size(BODY * self.manager.text_scale)
                                        .line_height(self.manager.control_size().line_height()),
                                ),
                            ),
                        )
                        .content(EmptyContent::new().child(compact_button(
                            "manager-clear",
                            zh!("manager.clear"),
                            CompactButtonStyle::Outline,
                            false,
                            self.manager.control_size(),
                            cx,
                            |button| {
                                button.on_click(cx.listener(|v, _, win, cx| {
                                    v.clear_manager_search(win, cx);
                                    v.manager.query.read(cx).focus_handle(cx).focus(win, cx);
                                }))
                            },
                        ))),
                );
            }
            let mut list = div().flex().flex_col().min_w_0();
            for (index, (package, summary)) in rows.iter().enumerate() {
                let previous = index
                    .checked_sub(1)
                    .map(|i| rows[i].0.manifest.plugin_id.clone());
                let next = rows
                    .get(index + 1)
                    .map(|(p, _)| p.manifest.plugin_id.clone());
                list = list.child(self.manager_row(package, summary, index, previous, next, cx));
            }
            let ids: Vec<_> = rows
                .iter()
                .map(|(p, _)| p.manifest.plugin_id.clone())
                .collect();
            let reveal = self.manager.reveal.clone();
            let scroll = self.manager_scroll.read(cx).clone();
            let owner = cx.weak_entity();
            let wide_rows = self.manager.wide_rows;
            let three_column_min = px(600.) * self.manager.text_scale;
            card = card.child(list.on_children_prepainted(move |bounds, win, app| {
                // Measure inside the card, after the sidebar and padding take their space.
                if let Some(first) = bounds.first() {
                    let wide = first.size.width >= three_column_min;
                    if wide != wide_rows {
                        let owner = owner.clone();
                        app.defer(move |app| {
                            let _ = owner.update(app, |view, cx| {
                                view.manager.wide_rows = wide;
                                cx.notify();
                            });
                        });
                        // Reveal the row after the requested layout settles.
                        return;
                    }
                }
                let Some(target) = reveal.borrow_mut().take() else {
                    return;
                };
                let Some(row) = ids
                    .iter()
                    .position(|id| id == &target)
                    .and_then(|i| bounds.get(i))
                else {
                    return;
                };
                let viewport = scroll.bounds();
                let delta = if row.top() < viewport.top() {
                    viewport.top() - row.top()
                } else if row.bottom() > viewport.bottom() {
                    viewport.bottom() - row.bottom()
                } else {
                    return;
                };
                let mut offset = scroll.offset();
                offset.y += delta;
                scroll.set_offset(offset);
                win.refresh();
            }));
        }
        for (id, progress) in &self.state.upgrades {
            if progress.phase == UpgradePhase::RecoveryFailed
                && !self
                    .state
                    .packages
                    .iter()
                    .any(|p| &p.manifest.plugin_id == id)
            {
                body = body.child(
                    self.surfaces.card(cx)
                        .child(
                            Label::new(format!(zh!("manager.recovery"), id)).text_size(CARD_TITLE),
                        )
                        .child(self.upgrade_panel(id, progress, cx)),
                );
            }
        }
        body = body.child(card);
        if !self.state.force_uninstalls.is_empty() {
            let open = self.manager.force_open;
            let mut section = self.surfaces.card(cx).child(
                div().flex().child(
                    main_style::button("manager-force-records")
                        .outline()
                        .label(format!(
                            zh!("manager.forceRecords"),
                            self.state.force_uninstalls.len()
                        ))
                        .selected(open)
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.manager.force_open = !v.manager.force_open;
                            cx.notify();
                        })),
                ),
            );
            if open {
                section = section.child(self.force_records(cx));
            }
            body = body.child(section);
        }
        if !self.state.retained.is_empty() {
            let open = self.manager.retained_open;
            let mut section = self.surfaces.card(cx).child(
                div().flex().child(
                    main_style::button("manager-retained")
                        .outline()
                        .label(format!(zh!("manager.retained"), self.state.retained.len()))
                        .selected(open)
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.manager.retained_open = !v.manager.retained_open;
                            cx.notify();
                        })),
                ),
            );
            if open {
                section = section.child(self.manager_retained(cx));
            }
            body = body.child(section);
        }
        body
    }
}
