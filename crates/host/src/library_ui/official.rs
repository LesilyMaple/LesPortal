use super::*;
use crate::{library::OfficialCommand, main_style};
use gpui_kit::{Div, assets::IconName, px};
use lesportal_ui::{design, zh};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct OfficialPage {
    selected: BTreeSet<String>,
    pub(super) show_location_options: bool,
}

impl LibraryWindow {
    pub(super) fn official_busy(&self) -> bool {
        self.pending.is_some()
            || self.picking
            || !self.state.writable
            || self.state.activity.closing
            || self.uninstall_delete_data.is_some()
            || self.state.official.busy.is_some()
            || self.preparing_profile()
    }

    fn official_error(&self, cx: &Context<Self>) -> Option<Label> {
        self.state
            .official
            .error
            .as_ref()
            .map(|error| design::error(error.clone(), self.manager.text_scale, cx))
    }

    fn installed_entry(&self, id: &str) -> Option<&InstalledPackage> {
        self.state
            .packages
            .iter()
            .find(|p| p.manifest.plugin_id == id)
    }

    pub(super) fn official_setup(&self, cx: &mut Context<Self>) -> Div {
        let scale = self.manager.text_scale;
        let mut list = self.surfaces.card(cx);
        let mut available = 0;
        for entry in &self.state.official.entries {
            let id = &entry.plugin_id;
            let Some(package) = self.installed_entry(id) else {
                continue;
            };
            if !self.state.official.installed.contains(id)
                || !self.state.official.bundled.contains(id)
                || package.enabled
            {
                continue;
            }
            let background = if id == "org.lesportal.clipboard" {
                Some(zh!("official.clipboard"))
            } else if package
                .manifest
                .roles
                .iter()
                .any(|r| r == "backgroundServices")
            {
                Some(zh!("official.background"))
            } else {
                None
            };
            let key = id.clone();
            let checkbox = design::checkbox(format!("setup-{id}"))
                .label(entry.name.clone())
                .accessibility_label(background.map_or_else(
                    || entry.name.clone(),
                    |hint| format!("{} · {hint}", entry.name),
                ))
                .tab_stop(true)
                .max_w_full()
                .map(|v| design::body(v, scale))
                .checked(self.official.selected.contains(id))
                .disabled(self.official_busy())
                .on_change(cx.listener(move |v, on, _, cx| {
                    if *on {
                        v.official.selected.insert(key.clone());
                    } else {
                        v.official.selected.remove(&key);
                    }
                    cx.notify();
                }));
            let details = design::compact_field()
                .flex_1()
                .child(checkbox)
                .child(design::muted(entry.description.clone(), scale, cx))
                .when_some(background, |d, hint| {
                    d.child(
                        design::emphasized_auxiliary(Label::new(hint), scale).whitespace_normal(),
                    )
                });
            list = list.child(
                div()
                    .flex()
                    .gap(design::GROUP_GAP)
                    .when(available != 0, |row| {
                        row.pt(design::GROUP_GAP)
                            .border_t(design::HAIRLINE.pixels())
                            .border_color(cx.theme().border)
                    })
                    .child(palette::plugin_tile(id, cx))
                    .child(details),
            );
            available += 1;
        }
        div().flex().justify_center().child(
            design::group()
                .w_full()
                .max_w(px(840.) * scale)
                .child(
                    design::actions()
                        .child(design::page_title(
                            Label::new(zh!("official.setupTitle")),
                            scale,
                        ))
                        .child(design::count_badge(
                            format!(zh!("official.setupCount"), available),
                            scale,
                            cx,
                        )),
                )
                .child(design::muted(zh!("official.setupHint"), scale, cx))
                .children(self.official_error(cx))
                .child(
                    design::actions().child(
                        main_style::button("cloud-restore")
                            .outline()
                            .label("从云端或备份恢复")
                            .disabled(self.official_busy())
                            .on_click(cx.listener(|v, _, _, cx| v.navigate(ShellPage::Cloud, cx))),
                    ),
                )
                .when(self.can_switch_profile(), |d| {
                    d.child(self.profile_card(cx))
                })
                .when(available > 0, |d| d.child(list)),
        )
    }

    pub(super) fn setup_footer(&self, cx: &mut Context<Self>) -> Div {
        let count = self.official.selected.len();
        div()
            .flex()
            .flex_none()
            .justify_center()
            .border_t(design::HAIRLINE.pixels())
            .border_color(cx.theme().border)
            .px(main_style::PAGE_PADDING)
            .py(design::GROUP_GAP)
            .child(
                design::actions()
                    .w_full()
                    .max_w(px(840.) * self.manager.text_scale)
                    .child(
                        design::muted(
                            format!(zh!("official.selected"), count),
                            self.manager.text_scale,
                            cx,
                        )
                        .flex_grow(1.),
                    )
                    .child(
                        main_style::button("setup-skip")
                            .ghost()
                            .label(zh!("official.skip"))
                            .disabled(self.official_busy())
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.send(
                                    Command::Official(OfficialCommand::FinishSetup(Vec::new())),
                                    cx,
                                );
                            })),
                    )
                    .child(
                        main_style::button("setup-enable")
                            .primary()
                            .label(zh!("official.enableSelected"))
                            .disabled(self.official_busy() || count == 0)
                            .on_click(cx.listener(|v, _, _, cx| {
                                let ids = v.official.selected.iter().cloned().collect();
                                v.send(Command::Official(OfficialCommand::FinishSetup(ids)), cx);
                            })),
                    ),
            )
    }

    fn official_status(&self, available: usize) -> String {
        let state = &self.state.official;
        match state.busy.as_deref() {
            Some("") => zh!("official.checking").into(),
            Some("*") => zh!("official.updating").into(),
            Some(id) => {
                let name = self
                    .installed_entry(id)
                    .map(|p| p.manifest.name.as_str())
                    .unwrap_or(id);
                format!(zh!("official.processing"), name)
            }
            None if !state.has_sources => zh!("manager.noSource").into(),
            None if state.checked => format!(zh!("official.checked"), available),
            None => zh!("official.offline").into(),
        }
    }

    pub(super) fn official_refresh(&self, cx: &mut Context<Self>) -> Button {
        let state = &self.state.official;
        let hint = if state.has_sources {
            zh!("official.offline")
        } else {
            zh!("manager.noSource")
        };
        main_style::button("official-refresh")
            .ghost()
            .icon(palette::kit_icon(IconName::RefreshCw))
            .label(zh!("official.check"))
            .tooltip(hint)
            .accessibility_label(format!("{} · {hint}", zh!("official.check")))
            .disabled(self.official_busy() || !state.has_sources)
            .on_click(cx.listener(|v, _, _, cx| {
                let state = &v.state.official;
                if v.page == ShellPage::Manage
                    && state.available
                    && state.has_sources
                    && !v.official_busy()
                {
                    v.send(Command::Official(OfficialCommand::Refresh), cx);
                }
            }))
    }

    pub(super) fn official_tools(
        &self,
        visible_updates: usize,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let state = &self.state.official;
        if !state.available {
            return None;
        }
        let pending = self
            .state
            .packages
            .iter()
            .filter(|p| self.state.upgrade_pending(&p.manifest.plugin_id))
            .count();
        let available = state.updates.len();
        if state.has_sources
            && !state.checked
            && state.busy.is_none()
            && state.error.is_none()
            && !state.has_update_errors()
            && pending == 0
            && available == 0
        {
            return None;
        }
        let status = div()
            .flex()
            .flex_col()
            .flex_grow(1.)
            .min_w(px(200.))
            .max_w_full()
            .map(|v| design::auxiliary(v, self.manager.text_scale))
            .text_color(cx.theme().muted_foreground)
            .when(state.busy.is_some() || !state.has_update_errors(), |d| {
                d.child(self.official_status(available))
            })
            .children(self.update_failure_summary(cx))
            .when(pending > 0, |d| {
                d.child(div().child(format!(zh!("official.pending"), pending)))
            });
        let row = design::actions().child(status).when(available > 0, |d| {
            let hidden = available.saturating_sub(visible_updates);
            let label = format!(zh!("official.updateAll"), available);
            let hint = (hidden > 0).then(|| format!(zh!("manager.outsideFilter"), hidden));
            let accessible = match &hint {
                Some(text) => format!("{label} · {text}"),
                None => label.clone(),
            };
            d.child(
                design::actions()
                    .child(
                        main_style::button("official-show-updates")
                            .link()
                            .label(zh!("manager.viewUpdates"))
                            .on_click(cx.listener(|v, _, window, cx| {
                                v.show_manager_updates(window, cx);
                            })),
                    )
                    .child(
                        main_style::button("official-update-all")
                            .outline()
                            .label(label)
                            .accessibility_label(accessible)
                            .disabled(self.official_busy())
                            .on_click(cx.listener(|v, _, _, cx| {
                                if v.page == ShellPage::Manage
                                    && !v.official_busy()
                                    && !v.state.official.updates.is_empty()
                                {
                                    v.send(Command::Official(OfficialCommand::UpdateAll), cx);
                                }
                            })),
                    )
                    .when_some(hint, |row, text| {
                        row.child(design::muted(text, self.manager.text_scale, cx))
                    }),
            )
        });
        Some(design::field().child(row).children(self.official_error(cx)))
    }
}
