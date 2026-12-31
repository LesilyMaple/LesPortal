use super::super::{detail::InfoTab, plugin_settings_header::Installation};
use super::*;
use crate::library::{ActivityCommand, OfficialCommand, TargetId};
use gpui_kit::{Anchor, Role};

#[derive(Clone, Copy)]
enum RowAction {
    Settings,
    Actions,
    RepairAction,
    Info(InfoTab),
    Tasks,
    Maintenance,
    Upgrade { zip: bool },
    Uninstall,
}

fn invalid_action(package: &InstalledPackage) -> Option<TargetId> {
    let manifest = &package.manifest;
    let first = package.unavailable_configs.keys().next()?;
    let action = manifest
        .actions
        .iter()
        .find(|action| package.unavailable_configs.contains_key(&action.action_id));
    let id = action.map_or(first, |a| &a.action_id);
    let mut target = TargetId::action(&manifest.plugin_id, id);
    // Only the base action's JSON editor can replace a legacy saved slot.
    // When the action or that editor is gone, show the broken slot itself.
    if manifest.plugin_id == lesportal_protocol::SCRIPT_PLUGIN
        || !action
            .and_then(palette::ParameterForm::for_action)
            .is_some_and(|form| form.can_save_json)
    {
        target.config = Some(crate::catalog::LEGACY_CONFIG.into());
    }
    Some(target)
}

impl RowAction {
    fn blocked(view: &LibraryWindow, cx: &App) -> bool {
        view.page != ShellPage::Manage
            || view.state.activity.closing
            || view.picking
            || view.plugin_has_draft(cx)
            || view.uninstall_delete_data.is_some()
    }

    fn run(
        self,
        target: &Installation,
        view: &mut LibraryWindow,
        window: &mut Window,
        cx: &mut Context<LibraryWindow>,
    ) {
        if Self::blocked(view, cx) {
            return;
        }
        // A popup may survive a package replacement, a re-sort or an uninstall.
        if !target.matches(view) {
            view.local_error = Some(zh!("manager.outdated").into());
            cx.notify();
            return;
        }
        let id = &target.id;
        match self {
            Self::Settings => {
                view.navigate_window(ShellPage::Plugin(id.clone()), window, cx);
            }
            Self::Actions => view.open_plugin_actions(id, window, cx),
            Self::RepairAction => {
                if let Some(action) = target.current(view).and_then(invalid_action) {
                    view.locate_action_repair(&action, window, cx);
                }
            }
            Self::Info(section) => view.open_managed_info(id, section, window, cx),
            Self::Maintenance => view.manage_plugin(id, window, cx),
            Self::Tasks => {
                if view.pending.is_some() {
                    return;
                }
                view.navigate_window(ShellPage::Tasks, window, cx);
                if view.page == ShellPage::Tasks {
                    view.send(
                        Command::Activity(ActivityCommand::Filter(Some(id.clone()))),
                        cx,
                    );
                }
            }
            Self::Upgrade { zip } if target.can_change(view, cx) => {
                view.manage_plugin(id, window, cx);
                view.pick_package_source(Some(id.clone()), zip, window, cx);
            }
            Self::Uninstall if target.can_change(view, cx) => {
                view.manage_plugin(id, window, cx);
                view.uninstall_delete_data = Some(false);
                view.local_error = None;
                cx.notify();
            }
            Self::Upgrade { .. } | Self::Uninstall => {}
        }
    }
}

impl LibraryWindow {
    fn installed_menu(
        &self,
        package: &InstalledPackage,
        name: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let target = Installation::new(package);
        let actions = !package.manifest.actions.is_empty();
        let owner = cx.weak_entity();
        let busy = self.pending.is_some();
        let locked = !target.can_change(self, cx);
        let sources = self.state.official.available;
        let source_locked = locked || self.official_busy();
        main_style::button(format!("installed-more-{}", target.id))
            .ghost()
            .w(main_style::CONTROL_HEIGHT)
            .icon(palette::kit_icon(IconName::Ellipsis))
            .tooltip(zh!("palette.more"))
            .accessibility_label(format!(zh!("manager.rowAction"), name, zh!("palette.more")))
            .disabled(RowAction::blocked(self, cx))
            .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
                let item = |label: &'static str, action: RowAction| {
                    let target = target.clone();
                    let owner = owner.clone();
                    design::menu_item(label).on_click(move |_, window, app| {
                        let _ = owner.update(app, |view, cx| action.run(&target, view, window, cx));
                    })
                };
                if actions {
                    menu = menu.item(item(zh!("manager.showActions"), RowAction::Actions));
                }
                menu = menu
                    .item(item(
                        zh!("plugin.info.runtime"),
                        RowAction::Info(InfoTab::Runtime),
                    ))
                    .item(item(
                        zh!("plugin.info.feedback"),
                        RowAction::Info(InfoTab::Diagnostics),
                    ))
                    .item(item(zh!("detail.taskHistory"), RowAction::Tasks).disabled(busy))
                    .separator();
                if sources {
                    let owner = owner.clone();
                    let target = target.clone();
                    menu = menu.item(
                        design::menu_item(zh!("manager.sourceMenu"))
                            .disabled(source_locked)
                            .on_click(move |event, window, app| {
                                let _ = owner.update(app, |view, cx| {
                                    view.edit_update_source(
                                        &target,
                                        modal::origin(event),
                                        window,
                                        cx,
                                    )
                                });
                            }),
                    );
                }
                menu.item(
                    item(zh!("manager.upgradeZip"), RowAction::Upgrade { zip: true })
                        .disabled(locked),
                )
                .item(
                    item(
                        zh!("manager.upgradeDirectory"),
                        RowAction::Upgrade { zip: false },
                    )
                    .disabled(locked),
                )
                .separator()
                .item(item(zh!("plugin.info.uninstall"), RowAction::Uninstall).disabled(locked))
            })
    }

    pub(super) fn installed_row(
        &self,
        index: usize,
        segment: design::ListSegment,
        narrow: bool,
        same_name: bool,
        show_tooltips: bool,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let package = &self.state.packages[index];
        let m = &package.manifest;
        let id = &m.plugin_id;
        let name = if same_name {
            format!("{} · {id}", m.name)
        } else {
            m.name.clone()
        };
        let official = &self.state.official;
        let update = official.updates.get(id);
        let version = match update {
            Some(entry) => format!("v{} → v{}", m.version, entry.version),
            None => format!("v{}", m.version),
        };
        let summary = self.installed_summary(index);
        let rolled_back = self
            .state
            .upgrades
            .get(id)
            .is_some_and(|u| u.phase == UpgradePhase::RolledBack);
        let repair_settings =
            summary.operation.is_none() && !package.unavailable_settings.is_empty();
        let repair_actions = summary.operation.is_none() && !package.unavailable_configs.is_empty();
        let status = if repair_settings || repair_actions {
            format!(
                zh!("detail.needsRepair"),
                settings = package.unavailable_settings.len(),
                configs = package.unavailable_configs.len(),
            )
        } else if rolled_back && summary.operation.is_none() && !summary.attention {
            zh!("host.upgrade.rolledBack").to_owned()
        } else {
            summary.row_text(package.enabled)
        };
        let status_line = summary.attention || summary.operation.is_some() || rolled_back;
        let scale = self.manager.text_scale;
        let title = design::inline_row()
            .flex_wrap()
            .gap_y_0()
            .child(
                design::section_title(name.clone(), scale)
                    .min_w_0()
                    .max_w_full()
                    .whitespace_normal(),
            )
            .child(
                design::caption(Label::new(version.clone()), scale)
                    .text_color(cx.theme().muted_foreground)
                    .min_w_0()
                    .max_w_full()
                    .whitespace_normal(),
            )
            .when(
                (!status_line && (!package.enabled || summary.show_status(package.enabled)))
                    || (!package.enabled && (repair_settings || repair_actions || rolled_back)),
                |row| {
                    let state = if package.enabled {
                        status.as_str()
                    } else {
                        zh!("manager.disabled")
                    };
                    row.child(design::muted(state.to_owned(), scale, cx))
                },
            );
        let description = if m.description.trim().is_empty() {
            m.actions
                .iter()
                .take(3)
                .map(|a| m.action_title(a))
                .collect::<Vec<_>>()
                .join("、")
        } else {
            m.description.trim().to_owned()
        };
        let text = design::compact_field()
            .child(title)
            .when(!description.is_empty(), |d| {
                d.child(design::muted(description, scale, cx).w_full().line_clamp(2))
            })
            .when(
                !package.enabled
                    && id == "org.lesportal.clipboard"
                    && self.state.runtime.background_enabled(package),
                |d| d.child(design::muted(zh!("official.clipboard"), scale, cx)),
            )
            .children(self.toggle_feedback(package, cx))
            .when_some(update.map(|u| u.repository.as_str()), |d, repo| {
                d.child(design::muted(
                    format!(zh!("manager.sourceRelease"), repo),
                    scale,
                    cx,
                ))
            })
            .children(self.manager_feedback(package, cx))
            .when_some(official.update_error(id), |d, error| {
                d.child(design::error(error.to_owned(), scale, cx))
            })
            .when(status_line, |d| {
                d.child(if summary.attention {
                    design::error(status.clone(), scale, cx)
                } else {
                    design::muted(status.clone(), scale, cx)
                })
            });
        let target = Installation::new(package);
        let action = RowAction::Info(InfoTab::Overview);
        let facts = format!("{version} · {status}");
        let label = format!(zh!("manager.openRow"), name, facts);
        // Give only the identity area the row's pointer and keyboard handlers.
        // Controls below are siblings so Enter, Space and clicks stay local.
        let blocked = RowAction::blocked(self, cx);
        let details = design::list_row(format!("installed-row-{id}"), false, blocked, cx)
            .role(Role::Button)
            .accessibility_label(label)
            .child(plugin_identity(id, text, cx))
            .when(!blocked, |item| {
                item.focusable()
                    .tab_stop(true)
                    .when(show_tooltips, |item| {
                        let tooltip = format!("{} · {id}\n{}", m.name, zh!("manager.seeDetails"));
                        item.tooltip(move |window, cx| design::tooltip(tooltip.clone(), window, cx))
                    })
                    .on_click(cx.listener(move |view, _, window, cx| {
                        action.run(&target, view, window, cx);
                    }))
            });

        let mut controls = plugin_controls(narrow);
        if summary.operation.is_some() || rolled_back || summary.attention {
            let target = Installation::new(package);
            let (label, action) = if repair_settings {
                (zh!("manager.repair"), RowAction::Settings)
            } else if repair_actions {
                (zh!("manager.repair"), RowAction::RepairAction)
            } else if summary.operation.is_none() && summary.attention {
                (
                    zh!("manager.seeReason"),
                    RowAction::Info(InfoTab::Diagnostics),
                )
            } else if summary.attention || rolled_back {
                (zh!("manager.maintenance"), RowAction::Maintenance)
            } else {
                (zh!("manager.processing"), RowAction::Maintenance)
            };
            controls = controls.child(
                main_style::button(format!("installed-operation-{id}"))
                    .outline()
                    .label(label)
                    .accessibility_label(format!(zh!("manager.rowAction"), name, label))
                    .disabled(blocked)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        action.run(&target, view, window, cx);
                    })),
            );
        }
        if let Some(entry) = update {
            let target = Installation::new(package);
            let sha256 = entry.sha256.clone();
            let working = matches!(official.busy.as_deref(), Some(job) if job == id || job == "*");
            let label = if working {
                zh!("official.working")
            } else {
                zh!("official.update")
            };
            controls = controls.child(
                main_style::button(format!("installed-update-{id}"))
                    .outline()
                    .label(label)
                    .accessibility_label(format!(zh!("manager.rowAction"), name, label))
                    .disabled(self.official_busy() || !target.can_change(self, cx))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        if view.official_busy()
                            || view.page != ShellPage::Manage
                            || !target.can_change(view, cx)
                        {
                            return;
                        }
                        let state = &view.state.official;
                        if state
                            .updates
                            .get(&target.id)
                            .is_some_and(|u| u.sha256 == sha256)
                        {
                            if view.selected != target.id {
                                view.select(target.id.clone(), window, cx);
                            }
                            view.send(
                                Command::Official(OfficialCommand::Update {
                                    plugin: target.id.clone(),
                                    sha256: sha256.clone(),
                                }),
                                cx,
                            );
                        }
                    })),
            );
        }
        if has_settings(package) && !repair_settings {
            let target = Installation::new(package);
            let label = zh!("manager.settings");
            controls = controls.child(
                main_style::button(format!("installed-settings-{id}"))
                    .ghost()
                    .label(label)
                    .accessibility_label(format!(zh!("manager.rowAction"), name, label))
                    .disabled(blocked)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        RowAction::Settings.run(&target, view, window, cx);
                    })),
            );
        }
        controls = controls
            .child(self.managed_toggle(index, cx))
            .child(self.installed_menu(package, &name, cx));
        self.plugin_row_surface(
            segment,
            narrow,
            design::SplitContent::Details {
                row: details,
                controls,
                located: self.manager.located.as_ref() == Some(id),
            },
            cx,
        )
    }
}
