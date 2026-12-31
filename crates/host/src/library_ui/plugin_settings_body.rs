use super::palette::Candidate;
use super::plugin_settings_header::Installation;
use super::*;
use crate::library::{GovernanceCommand, TranslationReadingChange};
use gpui_kit::Div;
use lesportal_translation_preferences::{ReadingPalette, Source, Sources};
use lesportal_ui::{design, zh};

fn show_translation_card(package: &InstalledPackage) -> bool {
    package.manifest.plugin_id == lesportal_protocol::TRANSLATION_PLUGIN
}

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
    pub(super) fn translation_sources_card(
        &self,
        package: &InstalledPackage,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if !show_translation_card(package) {
            return None;
        }
        let supported = package.supports_translation_settings();
        let scale = self.manager.text_scale;
        let title = design::card_title(Label::new(zh!("translation.sources")), scale);
        if !supported {
            return Some(self.surfaces.card(cx).child(title).child(design::muted(
                zh!("plugin.info.translationUpgrade"),
                scale,
                cx,
            )));
        }
        let providers = package.translation_providers();
        let stored = self.state.translation_sources.as_ref()?;
        let count = stored.as_ref().ok().map(|sources| {
            providers
                .clone()
                .filter(|&source| sources.enabled(source))
                .count()
        });
        let hint = if count == Some(0) {
            zh!("plugin.info.translationPaused")
        } else {
            zh!("plugin.info.translation")
        };
        let mut card = self.surfaces.card(cx).child(
            design::compact_field()
                .child(
                    design::actions()
                        .child(title)
                        .when_some(count, |row, enabled| {
                            row.child(design::count_badge(
                                format!(
                                    zh!("translation.count"),
                                    enabled,
                                    providers.clone().count()
                                ),
                                scale,
                                cx,
                            ))
                        }),
                )
                .child(design::muted(hint, scale, cx)),
        );
        let sources = match stored {
            Ok(sources) => *sources,
            Err(message) => {
                card = card.child(design::error(message.clone(), scale, cx));
                Sources::NONE
            }
        };
        let blocked = self.settings_blocked_reason(package);
        if let Some(reason) = blocked {
            card = card.child(design::body(Label::new(reason), scale).whitespace_normal());
        }
        let mut choices = design::field().gap_0();
        for (index, provider) in providers.enumerate() {
            let (id, (label, hint)) = match provider {
                Source::Ai => (
                    "translation-source-ai",
                    (zh!("translation.platformAi"), zh!("plugin.info.aiHint")),
                ),
                Source::Uapi => (
                    "translation-source-uapi",
                    (zh!("translation.uapi"), zh!("plugin.info.uapiHint")),
                ),
                Source::IndexTranslate => (
                    "translation-source-index-translate",
                    (
                        zh!("translation.indexTranslate"),
                        zh!("plugin.info.indexTranslateHint"),
                    ),
                ),
                Source::Qq => (
                    "translation-source-qq",
                    (zh!("translation.qq"), zh!("plugin.info.qqHint")),
                ),
                Source::MyMemory => (
                    "translation-source-my-memory",
                    (zh!("translation.myMemory"), zh!("plugin.info.myMemoryHint")),
                ),
            };
            let checked = sources.enabled(provider);
            let field = super::page_edits::Field::Translation(provider);
            let hash = package.content_hash.clone();
            let source = package.source.clone();
            let toggle = design::switch(id)
                .checked(checked)
                .disabled(
                    blocked.is_some()
                        || self.pending.is_some()
                        || self.state.activity.closing
                        || self.page_edits.saving(&field),
                )
                .on_change(cx.listener(move |view, checked: &bool, _, cx| {
                    if !view.package().is_some_and(|p| {
                        p.content_hash == hash
                            && p.source == source
                            && p.supports_translation_settings()
                            && view.settings_blocked_reason(p).is_none()
                    }) {
                        return;
                    }
                    view.save_edit(
                        super::page_edits::Field::Translation(provider),
                        Command::Governance(
                            crate::library::GovernanceCommand::SaveTranslationSource {
                                hash: hash.clone(),
                                source: source.clone(),
                                provider,
                                enabled: *checked,
                            },
                        ),
                        cx,
                    );
                }));
            choices = choices
                .child(
                    design::switch_row(id, label, hint, toggle, scale, cx)
                        .py(design::ROW_PADDING_Y)
                        .when(index > 0, |row| {
                            row.border_t(design::HAIRLINE.pixels())
                                .border_color(cx.theme().border)
                        }),
                )
                .children(self.edit_feedback(&field, cx));
            if provider == Source::Ai && checked && !self.state.ai.enabled && blocked.is_none() {
                choices = choices.child(
                    design::actions().child(
                        crate::main_style::button("translation-configure-ai")
                            .outline()
                            .label(zh!("translation.configureAi"))
                            .disabled(
                                self.pending.is_some()
                                    || self.setting_editor.is_some()
                                    || self.page_edits.saving(&field),
                            )
                            .on_click(cx.listener(|view, _, window, cx| {
                                if view.setting_editor.is_none() {
                                    view.navigate_window(ShellPage::Ai, window, cx);
                                }
                            })),
                    ),
                );
            }
        }
        Some(card.child(choices))
    }

    pub(super) fn translation_reading_card(
        &self,
        package: &InstalledPackage,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if !package.supports_translation_reading() {
            return None;
        }
        let stored = self.state.translation_reading.as_ref()?;
        let scale = self.manager.text_scale;
        let target = Installation::new(package);
        let field = super::page_edits::Field::TranslationReading;
        let disabled = !target.can_change(self, cx) || self.page_edits.saving(&field);
        let save = move |view: &mut Self, change, cx: &mut Context<Self>| {
            if !target.can_change(view, cx) {
                return;
            }
            let Some(p) = target.current(view) else {
                return;
            };
            view.save_edit(
                super::page_edits::Field::TranslationReading,
                Command::Governance(GovernanceCommand::SaveTranslationReading {
                    hash: p.content_hash.clone(),
                    source: p.source.clone(),
                    change,
                }),
                cx,
            );
        };
        let palettes = [
            (ReadingPalette::SoftDark, zh!("translation.softDark")),
            (
                ReadingPalette::StandardDark,
                zh!("translation.standardDark"),
            ),
            (ReadingPalette::SoftLight, zh!("translation.softLight")),
        ];
        let selected = stored.as_ref().ok().and_then(|reading| {
            palettes
                .iter()
                .position(|(palette, _)| *palette == reading.palette)
        });
        let save_palette = save.clone();
        let options = design::radio_group("translation-reading-palette")
            .selected_index(selected)
            .children(palettes.iter().map(|&(_, label)| {
                design::radio_with_disabled(label, label, scale, disabled)
                    .py(design::ROW_PADDING_Y)
                    .px(design::ROW_PADDING_X)
            }))
            .disabled(disabled)
            .on_change(cx.listener(move |view, index: &usize, _, cx| {
                if let Some(&(palette, _)) = palettes.get(*index) {
                    save_palette(view, TranslationReadingChange::Palette(palette), cx);
                }
            }));
        let focus = design::switch("translation-focus-reading")
            .checked(stored.as_ref().is_ok_and(|reading| reading.focus))
            .disabled(disabled)
            .on_change(cx.listener(move |view, checked: &bool, _, cx| {
                save(view, TranslationReadingChange::Focus(*checked), cx);
            }));
        Some(
            self.surfaces
                .card(cx)
                .child(design::card_title(
                    Label::new(zh!("translation.readingPalette")),
                    scale,
                ))
                .when_some(stored.as_ref().err(), |card, error| {
                    card.child(design::error(error.clone(), scale, cx))
                })
                .child(options)
                .child(design::switch_row(
                    "translation-focus-reading",
                    zh!("translation.focusReading"),
                    zh!("translation.focusReadingHint"),
                    focus,
                    scale,
                    cx,
                ))
                .children(self.edit_feedback(&field, cx)),
        )
    }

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
        if let Some(editor) = self.search_settings(package, cx) {
            return Some(editor);
        }
        let manifest = &package.manifest;
        let has_fields = !manifest.settings.is_empty() || !package.unavailable_settings.is_empty();
        if !has_fields {
            return (!show_translation_card(package)
                && !package.supports_recording_settings()
                && !package.supports_clipboard_settings()
                && manifest.plugin_id != lesportal_protocol::SCRIPT_PLUGIN)
                .then(|| {
                    div().child(design::muted(
                        zh!("plugin.info.noSettings"),
                        self.manager.text_scale,
                        cx,
                    ))
                });
        }

        let mut settings = self.surfaces.card(cx);
        let blocked = self.settings_blocked_reason(package);
        if let Some(reason) = blocked {
            settings = settings.child(
                design::body(Label::new(reason), self.manager.text_scale)
                    .whitespace_normal()
                    .min_w_0(),
            );
        }
        Some(settings.child(self.plugin_setting_fields(package, blocked.is_some(), cx)))
    }
}
