use super::*;
use crate::{library::TargetId, main_style};
use gpui_kit::Div;
use lesportal_ui::{CompactButtonStyle, CompactControlSize, compact_button, zh};
use std::{collections::BTreeSet, ops::Range};

pub(super) fn named_config_page(
    requested: usize,
    total: usize,
    buttons: [&'static str; 2],
    set_page: fn(&mut LibraryWindow, usize),
    cx: &mut Context<LibraryWindow>,
) -> (Range<usize>, Option<Div>) {
    const PAGE_SIZE: usize = 25;
    let pages = total.div_ceil(PAGE_SIZE);
    let current = requested.min(pages.saturating_sub(1));
    let start = current * PAGE_SIZE;
    let end = (start + PAGE_SIZE).min(total);
    if pages <= 1 {
        return (start..end, None);
    }

    let mut navigation = div().flex().flex_wrap().items_center().gap_2().child(
        Label::new(format!(
            zh!("library.configPage"),
            first = start + 1,
            last = end,
            total = total,
        ))
        .text_size(main_style::AUXILIARY),
    );
    for (id, label, page) in [
        (
            buttons[0],
            zh!("library.pagePrevious"),
            current.checked_sub(1),
        ),
        (
            buttons[1],
            zh!("library.pageNext"),
            (current + 1 < pages).then_some(current + 1),
        ),
    ] {
        navigation = navigation.child(
            main_style::button(id)
                .outline()
                .label(label)
                .disabled(page.is_none())
                .on_click(cx.listener(move |view, _, _, cx| {
                    if let Some(page) = page {
                        set_page(view, page);
                        cx.notify();
                    }
                })),
        );
    }
    (start..end, Some(navigation))
}

impl LibraryWindow {
    pub(super) fn config_shortcuts(
        &self,
        package: &InstalledPackage,
        registered: &BTreeSet<String>,
        cx: &mut Context<Self>,
    ) -> Div {
        let expanded = self.shortcut_config_page.is_some();
        let total = package.named_configs.len();
        let label = if expanded {
            format!(zh!("detail.configShortcutsCollapse"), total = total)
        } else {
            format!(zh!("detail.configShortcutsExpand"), total = total)
        };
        let size = CompactControlSize::new(self.manager.text_scale);
        let mut section = div()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().flex().child(compact_button(
                "toggle-config-shortcuts",
                label,
                CompactButtonStyle::Outline,
                false,
                size,
                cx,
                |button| {
                    button
                        .toggled(expanded)
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.set_shortcut_config_page(
                                view.shortcut_config_page.is_none().then_some(0),
                            );
                            cx.notify();
                        }))
                },
            )));
        let Some(requested) = self.shortcut_config_page else {
            return section;
        };
        let (range, navigation) = named_config_page(
            requested,
            total,
            ["previous-shortcut-config-page", "next-shortcut-config-page"],
            |view, page| view.set_shortcut_config_page(Some(page)),
            cx,
        );
        section = section.children(navigation);
        let manifest = &package.manifest;
        let plugin = &manifest.plugin_id;
        let ready = self.state.runtime_discoverable(plugin)
            && !self.state.pending_uninstalls.contains_key(plugin);
        for config in &package.named_configs[range] {
            let target = TargetId {
                plugin: plugin.clone(),
                action: config.action.clone(),
                config: Some(config.id.clone()),
            };
            let action = manifest
                .actions
                .iter()
                .find(|a| a.action_id == config.action);
            let title = format!(
                zh!("wheel.actionConfig"),
                action.map_or(config.action.as_str(), |a| manifest.action_title(a)),
                config.name,
            );
            let can_bind = ready
                && config.parameters.is_ok()
                && action.is_some_and(|action| {
                    self.state.activity.risk_policy(package, action) != "deny"
                        && self
                            .state
                            .action_dependency_issue(plugin, &action.action_id)
                            .is_none()
                });
            let contract = if can_bind {
                package.action_contract(&config.action)
            } else {
                None
            };
            let mut row = div()
                .flex()
                .flex_col()
                .min_w_0()
                .gap_1()
                .border_t_1()
                .border_color(cx.theme().border)
                .py_2()
                .child(
                    Label::new(title.clone())
                        .min_w_0()
                        .whitespace_normal()
                        .text_size(size.text_size())
                        .line_height(size.line_height()),
                );
            if let Err(reason) = &config.parameters {
                row = row.child(
                    Label::new(reason.clone())
                        .min_w_0()
                        .whitespace_normal()
                        .text_size(main_style::AUXILIARY * self.manager.text_scale)
                        .text_color(cx.theme().danger),
                );
            }
            section = section.child(
                row.child(self.target_shortcut_controls(target, &title, contract, registered, cx)),
            );
        }
        section
    }
}
