use super::*;
use crate::main_style;
use crate::{
    desktop::{Change, CloseMode, HomeOrder, Navigation},
    library::{ActivityCommand, PanelCommand, TargetId},
};
use gpui_kit::component::Selectable;

#[derive(Clone, Copy)]
enum EditedKey {
    Open,
    Nav(Navigation),
}

pub(super) struct DesktopSettings {
    editing: Option<EditedKey>,
    key: Entity<InputState>,
    threshold: Entity<InputState>,
    threshold_open: bool,
    threshold_invalid: bool,
}
impl DesktopSettings {
    pub(super) fn new(window: &mut Window, cx: &mut Context<LibraryWindow>) -> Self {
        Self {
            editing: None,
            threshold_open: false,
            threshold_invalid: false,
            threshold: cx.new(|cx| {
                InputState::new(window, cx).placeholder(lesportal_ui::zh!("wheel.thresholdField"))
            }),
            key: cx.new(|cx| InputState::new(window, cx).placeholder("Ctrl+Alt+J")),
        }
    }
}

impl LibraryWindow {
    fn desktop_choice(
        &self,
        id: &'static str,
        label: &'static str,
        active: bool,
        change: Change,
        cx: &mut Context<Self>,
    ) -> Button {
        main_style::button(id)
            .outline()
            .selected(active)
            .toggled(active)
            .label(label)
            .on_click(cx.listener(move |v, _, _, cx| {
                v.send(
                    Command::Activity(ActivityCommand::Desktop(change.clone())),
                    cx,
                );
            }))
    }

    pub(super) fn wheel_settings_view(&self, cx: &mut Context<Self>) -> gpui_kit::Div {
        use super::wheel_preview::wheel_button;
        let current = self.state.activity.desktop.wheel_threshold;
        let threshold = current
            .map(|v| format!(lesportal_ui::zh!("wheel.thresholdValue"), v))
            .unwrap_or_else(|| lesportal_ui::zh!("wheel.thresholdSystem").into());
        let scale = self.manager.text_scale;
        let open = self.desktop_settings.threshold_open;
        let disabled = !self.state.writable || self.state.activity.closing;
        let mut section = self.surfaces.card(cx).py(if open { main_style::CARD_PADDING } else { gpui_kit::px(4.) }).child(
            main_style::button("wheel-threshold-section")
                .w_full()
                .h_auto()
                .min_h(main_style::CONTROL_HEIGHT * scale)
                .ghost()
                .accessibility_label(format!(
                    "{} · {}",
                    lesportal_ui::zh!("wheel.overview.settings"),
                    threshold
                ))
                .toggled(open)
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(gpui_kit::component::Icon::default().size_4().path(
                                    if open {
                                        "icons/chevron-down.svg"
                                    } else {
                                        "icons/chevron-right.svg"
                                    },
                                ))
                                .child(
                                    Label::new(lesportal_ui::zh!("wheel.overview.settings"))
                                        .text_size(main_style::BODY * scale),
                                ),
                        )
                        .child(
                            Label::new(format!(
                                lesportal_ui::zh!("wheel.thresholdCurrent"),
                                threshold
                            ))
                            .text_size(main_style::AUXILIARY * scale)
                            .text_color(cx.theme().muted_foreground),
                        ),
                )
                .on_click(cx.listener(|v, _, w, cx| {
                    v.desktop_settings.threshold_open = !v.desktop_settings.threshold_open;
                    v.desktop_settings.threshold_invalid = false;
                    if v.desktop_settings.threshold_open {
                        let value = v
                            .state
                            .activity
                            .desktop
                            .wheel_threshold
                            .map(|n| n.to_string())
                            .unwrap_or_default();
                        v.desktop_settings
                            .threshold
                            .update(cx, |s, cx| s.set_value(value, w, cx));
                    }
                    cx.notify();
                })),
        );
        if !open {
            return section;
        }
        section = section
            .child(
                main_style::input(&self.desktop_settings.threshold)
                    .aria_label(lesportal_ui::zh!("wheel.thresholdField")),
            )
            .when(self.desktop_settings.threshold_invalid, |s| {
                s.child(
                    Label::new(lesportal_ui::zh!("wheel.thresholdInvalid"))
                        .text_size(main_style::AUXILIARY * scale)
                        .text_color(cx.theme().danger),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        wheel_button(
                            "wheel-custom-threshold",
                            lesportal_ui::zh!("wheel.thresholdApply"),
                            scale,
                        )
                        .outline()
                        .disabled(disabled)
                        .on_click(cx.listener(|v, _, _, cx| {
                            let raw = v.desktop_settings.threshold.read(cx).value();
                            match raw.trim().parse::<u16>() {
                                Ok(value @ 1..=128) => {
                                    v.desktop_settings.threshold_invalid = false;
                                    v.send(
                                        Command::Activity(ActivityCommand::Desktop(
                                            Change::WheelThreshold(Some(value)),
                                        )),
                                        cx,
                                    );
                                }
                                _ => {
                                    v.desktop_settings.threshold_invalid = true;
                                    cx.notify();
                                }
                            }
                        })),
                    )
                    .child(
                        wheel_button(
                            "wheel-system-threshold",
                            lesportal_ui::zh!("wheel.thresholdSystem"),
                            scale,
                        )
                        .outline()
                        .selected(current.is_none())
                        .toggled(current.is_none())
                        .disabled(disabled)
                        .on_click(cx.listener(|v, _, w, cx| {
                            v.desktop_settings.threshold_invalid = false;
                            v.desktop_settings
                                .threshold
                                .update(cx, |s, cx| s.set_value("", w, cx));
                            v.send(
                                Command::Activity(ActivityCommand::Desktop(
                                    Change::WheelThreshold(None),
                                )),
                                cx,
                            );
                        })),
                    ),
            );
        section
    }

    fn edit_key_button(
        &self,
        id: usize,
        chord: &str,
        which: EditedKey,
        cx: &mut Context<Self>,
    ) -> Button {
        let chord = chord.to_owned();
        main_style::button(("desktop-change-key", id))
            .ghost()
            .label(lesportal_ui::zh!("registry.change"))
            .on_click(cx.listener(move |v, _, window, cx| {
                v.desktop_settings.editing = Some(which);
                v.desktop_settings
                    .key
                    .update(cx, |input, cx| input.set_value(chord.clone(), window, cx));
                cx.notify();
            }))
    }

    pub(super) fn panel_settings_view(&self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let prefs = &self.state.activity.desktop;
        let home = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(Label::new(lesportal_ui::zh!("desktop.order")))
            .child(self.desktop_choice(
                "home-favorites",
                lesportal_ui::zh!("desktop.favorites"),
                prefs.home_order == HomeOrder::Favorites,
                Change::HomeOrder(HomeOrder::Favorites),
                cx,
            ))
            .child(self.desktop_choice(
                "home-recent",
                lesportal_ui::zh!("desktop.recent"),
                prefs.home_order == HomeOrder::Recent,
                Change::HomeOrder(HomeOrder::Recent),
                cx,
            ))
            .child(self.desktop_choice(
                "home-frequent",
                lesportal_ui::zh!("desktop.frequent"),
                prefs.home_order == HomeOrder::Frequent,
                Change::HomeOrder(HomeOrder::Frequent),
                cx,
            ));

        self.surfaces
            .card(cx)
            .child(
                Label::new(lesportal_ui::zh!("host.shell.panelSettings"))
                    .text_size(main_style::CARD_TITLE),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_3()
                    .child(
                        main_style::button("open-command-palette")
                            .outline()
                            .label(lesportal_ui::zh!("desktop.open"))
                            .on_click(cx.listener(|v, _, window, cx| {
                                v.open_palette(
                                    crate::desktop::TargetContext::capture(),
                                    None,
                                    window,
                                    cx,
                                );
                            })),
                    )
                    .child(Label::new(prefs.panel_key.clone()))
                    .child(
                        main_style::button("home-edit-hotkey")
                            .ghost()
                            .label(lesportal_ui::zh!("registry.change"))
                            .on_click(cx.listener(|v, _, window, cx| {
                                let chord = v.state.activity.desktop.panel_key.clone();
                                v.navigate(ShellPage::Keys, cx);
                                v.desktop_settings.editing = Some(EditedKey::Open);
                                v.desktop_settings
                                    .key
                                    .update(cx, |i, cx| i.set_value(chord, window, cx));
                            })),
                    ),
            )
            .child(home)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(Label::new(lesportal_ui::zh!("desktop.blur")))
                    .child(self.desktop_choice(
                        "blur-close",
                        lesportal_ui::zh!("desktop.blurClose"),
                        prefs.close_on_blur,
                        Change::Blur(true),
                        cx,
                    ))
                    .child(self.desktop_choice(
                        "blur-keep",
                        lesportal_ui::zh!("desktop.blurKeep"),
                        !prefs.close_on_blur,
                        Change::Blur(false),
                        cx,
                    )),
            )
    }

    pub(super) fn close_settings_view(&self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let prefs = &self.state.activity.desktop;
        div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(Label::new(lesportal_ui::zh!("desktop.close")))
            .child(self.desktop_choice(
                "close-tray",
                lesportal_ui::zh!("desktop.tray"),
                prefs.close_mode == CloseMode::Tray,
                Change::CloseMode(CloseMode::Tray),
                cx,
            ))
            .child(self.desktop_choice(
                "close-minimize",
                lesportal_ui::zh!("desktop.minimize"),
                prefs.close_mode == CloseMode::Minimize,
                Change::CloseMode(CloseMode::Minimize),
                cx,
            ))
            .child(self.desktop_choice(
                "close-exit",
                lesportal_ui::zh!("desktop.exit"),
                prefs.close_mode == CloseMode::Exit,
                Change::CloseMode(CloseMode::Exit),
                cx,
            ))
    }

    pub(super) fn shortcut_settings_view(&self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let prefs = &self.state.activity.desktop;
        let mut section = self.surfaces.card(cx);
        let registered = self
            .desktop
            .as_ref()
            .map(|d| d.registered_keys())
            .unwrap_or_default();
        let status = |key: &str| {
            if registered.contains(key) {
                lesportal_ui::zh!("desktop.registered")
            } else {
                lesportal_ui::zh!("desktop.unregistered")
            }
        };
        section = section.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(Label::new(format!(
                    lesportal_ui::zh!("registry.globalBinding"),
                    prefs.panel_key,
                    status(&prefs.panel_key)
                )))
                .child(self.edit_key_button(0, &prefs.panel_key, EditedKey::Open, cx)),
        );
        for (i, nav) in Navigation::ALL.into_iter().enumerate() {
            let key = prefs.nav_key(nav);
            section = section.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(Label::new(format!(
                        lesportal_ui::zh!("registry.localBinding"),
                        nav.label(),
                        key = key
                    )))
                    .child(self.edit_key_button(i + 1, key, EditedKey::Nav(nav), cx)),
            );
        }
        if let Some(which) = self.desktop_settings.editing {
            let editing = match which {
                EditedKey::Open => lesportal_ui::zh!("desktop.open"),
                EditedKey::Nav(n) => n.label(),
            };
            section = section
                .child(Label::new(format!(
                    lesportal_ui::zh!("registry.editBinding"),
                    editing = editing
                )))
                .child(
                    main_style::input(&self.desktop_settings.key)
                        .aria_label(lesportal_ui::zh!("desktop.newKey")),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            main_style::button("save-desktop-key")
                                .primary()
                                .label(lesportal_ui::zh!("desktop.saveKey"))
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    let key = v.desktop_settings.key.read(cx).value().to_string();
                                    let change = match which {
                                        EditedKey::Open => Change::PanelKey(key),
                                        EditedKey::Nav(n) => Change::Navigation(n, key),
                                    };
                                    v.send(Command::Activity(ActivityCommand::Desktop(change)), cx);
                                })),
                        )
                        .child(
                            main_style::button("cancel-desktop-key")
                                .ghost()
                                .label(lesportal_ui::zh!("desktop.finish"))
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.desktop_settings.editing = None;
                                    cx.notify();
                                })),
                        ),
                );
        }
        for (index, binding) in self.state.activity.bindings.iter().enumerate() {
            let target = TargetId {
                plugin: binding.plugin.clone(),
                action: binding.action.clone(),
                config: binding.config.clone(),
            };
            let active = self.state.binding_input(binding).is_some();
            let state = if active {
                status(&binding.key)
            } else {
                lesportal_ui::zh!("desktop.unavailable")
            };
            let source = match &binding.config {
                None => format!("{} / {}", binding.plugin, binding.action),
                Some(config) => {
                    let name = self
                        .state
                        .packages
                        .iter()
                        .chain(&self.state.retained)
                        .find(|p| p.manifest.plugin_id == binding.plugin)
                        .and_then(|p| p.named_configs.iter().find(|c| c.id == *config))
                        .map(|c| c.name.as_str())
                        .unwrap_or(config);
                    format!(
                        lesportal_ui::zh!("registry.configSource"),
                        binding.plugin, binding.action, name
                    )
                }
            };
            section = section.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(Label::new(format!(
                        lesportal_ui::zh!("registry.registration"),
                        binding.key,
                        source = source,
                        state = state
                    )))
                    .child(
                        main_style::button(("desktop-remove-binding", index))
                            .ghost()
                            .label(lesportal_ui::zh!("desktop.unbind"))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.send(
                                    Command::Panel(PanelCommand::Bind {
                                        target: target.clone(),
                                        key: None,
                                        expected_contract: None,
                                        reply: None,
                                    }),
                                    cx,
                                );
                            })),
                    ),
            );
        }
        for reason in &self.key_errors {
            section = section.child(
                Label::new(reason.clone())
                    .text_color(cx.theme().danger)
                    .text_size(main_style::AUXILIARY),
            );
        }
        section
    }
}
