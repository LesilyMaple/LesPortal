use super::*;
use crate::main_style;
use gpui_kit::{App, Div, FontWeight, px};
use lesportal_ui::zh;

impl LibraryWindow {
    pub(super) fn plugin_actions_card(&self, package: &InstalledPackage, cx: &App) -> Div {
        let manifest = &package.manifest;
        let plugin = &manifest.plugin_id;
        let scale = self.manager.text_scale;
        let secondary = |text: String| {
            Label::new(text)
                .min_w_0()
                .max_w_full()
                .whitespace_normal()
                .text_size(main_style::AUXILIARY * scale)
                .line_height(px(20.) * scale)
                .text_color(cx.theme().muted_foreground)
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
        let card = self.surfaces.card(cx);
        if manifest.actions.is_empty() {
            return card
                .child(heading)
                .child(secondary(zh!("detail.noActions").into()));
        }

        let ready = self.state.runtime_discoverable(plugin)
            && !self.state.pending_uninstalls.contains_key(plugin);
        let mut rows = div().flex().flex_col().min_w_0();
        let mut available = 0;
        for action in &manifest.actions {
            let status = if !package.enabled {
                zh!("detail.disabled").into()
            } else if let Some(reason) = self
                .state
                .action_dependency_issue(plugin, &action.action_id)
            {
                format!("{} · {reason}", zh!("manager.unavailable"))
            } else if !ready {
                zh!("manager.unavailable").into()
            } else if self.state.activity.risk_policy(package, action) == "deny" {
                zh!("detail.actionDenied").into()
            } else {
                available += 1;
                zh!("manager.available").into()
            };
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
                        Label::new(manifest.action_title(action).to_owned())
                            .min_w_0()
                            .max_w_full()
                            .whitespace_normal()
                            .text_size(main_style::BODY * scale)
                            .line_height(px(24.) * scale),
                    )
                    .child(secondary(status)),
            );
        }
        heading = heading.child(secondary(format!(
            zh!("detail.actionCount"),
            total = manifest.actions.len(),
            available = available,
        )));
        card.child(heading).child(rows)
    }
}
