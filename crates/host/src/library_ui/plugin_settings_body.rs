use super::palette::Candidate;
use super::*;
use crate::main_style;
use gpui_kit::Div;
use lesportal_ui::{CompactButtonStyle, CompactControlSize, compact_button, zh};

fn panel_usage(package: &InstalledPackage, index: &[Candidate]) -> Option<String> {
    let manifest = &package.manifest;
    // Free-text variants follow the ordinary entries and share their targets.
    let mut entries = index
        .iter()
        .take_while(|candidate| !candidate.use_query)
        .filter(|candidate| candidate.entry.target.plugin == manifest.plugin_id);
    let first = entries.next()?;
    Some(if entries.next().is_some() {
        format!(zh!("host.shell.searchPanelPlugin"), manifest.name)
    } else {
        format!(zh!("host.shell.usePanelEntry"), first.entry.title)
    })
}

impl LibraryWindow {
    fn settings_blocked_reason(&self, package: &InstalledPackage) -> Option<&'static str> {
        let id = &package.manifest.plugin_id;
        if !self.state.writable {
            Some(zh!("host.shell.settingsReadOnly"))
        } else if package.pending_uninstall.is_some()
            || self.state.pending_uninstalls.contains_key(id)
        {
            Some(zh!("host.shell.settingsDuringUninstall"))
        } else if self.state.pending_disables.contains(id) {
            Some(zh!("host.shell.settingsDuringDisable"))
        } else if self
            .state
            .upgrades
            .get(id)
            .is_some_and(|upgrade| upgrade.phase.blocks())
        {
            Some(zh!("host.shell.settingsDuringUpgrade"))
        } else {
            None
        }
    }

    pub(super) fn plugin_settings_body(
        &self,
        package: &InstalledPackage,
        panel_index: &[Candidate],
        cx: &mut Context<Self>,
    ) -> Div {
        let manifest = &package.manifest;
        let size = CompactControlSize::new(self.manager.text_scale);
        let has_fields = !manifest.settings.is_empty() || !package.unavailable_settings.is_empty();
        let mut settings = self.surfaces.card(cx);
        let notice = if has_fields {
            self.settings_blocked_reason(package)
        } else {
            (manifest.plugin_id != AI_PROVIDER).then_some(zh!("host.shell.noPluginSettings"))
        };
        if let Some(notice) = notice {
            settings = settings.child(
                Label::new(notice)
                    .whitespace_normal()
                    .min_w_0()
                    .text_size(main_style::BODY * self.manager.text_scale)
                    .line_height(size.line_height()),
            );
        } else if has_fields {
            settings = settings.child(self.governance_fields(package, cx));
        }
        if manifest.plugin_id == AI_PROVIDER {
            settings = settings.child(div().flex().child(compact_button(
                "plugin-ai-settings",
                zh!("host.ai.title"),
                CompactButtonStyle::Outline,
                false,
                size,
                cx,
                |button| {
                    button.on_click(cx.listener(|view, _, _, cx| view.navigate(ShellPage::Ai, cx)))
                },
            )));
        }
        if let Some(hint) = panel_usage(package, panel_index) {
            settings = settings.child(
                Label::new(hint)
                    .whitespace_normal()
                    .min_w_0()
                    .text_size(main_style::BODY * self.manager.text_scale)
                    .line_height(size.line_height()),
            );
        }

        let plugin_id = manifest.plugin_id.clone();
        let management = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(compact_button(
                "shell-manage-plugin",
                zh!("host.shell.manageThis"),
                CompactButtonStyle::Outline,
                false,
                size,
                cx,
                |button| {
                    button.on_click(cx.listener(move |view, _, window, cx| {
                        view.open_manager_detail(plugin_id.clone(), window, cx);
                    }))
                },
            ))
            .child(
                Label::new(zh!("host.shell.manageScope"))
                    .whitespace_normal()
                    .min_w_0()
                    .text_size(main_style::AUXILIARY * self.manager.text_scale)
                    .line_height(size.line_height())
                    .text_color(cx.theme().muted_foreground),
            );
        div()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(main_style::CARD_GAP)
            .child(settings)
            .child(management)
    }
}
