use super::*;
use gpui_kit::assets::IconName;
use lesportal_ui::{
    Appearance, CompactControlSize, MaterialPreference, Mode, window_material_status,
};

struct SettingsLayout {
    scale: f32,
    control_width: Pixels,
    stacked: bool,
}

impl SettingsLayout {
    fn new(window: &Window, scale: f32) -> Self {
        let inner = window.viewport_size().width
            - sidebar_layout(window).1
            - (main_style::PAGE_PADDING.pixels()
                + main_style::CARD_PADDING.pixels()
                + design::HAIRLINE.pixels())
                * 2.;
        let scale = scale.max(1.);
        let preferred = px(320.) * scale;
        Self {
            scale,
            control_width: preferred.min(inner.max(px(0.))),
            // Leave room for the longest label and an uninterrupted gap.
            stacked: inner < preferred + px(128.) * scale + px(24.),
        }
    }

    fn section(&self, title: &'static str, card: Div) -> Div {
        design::group()
            .flex_none()
            .child(design::card_title(div(), self.scale).child(title))
            .child(card)
    }

    fn row(&self, label: &'static str, control: impl IntoElement) -> Div {
        design::form_row()
            .flex_none()
            .min_h(main_style::ROW_MIN_HEIGHT * self.scale)
            .py(design::GROUP_GAP * 0.5)
            .when(self.stacked, |row| {
                row.flex_col()
                    .items_start()
                    .justify_start()
                    .gap(design::FIELD_GAP)
                    .py(design::GROUP_GAP)
            })
            .child(design::body(div(), self.scale).child(label))
            .child(control)
    }

    fn choices<T: Copy + PartialEq + 'static>(
        &self,
        id: &'static str,
        title: &'static str,
        options: [(T, &'static str); 3],
        current: T,
        field: fn(&mut Appearance) -> &mut T,
        cx: &mut Context<LibraryWindow>,
    ) -> Div {
        let vertical = self.control_width < (px(56.) * self.scale + px(16.)) * 3.;
        let size = CompactControlSize::new(self.scale);
        let mut group = design::segmented(id, self.control_width, vertical, cx);
        for (i, (value, label)) in options.into_iter().enumerate() {
            let selected = current == value;
            let button = design::segment((id, i), title, label, selected, vertical, size, cx)
                .on_click(cx.listener(move |view, _, window, cx| {
                    let mut prefs = view.requested_appearance();
                    if *field(&mut prefs) != value {
                        *field(&mut prefs) = value;
                        view.material_strength.editing = None;
                        view.change_appearance(prefs, window, cx);
                    }
                }));
            group = group.child(button);
        }
        self.row(title, group)
    }
}

impl LibraryWindow {
    fn window_settings(
        &self,
        layout: &SettingsLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let prefs = self.requested_appearance();
        let mut card = self
            .surfaces
            .card(cx)
            .gap_0()
            .child(layout.choices(
                "settings-theme",
                zh!("host.theme.mode"),
                [
                    (Mode::System, zh!("theme.system")),
                    (Mode::Light, zh!("theme.light")),
                    (Mode::Dark, zh!("theme.dark")),
                ],
                prefs.mode,
                |p| &mut p.mode,
                cx,
            ))
            .child(layout.choices(
                "settings-material",
                zh!("host.theme.material"),
                [
                    (MaterialPreference::Solid, zh!("host.theme.solid")),
                    (MaterialPreference::Frosted, zh!("host.theme.frosted")),
                    (MaterialPreference::Gaussian, zh!("host.theme.gaussian")),
                ],
                prefs.material,
                |p| &mut p.material,
                cx,
            ));
        if let Some((label, slider, value)) = self.material_strength.control(prefs, window, cx) {
            let control = design::inline_row()
                .w(layout.control_width)
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .px(design::FIELD_GAP)
                        .child(slider),
                )
                .child(
                    design::auxiliary(div(), layout.scale)
                        .flex()
                        .justify_end()
                        .w(px(64.) * layout.scale)
                        .child(value),
                );
            card = card.child(layout.row(label, control));
        }
        if let Some(reason) = window_material_status(window).reason() {
            card = card.child(design::muted(reason, layout.scale, cx));
        }
        let general = card
            .child(
                layout
                    .row(zh!("desktop.close"), self.close_mode_menu(cx))
                    .mt(design::FIELD_GAP)
                    .border_t(design::HAIRLINE.pixels())
                    .border_color(cx.theme().border),
            )
            .when_some(self.login_start_setting(cx), |card, row| {
                card.child(
                    row.flex_none()
                        .py(design::GROUP_GAP)
                        .border_t(design::HAIRLINE.pixels())
                        .border_color(cx.theme().border),
                )
            });
        let input = self
            .surfaces
            .card(cx)
            .child(design::section_title(
                zh!("host.settings.wheelInput"),
                layout.scale,
            ))
            .child(self.elevated_wheel_setting(cx).flex_none())
            .child(
                self.wheel_skip_injected_setting(cx)
                    .flex_none()
                    .pt(design::GROUP_GAP)
                    .border_t(design::HAIRLINE.pixels())
                    .border_color(cx.theme().border),
            );
        let selection = self
            .surfaces
            .card(cx)
            .child(design::section_title(
                zh!("host.settings.selection"),
                layout.scale,
            ))
            .child(self.selection_copy_setting(cx).flex_none());
        design::group().child(general).child(input).child(selection)
    }

    fn settings_destinations(&self, scale: f32, cx: &mut Context<Self>) -> Div {
        let mut card = self.surfaces.card(cx).map(design::inset_list).gap_0();
        for (index, (page, icon)) in [
            (ShellPage::AppBlacklist, IconName::Ban),
            (ShellPage::Ai, IconName::Bot),
            (ShellPage::Storage, IconName::Database),
            (ShellPage::Cloud, IconName::RefreshCw),
            (ShellPage::Tasks, IconName::Activity),
            (ShellPage::About, IconName::Info),
        ]
        .into_iter()
        .enumerate()
        {
            if index > 0 {
                card = card.child(
                    div()
                        .ml(design::ROW_PADDING_X.pixels()
                            + design::NAV_ICON_SIZE.pixels()
                            + design::GROUP_GAP.pixels())
                        .mr(design::ROW_PADDING_X)
                        .h(design::HAIRLINE)
                        .bg(cx.theme().border),
                );
            }
            let title = page.title(&self.state);
            let update = page == ShellPage::About && self.platform.has_update();
            let status = match page {
                ShellPage::Cloud => Some(self.cloud_status().to_owned()),
                ShellPage::AppBlacklist => Some(format!(
                    zh!("host.blacklist.count"),
                    self.state.activity.desktop.app_blacklist.len()
                )),
                ShellPage::Ai => Some(if self.state.ai.enabled {
                    zh!("detail.granted").to_owned()
                } else {
                    zh!("detail.notGranted").to_owned()
                }),
                ShellPage::Storage => crate::installation::current().ok().map(|current| {
                    if !self.can_switch_profile() {
                        zh!("platform.dev")
                    } else if current.profile == current.directory.join("UserData") {
                        zh!("host.settings.defaultStorage")
                    } else {
                        zh!("storage.custom")
                    }
                    .to_owned()
                }),
                ShellPage::Tasks => {
                    let active = self
                        .state
                        .sessions
                        .values()
                        .flat_map(|s| &s.executions)
                        .filter(|execution| execution.state.active())
                        .count()
                        + self.state.ai_running;
                    Some(format!(zh!("host.settings.inProgress"), active))
                }
                ShellPage::About if !update => Some(env!("CARGO_PKG_VERSION").to_owned()),
                _ => None,
            };
            let name = if let Some(status) = &status {
                format!("{title} · {status}")
            } else if update {
                format!(zh!("update.new"), title)
            } else {
                title.clone()
            };
            let muted = cx.theme().muted_foreground;
            let content = design::inline_row()
                .w_full()
                .gap(design::GROUP_GAP)
                .child(
                    palette::kit_icon(icon)
                        .size(design::NAV_ICON_SIZE)
                        .text_color(muted),
                )
                .child(
                    design::body(div(), scale)
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(title),
                )
                .when_some(status, |row, status| {
                    row.child(
                        design::auxiliary(div(), scale)
                            .text_color(muted)
                            .flex_shrink_0()
                            .child(status),
                    )
                })
                .when(update, |row| {
                    row.child(
                        design::auxiliary(div(), scale)
                            .text_color(cx.theme().link)
                            .child(zh!("update.available")),
                    )
                })
                .child(
                    palette::kit_icon(IconName::ChevronRight)
                        .size(design::DISCLOSURE_ICON_SIZE)
                        .text_color(muted),
                );
            let row = design::list_button(main_style::button(page.key()), false, cx)
                .h(main_style::ROW_MIN_HEIGHT * scale)
                .accessibility_label(name.clone())
                .tooltip(name)
                .child(content)
                .on_click(cx.listener(move |view, _, _, cx| view.navigate(page.clone(), cx)));
            card = card.child(row);
        }
        card
    }

    pub(super) fn platform_settings(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let layout = SettingsLayout::new(window, self.manager.text_scale);
        design::card_stack()
            .child(layout.section(
                zh!("host.settings.window"),
                self.window_settings(&layout, window, cx),
            ))
            .child(layout.section(
                zh!("host.settings.more"),
                self.settings_destinations(layout.scale, cx),
            ))
            .child(
                div().flex().justify_end().child(
                    main_style::button("shell-exit")
                        .ghost()
                        .label(zh!("task.quit"))
                        .on_click(cx.listener(|view, _, _, cx| view.request_exit(cx))),
                ),
            )
    }
}
