use super::palette::Candidate;
use super::*;
use crate::main_style;
use gpui_kit::Div;
use lesportal_ui::{CompactButtonStyle, CompactControlSize, compact_button, zh};

pub(super) fn panel_usage(package: &InstalledPackage, index: &[Candidate]) -> Option<String> {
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
    pub(super) fn settings_blocked_reason(
        &self,
        package: &InstalledPackage,
    ) -> Option<&'static str> {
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
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let manifest = &package.manifest;
        let has_fields = !manifest.settings.is_empty() || !package.unavailable_settings.is_empty();
        let has_ai_settings = manifest.plugin_id == AI_PROVIDER;
        if !has_fields && !has_ai_settings {
            return None;
        }

        let size = CompactControlSize::new(self.manager.text_scale);
        let mut settings = self.surfaces.card(cx);
        if has_fields {
            let blocked = self.settings_blocked_reason(package);
            if let Some(reason) = blocked {
                settings = settings.child(
                    Label::new(reason)
                        .whitespace_normal()
                        .min_w_0()
                        .text_size(main_style::BODY * self.manager.text_scale)
                        .line_height(size.line_height()),
                );
            }
            settings = settings.child(self.plugin_setting_fields(package, blocked.is_some(), cx));
        }
        if has_ai_settings {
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
        Some(settings)
    }
}
