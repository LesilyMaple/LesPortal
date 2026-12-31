use super::super::plugin_actions::TargetField;
use super::*;
use gpui_kit::assets::IconName;

impl LibraryWindow {
    pub(super) fn catalog_detail(
        &self,
        row: &Entry,
        separate: bool,
        width: gpui_kit::Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let scale = self.manager.text_scale;
        let package = self
            .state
            .packages
            .iter()
            .find(|p| p.manifest.plugin_id == row.target.plugin);
        let busy = self.target_edit_blocked(package) || self.target_edits.deleting(&row.target);
        let owner = self.catalog_owner(row, package, cx);
        let favorite = row.favorite;
        let star = if favorite {
            zh!("palette.unfavorite")
        } else {
            zh!("palette.favorite")
        };
        let target = row.target.clone();
        let header = design::inline_row()
            .gap(design::GROUP_GAP)
            .child(self.catalog_icon_button(row, package, busy, cx))
            .child(
                design::compact_field()
                    .flex_1()
                    .child(
                        design::page_title(Label::new(row.title.clone()), scale)
                            .whitespace_normal(),
                    )
                    .child(owner)
                    .when_some(
                        self.target_edit_error(&row.target, TargetField::Favorite),
                        |info, reason| {
                            info.child(design::error(format!("{star} · {reason}"), scale, cx))
                        },
                    ),
            )
            .child(
                main_style::button("catalog-favorite")
                    .ghost()
                    .icon(lesportal_ui::kit_icon(if favorite {
                        gpui_kit::assets::IconName::StarFill
                    } else {
                        gpui_kit::assets::IconName::Star
                    }))
                    .toggled(favorite)
                    .tooltip(star)
                    .accessibility_label(star)
                    .disabled(
                        busy || row.blocked.is_some()
                            || self.target_edits.saving(&target, TargetField::Favorite),
                    )
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.save_target_edit(
                            target.clone(),
                            TargetField::Favorite,
                            |reply| PanelCommand::Favorite {
                                target: target.clone(),
                                enabled: !favorite,
                                reply: Some(reply),
                            },
                            cx,
                        );
                    })),
            );
        let mut pane = design::field().gap_0().flex_1().min_h_0();
        if separate {
            pane = pane.child(
                div()
                    .flex()
                    .flex_none()
                    .px(main_style::PAGE_PADDING)
                    .pt(design::GROUP_GAP)
                    .child(
                        main_style::back_button("catalog-back", zh!("host.catalog.back"))
                            .track_focus(&self.catalog.back)
                            .on_click(cx.listener(|view, _, window, cx| {
                                ScrollContainer::cancel(window, cx);
                                view.catalog.detail = false;
                                view.catalog
                                    .query
                                    .read(cx)
                                    .focus_handle(cx)
                                    .focus(window, cx);
                                cx.notify();
                            })),
                    ),
            );
        }
        let mut body = design::card_stack()
            .p(main_style::PAGE_PADDING)
            .pr(design::COMPACT_INSET)
            .child(header);
        if let Some(reason) = row.issue() {
            let reason = if reason == zh!("detail.disabled") {
                zh!("host.catalog.disabled")
            } else {
                reason
            };
            let mut alert = design::actions().child(
                design::feedback_row(design::FeedbackTone::Warning, reason.to_owned(), scale, cx)
                    .min_w(px(140.) * scale)
                    .max_w_full()
                    .flex_1(),
            );
            if let Some(package) = package.filter(|_| row.blocked.is_some()) {
                let id = row.target.plugin.clone();
                let disabled = !package.enabled;
                alert = alert.child(
                    main_style::button("catalog-locate-plugin")
                        .link()
                        .label(if disabled {
                            zh!("action.manage")
                        } else {
                            zh!("manager.seeReason")
                        })
                        .on_click(cx.listener(move |view, _, window, cx| {
                            let tab =
                                (!disabled).then_some(super::super::detail::InfoTab::Features);
                            view.open_manager_target(&id, tab, window, cx);
                        })),
                );
            }
            body = body.child(alert);
        }
        // The trigger text and the switches take priority over the leading icons.
        let show_icons = fits_trigger_icons(width, scale);
        let mut triggers = self.surfaces.card(cx).gap_0().py_0();
        for entry in [
            ActionEntrypoint::Palette,
            ActionEntrypoint::Shortcut,
            ActionEntrypoint::Wheel,
        ] {
            triggers =
                triggers.child(self.catalog_trigger(row, package, entry, busy, show_icons, cx));
        }
        body = body.child(
            design::group()
                .child(design::card_title(
                    Label::new(zh!("host.catalog.triggers")),
                    scale,
                ))
                .child(triggers),
        );

        if let Some(package) = package {
            if row.target.plugin != lesportal_protocol::SCRIPT_PLUGIN
                && (row.target.config.is_none() || row.blocked.is_none())
                && let Some(action) = package
                    .manifest
                    .actions
                    .iter()
                    .find(|a| a.action_id == row.target.action)
                && let Some(form) = palette::ParameterForm::for_action(action)
                && (row.target.config.is_none() || form.has_fields)
            {
                body = body.child(self.catalog_advanced(row, package, form, busy, cx));
            }
            if let Some(delete) = self.catalog_delete_config(row, package, cx) {
                body = body.child(delete);
            }
        }
        let viewport = div()
            .id(format!("catalog-detail-{:?}", row.target))
            .size_full()
            .child(body);
        let scroll = ScrollContainer::tracked_vertical(
            "catalog-detail",
            &self.catalog.detail_scroll,
            viewport,
            cx,
        );
        pane.child(
            div()
                .min_h_0()
                .flex_1()
                .child(scroll.with_subtle_scrollbar()),
        )
    }

    fn catalog_owner(
        &self,
        row: &Entry,
        package: Option<&InstalledPackage>,
        cx: &mut Context<Self>,
    ) -> Div {
        let scale = self.manager.text_scale;
        let mut metadata = design::actions().max_w_full();
        let mut source = Vec::new();
        if row.title != row.plugin || package.is_none() {
            source.push(row.plugin.as_str());
        }
        if row.target.config.is_some() {
            if row.source != row.plugin {
                source.push(row.source.as_str());
            }
            source.push(zh!("host.catalog.config"));
        }
        if !source.is_empty() {
            metadata = metadata.child(design::muted(source.join(" · "), scale, cx).max_w_full());
        }
        let Some(package) = package else {
            return metadata;
        };
        let (icon, status) = match (package.enabled, row.plugin == row.title) {
            (true, same) => (
                IconName::CircleCheck,
                if same {
                    zh!("action.enabled")
                } else {
                    zh!("detail.enabled")
                },
            ),
            (false, same) => (
                IconName::CircleStop,
                if same {
                    zh!("action.disabled")
                } else {
                    zh!("detail.disabled")
                },
            ),
        };
        let has_settings = super::super::manager::has_settings(package);
        let label = if has_settings {
            zh!("library.settings")
        } else {
            zh!("host.shell.pluginInfo")
        };
        let installation = super::super::plugin_settings_header::Installation::new(package);
        metadata
            .child(
                design::inline_row()
                    .gap(design::COMPACT_INSET)
                    .child(
                        lesportal_ui::kit_icon(icon)
                            .size_4()
                            .text_color(if package.enabled {
                                cx.theme().primary
                            } else {
                                cx.theme().muted_foreground
                            }),
                    )
                    .child(design::muted(status, scale, cx)),
            )
            .child(
                main_style::button("catalog-open-plugin")
                    .link()
                    .accessibility_label(format!("{} · {label}", row.plugin))
                    .child(design::auxiliary(div(), scale).child(label))
                    .child(lesportal_ui::kit_icon(IconName::ChevronRight).size_4())
                    .on_click(cx.listener(move |view, _, window, cx| {
                        if !view
                            .state
                            .packages
                            .iter()
                            .any(|p| installation.represents(p))
                        {
                            return;
                        }
                        if has_settings {
                            view.navigate_window(
                                ShellPage::Plugin(installation.id.clone()),
                                window,
                                cx,
                            );
                        } else {
                            view.open_manager_target(
                                &installation.id,
                                Some(super::super::detail::InfoTab::Overview),
                                window,
                                cx,
                            );
                        }
                    })),
            )
    }

    fn catalog_trigger(
        &self,
        row: &Entry,
        package: Option<&InstalledPackage>,
        entry: ActionEntrypoint,
        busy: bool,
        show_icons: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let scale = self.manager.text_scale;
        let target = &row.target;
        let busy = busy
            || self
                .target_edits
                .saving(target, TargetField::Entrypoint(entry))
            || (entry == ActionEntrypoint::Shortcut
                && self.target_edits.saving(target, TargetField::Binding));
        let action = package.and_then(|p| {
            p.manifest
                .actions
                .iter()
                .find(|a| a.action_id == target.action)
        });
        let contract = package.and_then(|p| p.action_contract(&target.action));
        let supported = action.is_some_and(|a| a.supports_entrypoint(entry));
        let enabled =
            action.is_some_and(|a| self.state.action_entrypoint_enabled(target, a, entry));
        let available = row.blocked.is_none() && supported;
        let (label, hint) = match entry {
            ActionEntrypoint::Palette => (
                zh!("library.palette"),
                if enabled {
                    zh!("host.catalog.shown")
                } else {
                    zh!("host.catalog.hidden")
                }
                .to_owned(),
            ),
            ActionEntrypoint::Shortcut => (
                zh!("detail.shortcutEntrypoint"),
                row.key_status.clone().unwrap_or_else(|| {
                    if enabled {
                        zh!("task.noBinding")
                    } else {
                        zh!("host.catalog.off")
                    }
                    .to_owned()
                }),
            ),
            ActionEntrypoint::Wheel => (
                zh!("host.catalog.wheel"),
                match (enabled, row.slots.count) {
                    (false, 0) => zh!("host.catalog.off").to_owned(),
                    (false, _) => zh!("host.catalog.wheelOff").to_owned(),
                    (_, 0) => zh!("wheel.unbound").to_owned(),
                    (_, _) if available => self.catalog_wheel_hint(row),
                    (_, count) => format!(zh!("host.catalog.wheelSlots"), count),
                },
            ),
        };
        let hint = if entry == ActionEntrypoint::Shortcut && row.key_status.is_some() {
            hint
        } else if entry == ActionEntrypoint::Wheel && row.slots.count != 0 && !available {
            format!(
                "{} · {}",
                format!(zh!("host.catalog.wheelSlots"), row.slots.count),
                zh!("host.catalog.blocked")
            )
        } else if row.blocked.is_some() {
            zh!("host.catalog.blocked").to_owned()
        } else if !supported {
            zh!("host.catalog.unsupported").to_owned()
        } else {
            hint
        };
        let text = design::compact_field()
            .flex_1()
            .child(design::section_title(label, scale).whitespace_normal())
            .child(design::muted(hint, scale, cx))
            .when_some(
                self.target_edit_error(target, TargetField::Entrypoint(entry)),
                |info, reason| info.child(design::error(reason.to_owned(), scale, cx)),
            );
        let info = design::inline_row()
            .min_w(px(if show_icons { 166. } else { 126. }) * scale)
            .max_w_full()
            .flex_1()
            .gap(design::GROUP_GAP)
            .when(show_icons, |d| {
                let icon = match entry {
                    ActionEntrypoint::Palette => IconName::SquareTerminal,
                    ActionEntrypoint::Shortcut => IconName::Keyboard,
                    ActionEntrypoint::Wheel => IconName::ChartPie,
                };
                d.child(
                    lesportal_ui::kit_icon(icon)
                        .size(design::TOOL_ICON_SIZE * scale)
                        .text_color(cx.theme().primary),
                )
            })
            .child(text);
        let mut actions = design::actions().max_w_full().justify_end();
        if entry == ActionEntrypoint::Shortcut {
            let bind_contract = contract.clone().filter(|_| enabled && available);
            actions = actions.child(self.target_shortcut_controls(row, bind_contract, busy, cx));
        }
        if entry == ActionEntrypoint::Wheel {
            actions =
                actions.child(self.catalog_wheel_button(row, enabled && available && !busy, cx));
        }
        let edited = target.clone();
        actions = actions.child(
            design::switch(format!("catalog-toggle-{entry:?}-{edited:?}"))
                .checked(enabled)
                .disabled(busy || !available)
                .accessibility_label(format!("{} · {label}", row.title))
                .on_change(cx.listener(move |view, checked: &bool, _, cx| {
                    let Some(contract) = &contract else { return };
                    view.save_target_edit(
                        edited.clone(),
                        TargetField::Entrypoint(entry),
                        |reply| PanelCommand::SetEntrypoint {
                            target: edited.clone(),
                            entry,
                            enabled: *checked,
                            expected_contract: contract.clone(),
                            reply: Some(reply),
                        },
                        cx,
                    );
                })),
        );
        design::form_row()
            .flex_wrap()
            .min_h(main_style::ROW_MIN_HEIGHT)
            .py(design::CARD_PADDING)
            .when(entry != ActionEntrypoint::Palette, |d| {
                d.border_t(design::HAIRLINE.pixels())
                    .border_color(cx.theme().border)
            })
            .child(info)
            .child(actions)
    }

    fn catalog_advanced(
        &self,
        row: &Entry,
        package: &InstalledPackage,
        form: palette::ParameterForm,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let target = row.target.clone();
        let named = target.config.is_some();
        let expanded = self.catalog.advanced
            && (named || (self.selected == target.plugin && self.action == target.action));
        let toggle = main_style::button("catalog-advanced")
            .ghost()
            .icon(lesportal_ui::kit_icon(if expanded {
                gpui_kit::assets::IconName::ChevronDown
            } else {
                gpui_kit::assets::IconName::ChevronRight
            }))
            .label(zh!("host.catalog.advanced"))
            .toggled(expanded)
            .disabled(!expanded && busy)
            .on_click(cx.listener(move |view, _, window, cx| {
                // Merely browsing the catalog must never retarget or reset the JSON draft.
                if !expanded && !named {
                    if view.selected != target.plugin {
                        view.select(target.plugin.clone(), window, cx);
                    }
                    if view.action != target.action {
                        view.select_action(target.action.clone(), window, cx);
                    }
                }
                view.catalog.advanced = !expanded;
                cx.notify();
            }));
        let mut group = design::field().child(div().flex().child(toggle));
        if expanded {
            // The form lives in the floating panel and can only edit a published target.
            // The raw JSON editor remains independent of the panel preference.
            let target = row.target.clone();
            let palette = ActionEntrypoint::Palette;
            let supported = package
                .manifest
                .actions
                .iter()
                .any(|a| a.action_id == target.action && a.supports_entrypoint(palette));
            let enabled = self.state.entrypoint_enabled(&target, palette);
            if form.has_fields && row.blocked.is_none() && !enabled {
                group = group.child(design::muted(
                    if supported {
                        zh!("host.catalog.needPalette")
                    } else {
                        zh!("host.catalog.noForm")
                    },
                    self.manager.text_scale,
                    cx,
                ));
            }
            let form_enabled = enabled && !busy && row.blocked.is_none();
            if named {
                let edit = main_style::button("catalog-edit-config")
                    .outline()
                    .label(if form.can_save {
                        zh!("host.catalog.editConfig")
                    } else {
                        zh!("form.only")
                    })
                    .disabled(!form_enabled)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.open_palette(
                            crate::desktop::TargetContext::capture(),
                            Some(target.clone()),
                            window,
                            cx,
                        );
                    }));
                group = group.child(div().flex().child(edit));
            } else {
                group = group.child(self.surfaces.card(cx).child(self.detail_action_editor(
                    package,
                    form,
                    form_enabled,
                    cx,
                )));
            }
        }
        group
    }
}
