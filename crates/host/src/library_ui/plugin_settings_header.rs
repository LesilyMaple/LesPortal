use super::page_edits::{Field, PluginAction};
use super::*;
use crate::{library::GovernanceCommand, main_style};
use gpui_kit::{App, Div, component::switch::Switch};
use lesportal_ui::{CompactControlSize, design, zh};

// A menu may still be open when a new revision of the same plugin is installed.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Installation {
    pub(super) id: String,
    hash: String,
    source: String,
}

impl Installation {
    pub(super) fn new(package: &InstalledPackage) -> Self {
        Self {
            id: package.manifest.plugin_id.clone(),
            hash: package.content_hash.clone(),
            source: package.source.clone(),
        }
    }

    pub(super) fn current<'a>(&self, view: &'a LibraryWindow) -> Option<&'a InstalledPackage> {
        match &view.page {
            ShellPage::Plugin(id) if id == &self.id && view.selected == *id => {}
            ShellPage::Manage => {}
            _ => return None,
        }
        view.state.packages.iter().find(|p| self.represents(p))
    }

    pub(super) fn represents(&self, p: &InstalledPackage) -> bool {
        p.manifest.plugin_id == self.id && p.content_hash == self.hash && p.source == self.source
    }

    pub(super) fn matches(&self, view: &LibraryWindow) -> bool {
        self.current(view).is_some()
    }

    pub(super) fn can_change(&self, view: &LibraryWindow, cx: &App) -> bool {
        !view.state.activity.closing
            && !view.picking
            && view.pending.is_none()
            && view.uninstall_delete_data.is_none()
            && !view.state.upgrade_pending(&self.id)
            && !view.plugin_has_draft(cx)
            && self
                .current(view)
                .is_some_and(|p| view.settings_blocked_reason(p).is_none())
    }

    fn can_toggle(&self, view: &LibraryWindow, cx: &App) -> bool {
        self.can_change(view, cx)
            && !view
                .page_edits
                .saving(&Field::Plugin(self.clone(), PluginAction::Toggle))
            && !matches!(
                view.state.sessions.get(&self.id).map(|s| &s.phase),
                Some(SessionPhase::Starting | SessionPhase::Handshaking { .. })
            )
    }
}

impl LibraryWindow {
    pub(super) fn toggle_feedback(&self, package: &InstalledPackage, cx: &App) -> Option<Div> {
        self.edit_feedback(
            &Field::Plugin(Installation::new(package), PluginAction::Toggle),
            cx,
        )
    }

    pub(super) fn plugin_has_draft(&self, cx: &App) -> bool {
        self.setting_editor.is_some()
            || self.has_script_draft(cx)
            || self.search_draft(cx).is_some()
    }

    pub(super) fn managed_toggle(&self, index: usize, cx: &mut Context<Self>) -> Switch {
        let package = &self.state.packages[index];
        let target = Installation::new(package);
        design::switch(format!("plugin-enabled-{}", target.id))
            .tab_stop(true)
            .accessibility_label(format!(
                "{} · {}",
                package.manifest.name,
                zh!("detail.enabledState")
            ))
            .tooltip(self.plugin_settings_status(index))
            .checked(package.enabled)
            .disabled(!target.can_toggle(self, cx))
            .on_change(cx.listener(move |view, enabled: &bool, _, cx| {
                if !target.can_toggle(view, cx)
                    || target.current(view).is_none_or(|p| p.enabled == *enabled)
                {
                    return;
                }
                let command = if *enabled {
                    Command::Governance(GovernanceCommand::Enable {
                        plugin: target.id.clone(),
                        hash: target.hash.clone(),
                        source: target.source.clone(),
                    })
                } else {
                    Command::Disable(target.id.clone())
                };
                view.save_edit(
                    Field::Plugin(target.clone(), PluginAction::Toggle),
                    command,
                    cx,
                );
            }))
    }

    pub(super) fn plugin_settings_header(
        &self,
        index: usize,
        usage: Option<String>,
        show_identity: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let package = &self.state.packages[index];
        let manifest = &package.manifest;
        let target = Installation::new(package);
        let scale = self.manager.text_scale;
        let size = CompactControlSize::new(scale);
        let manage = target.clone();
        let link = main_style::button("plugin-manage")
            .outline()
            .label(zh!("host.shell.manage"))
            .disabled(self.setting_editor.is_some() || self.saving_form())
            .on_click(cx.listener(move |view, event, window, cx| {
                if manage.matches(view) && view.search_draft(cx).is_some() {
                    view.navigate_from_control(ShellPage::Manage, modal::origin(event), window, cx);
                } else if manage.matches(view) {
                    view.manage_plugin(&manage.id, window, cx);
                }
            }));
        let info = main_style::button("plugin-info-button")
            .ghost()
            .when(show_identity, |button| button.size(size.target_height()))
            .when(!show_identity, |button| {
                button.label(zh!("host.shell.pluginInfo"))
            })
            .icon(lesportal_ui::kit_icon(gpui_kit::assets::IconName::Info))
            .accessibility_label(zh!("host.shell.pluginInfo"))
            .tooltip(zh!("host.shell.pluginInfo"))
            .track_focus(&self.manager_back)
            .on_click(cx.listener(move |view, event, window, cx| {
                if target.matches(view) {
                    view.show_plugin_info(
                        super::detail::InfoTab::Overview,
                        usage.clone(),
                        Some(modal::origin(event)),
                        window,
                        cx,
                    );
                }
            }));
        let identity = design::inline_row()
            .max_w_full()
            .when(show_identity, |row| {
                row.child(
                    super::palette::plugin_icon(&manifest.plugin_id)
                        .size(design::HEADER_ICON_SIZE * scale)
                        .flex_shrink_0(),
                )
                .child(
                    design::page_title(Label::new(manifest.name.clone()), scale)
                        .min_w_0()
                        .truncate(),
                )
            })
            .child(info);
        let controls = design::actions()
            .max_w_full()
            .child(self.managed_toggle(index, cx))
            .children(self.plugin_cloud_control(package, cx))
            .child(link);
        design::field()
            .child(
                design::form_row()
                    .flex_wrap()
                    .child(identity)
                    .child(controls),
            )
            .children(self.toggle_feedback(package, cx))
            .when(
                self.setting_editor.is_some() || self.has_script_draft(cx),
                |column| column.child(design::muted(zh!("plugin.info.saveFirst"), scale, cx)),
            )
    }

    // Keep recovery and confirmations in the scrolling body, so a long list of
    // affected calls never pushes the confirm/cancel controls outside the window.
    pub(super) fn plugin_operation(
        &self,
        package: &InstalledPackage,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let id = &package.manifest.plugin_id;
        let waiting = self.state.pending_uninstalls.contains_key(id);
        let disabling = self.state.pending_disables.contains(id);
        let blocking = self.state.upgrade_pending(id);
        let confirmation = package
            .pending_uninstall
            .or(self.uninstall_delete_data.filter(|_| !blocking));
        let progress = self
            .state
            .upgrades
            .get(id)
            .filter(|p| p.phase != UpgradePhase::Completed);
        if !waiting && !disabling && confirmation.is_none() && progress.is_none() {
            return None;
        }
        let mut panel = self.surfaces.card(cx);
        if waiting {
            panel = panel.child(
                design::body(
                    Label::new(self.package_status(package)),
                    self.manager.text_scale,
                )
                .whitespace_normal(),
            );
            if let Some(target) = self.state.force_uninstall_target(id) {
                panel = panel.child(self.force_uninstall(package, target, cx));
            }
        } else if let Some(delete_data) = confirmation {
            return Some(self.uninstall_confirmation(package, delete_data, cx));
        } else if disabling {
            panel = panel.child(
                design::body(
                    Label::new(self.package_status(package)),
                    self.manager.text_scale,
                )
                .whitespace_normal(),
            );
            if !blocking && self.state.can_retry_disable(id) {
                let target = Installation::new(package);
                let field = Field::Plugin(target.clone(), PluginAction::RetryDisable);
                panel = panel
                    .child(
                        div().flex().child(
                            main_style::button("retry-disable")
                                .outline()
                                .label(zh!("host.library.retryDisable"))
                                .disabled(
                                    self.pending.is_some()
                                        || !self.state.writable
                                        || self.state.activity.closing
                                        || self.page_edits.saving(&field),
                                )
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    if target.matches(v)
                                        && v.selected == target.id
                                        && v.state.can_retry_disable(&target.id)
                                    {
                                        v.save_edit(
                                            Field::Plugin(
                                                target.clone(),
                                                PluginAction::RetryDisable,
                                            ),
                                            Command::Disable(target.id.clone()),
                                            cx,
                                        );
                                    }
                                })),
                        ),
                    )
                    .children(self.edit_feedback(&field, cx));
            }
        } else if let Some(progress) = progress {
            panel = panel.child(self.upgrade_panel(id, progress, cx));
        }
        for reason in self.package_issues(package) {
            panel = panel.child(design::error(reason, self.manager.text_scale, cx));
        }
        Some(panel)
    }
}
