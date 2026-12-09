use super::*;
use crate::{
    library::{PanelCommand, TargetId},
    main_style,
};
use gpui_kit::{Div, FontWeight, px};
use lesportal_ui::{CompactButtonStyle, CompactControlSize, compact_button, zh};
use std::collections::BTreeSet;

impl LibraryWindow {
    pub(super) fn plugin_actions_card(
        &self,
        package: &InstalledPackage,
        cx: &mut Context<Self>,
    ) -> Div {
        let manifest = &package.manifest;
        let plugin = &manifest.plugin_id;
        let scale = self.manager.text_scale;
        let muted = cx.theme().muted_foreground;
        let secondary = |text: String| {
            Label::new(text)
                .min_w_0()
                .max_w_full()
                .whitespace_normal()
                .text_size(main_style::AUXILIARY * scale)
                .line_height(px(20.) * scale)
                .text_color(muted)
        };
        let mut heading = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                Label::new(zh!("detail.providedActions"))
                    .text_size(main_style::CARD_TITLE * scale)
                    .font_weight(FontWeight::SEMIBOLD),
            );
        let ready = self.state.runtime_discoverable(plugin)
            && !self.state.pending_uninstalls.contains_key(plugin);
        let registered = self
            .desktop
            .as_ref()
            .map(|d| d.registered_keys())
            .unwrap_or_default();
        let mut rows = div().flex().flex_col().min_w_0();
        let mut available = 0;
        for action in &manifest.actions {
            let (status, usable) = if !package.enabled {
                (zh!("detail.disabled").into(), false)
            } else if let Some(reason) = self
                .state
                .action_dependency_issue(plugin, &action.action_id)
            {
                (format!("{} · {reason}", zh!("manager.unavailable")), false)
            } else if !ready {
                (zh!("manager.unavailable").into(), false)
            } else if self.state.activity.risk_policy(package, action) == "deny" {
                (zh!("detail.actionDenied").into(), false)
            } else {
                available += 1;
                (zh!("manager.available").into(), true)
            };
            let title = manifest.action_title(action);
            let target = TargetId::action(plugin, &action.action_id);
            let mut actions = div()
                .min_w_0()
                .max_w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(secondary(status));
            if plugin != AI_PROVIDER {
                let contract = usable.then(|| {
                    crate::catalog::action_contract(action, &package.content_hash, &package.source)
                });
                actions = actions.child(self.target_shortcut_controls(
                    target,
                    title,
                    contract,
                    &registered,
                    cx,
                ));
            }
            rows = rows.child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .py_2()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(
                        Label::new(title.to_owned())
                            .min_w_0()
                            .max_w_full()
                            .whitespace_normal()
                            .text_size(main_style::BODY * scale)
                            .line_height(px(24.) * scale),
                    )
                    .child(actions),
            );
        }
        let mut card = self.surfaces.card(cx);
        if manifest.actions.is_empty() {
            card = card
                .child(heading)
                .child(secondary(zh!("detail.noActions").into()));
        } else {
            heading = heading.child(secondary(format!(
                zh!("detail.actionCount"),
                total = manifest.actions.len(),
                available = available,
            )));
            card = card.child(heading).child(rows);
        }
        if plugin == AI_PROVIDER {
            card = card.child(secondary(zh!("detail.serviceShortcuts").into()));
        } else if !package.named_configs.is_empty() {
            card = card.child(self.config_shortcuts(package, &registered, cx));
        }
        card
    }

    pub(super) fn target_shortcut_controls(
        &self,
        target: TargetId,
        title: &str,
        contract: Option<String>,
        registered: &BTreeSet<String>,
        cx: &mut Context<Self>,
    ) -> Div {
        let binding = self.state.activity.bindings.iter().find(|b| {
            b.plugin == target.plugin && b.action == target.action && b.config == target.config
        });
        let busy = !self.state.writable || self.pending.is_some() || self.state.activity.closing;
        let size = CompactControlSize::new(self.manager.text_scale);
        let mut controls = div().flex().min_w_0().flex_wrap().items_center().gap_2();
        if let Some(bound) = binding {
            let state =
                if registered.contains(&bound.key) && self.state.binding_input(bound).is_some() {
                    zh!("desktop.registered")
                } else {
                    zh!("desktop.unregistered")
                };
            controls = controls.child(
                Label::new(format!("{} · {state}", bound.key))
                    .min_w_0()
                    .max_w_full()
                    .whitespace_normal()
                    .text_size(size.text_size())
                    .line_height(size.line_height()),
            );
        }
        if target.is_script() && target.config.is_none() {
            controls = controls.child(
                Label::new(zh!("detail.bindScriptConfig"))
                    .min_w_0()
                    .max_w_full()
                    .whitespace_normal()
                    .text_color(cx.theme().muted_foreground)
                    .text_size(size.text_size())
                    .line_height(size.line_height()),
            );
        } else {
            let label = if binding.is_some() {
                zh!("detail.changeShortcut")
            } else {
                zh!("palette.bind")
            };
            let edit_target = target.clone();
            controls = controls.child(compact_button(
                format!("action-key-edit-{target:?}"),
                label,
                CompactButtonStyle::Outline,
                busy || contract.is_none(),
                size,
                cx,
                |button| {
                    button
                        .accessibility_label(format!("{title} · {label}"))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            if let Some(contract) = &contract {
                                view.open_palette_with(
                                    Default::default(),
                                    palette::PaletteStart::Bind {
                                        target: edit_target.clone(),
                                        contract: contract.clone(),
                                    },
                                    window,
                                    cx,
                                );
                            }
                        }))
                },
            ));
        }
        if binding.is_some() {
            let label = zh!("desktop.unbind");
            controls = controls.child(compact_button(
                format!("action-key-clear-{target:?}"),
                label,
                CompactButtonStyle::Outline,
                busy,
                size,
                cx,
                |button| {
                    button
                        .accessibility_label(format!("{title} · {label}"))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.send(
                                Command::Panel(PanelCommand::Bind {
                                    target: target.clone(),
                                    key: None,
                                    expected_contract: None,
                                    reply: None,
                                }),
                                cx,
                            );
                        }))
                },
            ));
        }
        controls
    }
}
