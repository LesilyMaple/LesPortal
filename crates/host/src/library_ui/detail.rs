use super::overview_motion::{OverviewFrame, Section};
use super::page_edits::{Field, PluginAction};
use super::plugin_settings_header::Installation;
use super::*;
use crate::{
    library::{ActivityCommand, GovernanceCommand},
    main_style,
};
use gpui_kit::{
    App, Div, EntityId,
    component::{WindowExt, accordion::Accordion, menu::DropdownMenu},
    px,
};
use lesportal_ui::{design, zh};
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum InfoTab {
    Overview,
    Features,
    Runtime,
    Diagnostics,
}

// Keep the package paired with the immutable state that owns it. A replacement
// or removal must not erase the section while its dialog is still on screen.
struct InfoSnapshot {
    state: Arc<LibraryState>,
    index: usize,
}

impl InfoSnapshot {
    fn selected(view: &LibraryWindow) -> Option<Self> {
        let index = view
            .state
            .packages
            .iter()
            .position(|p| p.manifest.plugin_id == view.selected)?;
        Some(Self {
            state: view.state.clone(),
            index,
        })
    }

    fn package(&self) -> &InstalledPackage {
        &self.state.packages[self.index]
    }
}

struct PluginInfo {
    owner: Entity<LibraryWindow>,
    page: ShellPage,
    snapshot: InfoSnapshot,
    usage: Option<String>,
    section: InfoTab,
    zoom: Cell<design::DialogZoom>,
    frame: OverviewFrame,
    policy_action: String,
    closing: bool,
}

impl PluginInfo {
    fn draft_state(&self, cx: &App) -> modal::State {
        let edit = &self.owner.read(cx).recording_edit;
        if edit.saving() {
            modal::State::Saving
        } else if edit.in_dialog() && edit.dirty() {
            modal::State::Dirty
        } else {
            modal::State::Clean
        }
    }

    fn refresh_snapshot(&mut self, cx: &App) -> bool {
        let view = self.owner.read(cx);
        let Some(next) = InfoSnapshot::selected(view) else {
            return false;
        };
        let before = self.snapshot.package();
        let package = next.package();
        if view.page != self.page
            || package.manifest.plugin_id != before.manifest.plugin_id
            || package.content_hash != before.content_hash
            || package.source != before.source
            || view.plugin_info_blocked()
        {
            return false;
        }
        self.snapshot = next;
        true
    }

    fn section_body(&self, cx: &mut Context<Self>) -> Div {
        let selector = cx.weak_entity();
        let zoom = self.zoom.get();
        let package = self.snapshot.package();
        self.owner.update(cx, |view, cx| {
            let body = match self.section {
                InfoTab::Overview => {
                    view.plugin_overview(package, self.usage.as_deref(), &self.frame, cx)
                }
                InfoTab::Features => view.plugin_features(package, selector.entity_id(), cx),
                InfoTab::Runtime => view.plugin_runtime(package, &self.policy_action, selector, cx),
                InfoTab::Diagnostics => view.plugin_diagnostics(package, selector.entity_id(), cx),
            };
            zoom.group()
                .when_some(view.local_error.clone(), |d, error| {
                    let scale = view.manager.text_scale;
                    d.child(zoom.text(
                        design::error(error, scale, cx),
                        design::TYPE_AUXILIARY,
                        scale,
                    ))
                })
                .child(body)
        })
    }
}

impl Render for PluginInfo {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.frame.update(self.zoom.get());
        if !self.closing && !modal::closing(cx.entity_id(), cx) && !self.refresh_snapshot(cx) {
            self.closing = true;
            cx.defer_in(window, |_, w, cx| {
                modal::close(cx.entity_id(), w, cx);
            });
        }
        let body = self.section_body(cx);
        let scale = self.owner.read(cx).manager.text_scale;
        let zoom = self.zoom.get();
        let tabs = design::tab_bar("plugin-info-sections")
            .when(zoom.factor() < 1., |bar| {
                bar.h(design::CONTROL_HEIGHT * zoom.factor())
            })
            .children(
                [
                    zh!("plugin.info.overview"),
                    zh!("plugin.info.features"),
                    zh!("plugin.info.runtime"),
                    zh!("plugin.info.feedback"),
                ]
                .map(|label| {
                    zoom.tab(label)
                        .max_h(design::CONTROL_HEIGHT * zoom.factor())
                }),
            )
            .selected_index(self.section as usize)
            .on_click(cx.listener(|info, index: &usize, window, cx| {
                let tabs = [
                    InfoTab::Overview,
                    InfoTab::Features,
                    InfoTab::Runtime,
                    InfoTab::Diagnostics,
                ];
                if let Some(&section) = tabs.get(*index)
                    && info.section != section
                {
                    ScrollContainer::cancel(window, cx);
                    info.section = section;
                    cx.notify();
                }
            }));
        zoom.group()
            .size_full()
            .min_h_0()
            .map(|v| zoom.text(v, design::TYPE_BODY, scale))
            .child(tabs)
            .child(
                div().flex_1().min_h_0().child(
                    ScrollContainer::vertical(
                        div()
                            .id(("plugin-info-body", self.section as usize))
                            .size_full()
                            .map(|v| zoom.scroll_gutter(v))
                            .child(body),
                    )
                    .with_subtle_scrollbar(),
                ),
            )
    }
}

impl LibraryWindow {
    // An owner confirmation can also arrive while a navigation link is fading out.
    fn plugin_info_blocked(&self) -> bool {
        self.state.activity.closing
            || self.exit_requested
            || self.script_leave.is_some()
            || self
                .state
                .activity
                .prompt
                .as_ref()
                .is_some_and(|p| !p.is_panel())
    }

    fn plugin_fact(
        &self,
        name: &'static str,
        value: impl Into<gpui_kit::SharedString>,
        cx: &App,
    ) -> Div {
        self.zoomed_plugin_fact(&OverviewFrame::FULL, name, value, cx)
    }

    fn zoomed_plugin_fact(
        &self,
        frame: &OverviewFrame,
        name: &'static str,
        value: impl Into<gpui_kit::SharedString>,
        cx: &App,
    ) -> Div {
        let scale = self.manager.text_scale;
        let zoom = frame.zoom;
        zoom.form_row()
            .items_start()
            .child(
                frame
                    .paragraph(
                        (name, 0usize),
                        name,
                        design::TYPE_PROPERTY_LABEL,
                        scale,
                        |text| Label::new(text).text_color(cx.theme().muted_foreground),
                    )
                    .w(px(96.) * scale * zoom.factor())
                    .flex_shrink_0(),
            )
            .child(
                frame
                    .paragraph((name, 1usize), value, design::TYPE_BODY, scale, Label::new)
                    .flex_1(),
            )
    }
}

impl LibraryWindow {
    pub(super) fn open_script_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let plugin = lesportal_protocol::SCRIPT_PLUGIN;
        if !self
            .state
            .packages
            .iter()
            .any(|p| p.manifest.plugin_id == plugin)
        {
            self.navigate(ShellPage::Catalog, cx);
            return;
        }
        self.navigate_window(ShellPage::Plugin(plugin.to_owned()), window, cx);
    }

    pub(super) fn reveal_requested_script_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.activity.closing
            || self
                .state
                .activity
                .script_settings_origin
                .is_some_and(|p| !p.still_foreground())
        {
            return;
        }
        self.open_script_settings(window, cx);
        if let Some(desktop) = &self.desktop {
            desktop.reveal();
        } else {
            window.activate_window();
        }
    }

    pub(super) fn open_managed_info(
        &mut self,
        id: &str,
        section: InfoTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page != ShellPage::Manage
            || window.has_active_dialog(cx)
            || self.state.activity.closing
            || self.plugin_has_draft(cx)
            || !self
                .state
                .packages
                .iter()
                .any(|p| p.manifest.plugin_id == id)
        {
            return;
        }
        if self.selected != id {
            self.select(id.to_owned(), window, cx);
        }
        self.manager.located = Some(id.to_owned());
        let index = self.home.index(&self.state, cx);
        let usage = self
            .package()
            .and_then(|p| super::plugin_settings_body::panel_usage(p, &index));
        self.show_plugin_info(section, usage, None, window, cx);
    }

    pub(super) fn show_plugin_info(
        &mut self,
        section: InfoTab,
        usage: Option<String>,
        at: Option<gpui_kit::Point<gpui_kit::Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) || self.state.activity.closing {
            return;
        }
        let Some(snapshot) = InfoSnapshot::selected(self) else {
            return;
        };
        let package = snapshot.package();
        let id = package.manifest.plugin_id.clone();
        let from_settings = matches!(&self.page, ShellPage::Plugin(plugin) if *plugin == id);
        if !from_settings && self.page != ShellPage::Manage {
            return;
        }
        let name = package.manifest.name.clone();
        let owner = cx.entity();
        let info = cx.new(|cx| {
            cx.observe(&owner, |_: &mut PluginInfo, _, cx| cx.notify())
                .detach();
            PluginInfo {
                owner,
                page: self.page.clone(),
                snapshot,
                usage,
                section,
                zoom: Cell::new(design::DialogZoom::FULL),
                frame: OverviewFrame::FULL,
                policy_action: self.action.clone(),
                closing: false,
            }
        });
        let host = cx.weak_entity();
        ScrollContainer::cancel(window, cx);
        // The settings info button exists only on the plugin page. On list
        // pages let Kit restore the focus it captured from the triggering row.
        if from_settings {
            self.manager_back.focus(window, cx);
        }
        let mut modal = modal::Modal::new(info, px(640.), at)
            .title(name)
            .height(|window| px(580.).min(window.viewport_size().height * 0.8));
        if !from_settings && section == InfoTab::Overview {
            modal = modal.overview_motion(|info| &info.zoom);
        }
        modal
            .draft_state(PluginInfo::draft_state)
            .on_dismiss(move |cx| {
                let _ = host.update(cx, |view, _| {
                    view.task_force_confirmation = None;
                    view.expanded_parameters = None;
                    // An edit started on the underlying settings page belongs
                    // to that page. Closing the overview must leave it intact.
                    if !from_settings || view.recording_edit.in_dialog() {
                        view.recording_edit = Default::default();
                    }
                });
            })
            .open(window, cx);
    }

    fn plugin_overview(
        &self,
        package: &InstalledPackage,
        usage: Option<&str>,
        frame: &OverviewFrame,
        cx: &mut Context<Self>,
    ) -> Div {
        let m = &package.manifest;
        let summary = self.manager_summary(package);
        let mut identity = frame
            .rows(Section::Identity)
            .child(self.zoomed_plugin_fact(
                frame,
                zh!("detail.version"),
                format!("v{}", m.version),
                cx,
            ))
            .child(match m.author() {
                Some(author) => self.zoomed_plugin_fact(
                    frame,
                    zh!("host.shell.pluginAuthor"),
                    author.to_owned(),
                    cx,
                ),
                None => self.zoomed_plugin_fact(
                    frame,
                    zh!("plugin.info.publisher"),
                    m.publisher.name.clone(),
                    cx,
                ),
            })
            .when_some(m.published_at(), |d, date| {
                d.child(self.zoomed_plugin_fact(
                    frame,
                    zh!("host.shell.pluginPublishedAt"),
                    date.to_owned(),
                    cx,
                ))
            })
            .child(self.zoomed_plugin_fact(frame, zh!("plugin.info.id"), m.plugin_id.clone(), cx))
            .child(self.zoomed_plugin_fact(
                frame,
                zh!("plugin.info.source"),
                match package.catalog_source_hash() {
                    Some(hash) => format!("{} / {hash}", zh!("official.title")),
                    None => package.source.clone(),
                },
                cx,
            ));
        if m.author().is_some() {
            identity = identity.child(self.zoomed_plugin_fact(
                frame,
                zh!("plugin.info.publisher"),
                m.publisher.name.clone(),
                cx,
            ));
        }
        let state = frame
            .rows(Section::Status)
            .child(self.zoomed_plugin_fact(
                frame,
                zh!("detail.enabledState"),
                if package.enabled {
                    zh!("detail.enabled")
                } else {
                    zh!("detail.disabled")
                },
                cx,
            ))
            .child(self.zoomed_plugin_fact(
                frame,
                zh!("detail.availability"),
                summary.availability_label(),
                cx,
            ))
            .when_some(summary.operation, |d, status| {
                d.child(self.zoomed_plugin_fact(frame, zh!("detail.currentOperation"), status, cx))
            })
            .when_some(self.background_status(package), |d, status| {
                d.child(self.zoomed_plugin_fact(frame, zh!("detail.background"), status, cx))
            });
        frame
            .rows(Section::Overview)
            .when(!m.description.trim().is_empty(), |d| {
                d.child(frame.paragraph(
                    "description",
                    m.description.trim().to_owned(),
                    design::TYPE_BODY,
                    self.manager.text_scale,
                    Label::new,
                ))
            })
            .child(state)
            .when_some(usage, |d, usage| {
                let scale = self.manager.text_scale;
                d.child(frame.paragraph(
                    "usage",
                    usage.to_owned(),
                    design::TYPE_AUXILIARY,
                    scale,
                    |value| design::muted(value, scale, cx),
                ))
            })
            .when(package.supports_recording_settings(), |d| {
                d.child(
                    frame
                        .zoom
                        .divided_group(cx)
                        .child(self.recording_settings(package, frame, true, cx)),
                )
            })
            .child(
                frame
                    .zoom
                    .divided_group(cx)
                    .child(frame.zoom.text(
                        design::section_title(
                            zh!("plugin.info.installation"),
                            self.manager.text_scale,
                        ),
                        design::TYPE_BODY,
                        self.manager.text_scale,
                    ))
                    .child(identity),
            )
            .into_element()
    }

    fn info_navigation_blocked(&self, cx: &App) -> bool {
        self.plugin_has_draft(cx) || self.recording_edit.dirty() || self.recording_edit.saving()
    }

    fn info_link(
        &self,
        dialog: EntityId,
        button: Button,
        cx: &mut Context<Self>,
        navigate: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Button {
        let installation = self.package().map(Installation::new);
        let page = self.page.clone();
        let available = move |view: &Self, cx: &App| {
            view.page == page
                && !view.plugin_info_blocked()
                && view.pending.is_none()
                && !view.info_navigation_blocked(cx)
                && installation
                    .as_ref()
                    .is_some_and(|plugin| view.selected == plugin.id && plugin.matches(view))
        };
        let navigate = Rc::new(navigate);
        button
            .link()
            .disabled(self.pending.is_some() || self.info_navigation_blocked(cx))
            .on_click(cx.listener(move |view, _, window, cx| {
                if !available(view, cx) {
                    return;
                }
                // Navigating now would invalidate the body on its first exit frame.
                let owner = cx.weak_entity();
                let available = available.clone();
                let navigate = navigate.clone();
                modal::close_then(dialog, window, cx, move |window, cx| {
                    let _ = owner.update(cx, |view, cx| {
                        if available(view, cx) {
                            navigate(view, window, cx);
                        }
                    });
                });
            }))
    }

    fn plugin_features(
        &self,
        package: &InstalledPackage,
        dialog: EntityId,
        cx: &mut Context<Self>,
    ) -> Div {
        let m = &package.manifest;
        let entries = self.plugin_catalog_entries(package);
        let mut body = design::group();
        if entries.is_empty() {
            body = body.child(
                design::body(Label::new(zh!("detail.noActions")), self.manager.text_scale)
                    .whitespace_normal(),
            );
        } else {
            let id = m.plugin_id.clone();
            let total = entries.len();
            let available = entries.iter().filter(|row| row.blocked.is_none()).count();
            body = body.child(
                design::form_row()
                    .flex_wrap()
                    .child(
                        design::actions()
                            .child(design::section_title(
                                zh!("detail.providedActions"),
                                self.manager.text_scale,
                            ))
                            .child(design::count_badge(
                                format!(
                                    zh!("detail.actionCount"),
                                    available = available,
                                    total = total
                                ),
                                self.manager.text_scale,
                                cx,
                            )),
                    )
                    .child(
                        self.info_link(
                            dialog,
                            main_style::button("features-catalog")
                                .label(zh!("plugin.info.openCatalog")),
                            cx,
                            move |view, window, cx| view.open_plugin_actions(&id, window, cx),
                        ),
                    ),
            );
            if self.info_navigation_blocked(cx) {
                body = body.child(
                    design::body(
                        Label::new(zh!("plugin.info.saveFirst")),
                        self.manager.text_scale,
                    )
                    .whitespace_normal(),
                );
            }
            for row in entries {
                let target = row.target;
                let mut title = design::compact_field().flex_1().child(
                    design::medium_body(Label::new(row.title.clone()), self.manager.text_scale)
                        .whitespace_normal(),
                );
                if target.config.is_some() {
                    title = title.child(design::muted(
                        format!("{} · {}", zh!("host.catalog.config"), row.source),
                        self.manager.text_scale,
                        cx,
                    ));
                }
                if let Some(issue) = row.blocked {
                    title = title.child(design::muted(issue, self.manager.text_scale, cx));
                }
                body = body.child(
                    design::divided_group(cx)
                        .flex_row()
                        .items_center()
                        .flex_wrap()
                        .child(
                            design::inline_row()
                                .flex_1()
                                .min_w(px(188.) * self.manager.text_scale)
                                .max_w_full()
                                .child(palette::icons::visible_action_tile(
                                    self.state.clone(),
                                    target.clone(),
                                ))
                                .child(title),
                        )
                        .child(
                            self.info_link(
                                dialog,
                                main_style::button(format!("feature-{target:?}"))
                                    .label(zh!("plugin.info.locateAction"))
                                    .accessibility_label(format!(
                                        "{} · {}",
                                        row.title,
                                        zh!("plugin.info.locateAction")
                                    )),
                                cx,
                                move |view, window, cx| {
                                    view.locate_plugin_action(
                                        &target.plugin,
                                        Some(&target),
                                        window,
                                        cx,
                                    )
                                },
                            ),
                        ),
                );
            }
        }
        if !m.dependencies.is_empty() || !m.capabilities.is_empty() || m.platform_issue().is_some()
        {
            body = body.child(
                design::divided_group(cx)
                    .child(design::section_title(
                        zh!("plugin.info.dependencies"),
                        self.manager.text_scale,
                    ))
                    .child(self.governance_fields(package)),
            );
            let id = &m.plugin_id;
            let missing = self.state.dependency_issue(id).is_some()
                || m.actions.iter().any(|a| {
                    self.state
                        .action_dependency_issue(id, &a.action_id)
                        .is_some()
                });
            if missing && !m.dependencies.is_empty() && m.platform_issue().is_none() {
                body = body.child(
                    div().flex().child(
                        self.info_link(
                            dialog,
                            main_style::button("features-import-dependency")
                                .label(zh!("manager.installDependency")),
                            cx,
                            |v, w, cx| v.pick_package_source(None, true, w, cx),
                        ),
                    ),
                );
            }
        }
        body
    }

    fn plugin_runtime(
        &self,
        package: &InstalledPackage,
        policy_action: &str,
        selector: gpui_kit::WeakEntity<PluginInfo>,
        cx: &mut Context<Self>,
    ) -> Div {
        let m = &package.manifest;
        let permissions = if m.requested_permissions.is_empty() {
            zh!("host.library.none").to_owned()
        } else {
            m.requested_permissions.join("、")
        };
        let mut content = design::group().child(self.plugin_fact(
            zh!("plugin.info.permissions"),
            permissions,
            cx,
        ));
        let mode = match m.runtime.as_ref().map(|r| r.mode.as_str()) {
            Some("scheduled") => zh!("host.runtime.scheduled"),
            Some("resident") => zh!("host.runtime.resident"),
            Some("onDemand") if !self.state.runtime.background_enabled(package) => {
                zh!("host.runtime.onDemand")
            }
            _ => zh!("manager.startOnEnable"),
        };
        content = content.child(self.plugin_fact(zh!("manager.runtimeMode"), mode, cx));
        if m.plugin_id == "org.lesportal.clipboard" {
            content = content.child(design::muted(
                zh!("official.clipboard"),
                self.manager.text_scale,
                cx,
            ));
        }
        let uses_ai = m
            .requested_permissions
            .iter()
            .any(|permission| permission == lesportal_protocol::AI_CAPABILITY);
        if uses_ai {
            let mut ai = design::divided_group(cx);
            if m.roles.iter().any(|role| role == "backgroundServices") {
                let status = if self.state.ai.background_allowed(package) {
                    zh!("detail.granted")
                } else {
                    zh!("detail.notGranted")
                };
                ai = ai
                    .child(self.plugin_fact(zh!("host.ai.background"), status, cx))
                    .child(
                        design::body(
                            Label::new(self.ai_background_hint()),
                            self.manager.text_scale,
                        )
                        .whitespace_normal(),
                    );
            }
            ai = ai.child(div().flex().child(self.info_link(
                selector.entity_id(),
                main_style::button("plugin-open-ai").label(zh!("host.ai.title")),
                cx,
                |view, window, cx| view.navigate_window(ShellPage::Ai, window, cx),
            )));
            content = content.child(ai);
        }
        if let Some(blocked) = self.settings_blocked_reason(package) {
            return content.child(
                design::body(Label::new(blocked), self.manager.text_scale).whitespace_normal(),
            );
        }
        if self.uninstall_delete_data.is_some() {
            return content;
        }
        // This is a policy scope, not an action selection: never replace the
        // JSON draft or the selected row in the action library.
        let action = m
            .actions
            .iter()
            .find(|a| a.action_id == policy_action)
            .or_else(|| m.actions.first());
        let mut scope = None;
        if package.enabled
            && m.actions.len() > 1
            && let Some(selected) = action
        {
            let options: Vec<_> = m
                .actions
                .iter()
                .map(|a| (a.action_id.clone(), m.action_title(a).to_owned()))
                .collect();
            let current = selected.action_id.clone();
            let choose = main_style::button("plugin-policy-action")
                .outline()
                .label(m.action_title(selected).to_owned())
                .max_w_full()
                .accessibility_label(format!(
                    "{} · {}",
                    zh!("plugin.info.pickPolicy"),
                    m.action_title(selected)
                ))
                .tooltip(m.action_title(selected).to_owned())
                .dropdown_caret(true)
                .dropdown_menu(move |mut menu, _, _| {
                    for (id, label) in &options {
                        let action = id.clone();
                        let selector = selector.clone();
                        menu = menu.item(
                            design::menu_item(label.clone())
                                .checked(*id == current)
                                .on_click(move |_, _, cx| {
                                    let _ = selector.update(cx, |info, cx| {
                                        info.policy_action = action.clone();
                                        cx.notify();
                                    });
                                }),
                        );
                    }
                    menu
                });
            scope = Some(
                design::form_row()
                    .flex_wrap()
                    .child(design::muted(
                        zh!("plugin.info.policyScope"),
                        self.manager.text_scale,
                        cx,
                    ))
                    .child(choose),
            );
        }
        if package.enabled {
            content = content.child(design::divided_group(cx).child(self.runtime_controls(
                package,
                action.map(|a| a.action_id.as_str()),
                scope,
                cx,
            )));
        }
        content.child(design::divided_group(cx).child(self.risk_controls(package, cx)))
    }

    fn plugin_diagnostics(
        &self,
        package: &InstalledPackage,
        dialog: EntityId,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = &package.manifest.plugin_id;
        let mut body = design::group().child(design::section_title(
            zh!("plugin.info.runtimeState"),
            self.manager.text_scale,
        ));
        for reason in self.package_issues(package) {
            body = body.child(design::error(reason, self.manager.text_scale, cx));
        }
        let draft = self.info_navigation_blocked(cx);
        let plugin = id.clone();
        let tasks = self.info_link(
            dialog,
            main_style::button("plugin-task-history").label(zh!("detail.taskHistory")),
            cx,
            move |v, w, cx| {
                v.navigate_window(ShellPage::Tasks, w, cx);
                if v.page == ShellPage::Tasks {
                    v.send(
                        Command::Activity(ActivityCommand::Filter(Some(plugin.clone()))),
                        cx,
                    );
                }
            },
        );
        body = body
            .child(
                design::body(
                    Label::new(self.package_status(package)),
                    self.manager.text_scale,
                )
                .whitespace_normal(),
            )
            .when_some(
                self.state.upgrades.get(id).filter(|u| !u.detail.is_empty()),
                |d, u| {
                    d.child(
                        design::auxiliary(Label::new(u.detail.clone()), self.manager.text_scale)
                            .whitespace_normal(),
                    )
                },
            )
            .child(design::actions().child(tasks))
            .when(draft, |d| {
                d.child(
                    design::body(
                        Label::new(zh!("plugin.info.saveFirst")),
                        self.manager.text_scale,
                    )
                    .whitespace_normal(),
                )
            });
        let allowed =
            self.settings_blocked_reason(package).is_none() && self.uninstall_delete_data.is_none();
        if allowed
            && package.enabled
            && matches!(
                self.state.sessions.get(id).map(|s| &s.phase),
                None | Some(SessionPhase::Failed(_) | SessionPhase::Exited { .. })
            )
        {
            let target = Installation::new(package);
            let field = Field::Plugin(target.clone(), PluginAction::Reconnect);
            let hash = package.content_hash.clone();
            let source = package.source.clone();
            body = body
                .child(
                    div().flex().child(
                        main_style::button("plugin-reconnect")
                            .outline()
                            .disabled(
                                self.pending.is_some() || draft || self.page_edits.saving(&field),
                            )
                            .label(zh!("host.library.reconnect"))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if v.selected == target.id
                                    && target.matches(v)
                                    && !v.info_navigation_blocked(cx)
                                {
                                    v.save_edit(
                                        Field::Plugin(target.clone(), PluginAction::Reconnect),
                                        Command::Governance(GovernanceCommand::Enable {
                                            plugin: target.id.clone(),
                                            hash: hash.clone(),
                                            source: source.clone(),
                                        }),
                                        cx,
                                    );
                                }
                            })),
                    ),
                )
                .children(self.edit_feedback(&field, cx));
        }
        body = body.child(self.runtime_diagnostics(package, cx)).child(
            design::divided_group(cx).child(self.plugin_fact(
                zh!("plugin.info.hash"),
                package.content_hash.chars().take(16).collect::<String>(),
                cx,
            )),
        );
        if let Some(saved) = self.saved_parameters(package, false, cx) {
            body = body.child(saved);
        }
        if allowed {
            body = body
                .child(design::divided_group(cx).child(self.activity_controls(package, cx)))
                .child(design::divided_group(cx).child(self.feedback_settings(package, cx)));
        }
        body
    }

    pub(super) fn detail_section(
        &self,
        key: &'static str,
        title: &'static str,
        contents: Div,
        cx: &mut Context<Self>,
    ) -> Accordion {
        design::detail_accordion(key)
            .item(|item| {
                item.open(self.detail_sections.contains(key))
                    .when(self.surfaces.glass, |item| item.bg(cx.theme().transparent))
                    .title(design::body(Label::new(title), self.manager.text_scale))
                    .map(|item| design::accordion_section(item, contents))
            })
            .on_toggle_click(cx.listener(move |v, open: &[usize], _, cx| {
                if open.is_empty() {
                    v.detail_sections.remove(key);
                } else {
                    v.detail_sections.insert(key);
                }
                cx.notify();
            }))
    }

    pub(super) fn detail_action_editor(
        &self,
        package: &InstalledPackage,
        form: palette::ParameterForm,
        form_enabled: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let busy = self.pending.is_some();
        design::field()
            .when(form.has_fields, |group| {
                group.child(
                    div().flex().child(
                        main_style::button("edit-parameters")
                            .ghost()
                            .label(if form.can_save {
                                zh!("library.form")
                            } else {
                                zh!("library.formOnly")
                            })
                            .disabled(!form_enabled)
                            .on_click(cx.listener(|v, _, window, cx| {
                                let target = crate::library::TargetId {
                                    plugin: v.selected.clone(),
                                    action: v.action.clone(),
                                    config: None,
                                };
                                v.open_palette(
                                    crate::desktop::TargetContext::capture(),
                                    Some(target),
                                    window,
                                    cx,
                                );
                            })),
                    ),
                )
            })
            .child(design::muted(
                lesportal_ui::zh!("library.input"),
                self.manager.text_scale,
                cx,
            ))
            .child(
                main_style::input(&self.input)
                    .aria_label(lesportal_ui::zh!("host.library.jsonLabel")),
            )
            .child(
                design::actions()
                    .child(
                        main_style::button("execute")
                            .primary()
                            .label(lesportal_ui::zh!("library.run"))
                            .disabled(
                                busy || self
                                    .state
                                    .action_dependency_issue(&self.selected, &self.action)
                                    .is_some(),
                            )
                            .on_click(cx.listener(|v, _, _, cx| v.submit(false, cx))),
                    )
                    .when(form.can_save_json, |actions| {
                        actions.child(
                            main_style::button("save-config")
                                .outline()
                                .label(if package.unavailable_configs.contains_key(&self.action) {
                                    zh!("host.library.replaceLegacy")
                                } else {
                                    zh!("library.save")
                                })
                                .disabled(busy)
                                .on_click(cx.listener(|v, _, _, cx| v.submit(true, cx))),
                        )
                    }),
            )
    }
}
