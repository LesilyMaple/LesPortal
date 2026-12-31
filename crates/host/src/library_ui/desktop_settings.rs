use super::*;
use super::{page_edits::Field, shortcut_recording::ShortcutRecording};
use crate::{
    desktop::{Change, CloseMode, HomeOrder, Navigation, TargetContext},
    library::ActivityCommand,
    main_style,
};
use gpui_kit::{Div, FocusHandle, Pixels, component::menu::DropdownMenu, px};
use lesportal_ui::{CompactButtonStyle, CompactControlSize, compact_button, design, zh};

const PANEL_KEY: &str = "home-edit-hotkey";
const ORDERS: [(HomeOrder, &str); 3] = [
    (HomeOrder::Favorites, zh!("desktop.favorites")),
    (HomeOrder::Recent, zh!("desktop.recent")),
    (HomeOrder::Frequent, zh!("desktop.frequent")),
];

const CLOSE_MODES: [(CloseMode, &str); 3] = [
    (CloseMode::Tray, zh!("desktop.tray")),
    (CloseMode::Minimize, zh!("desktop.minimize")),
    (CloseMode::Exit, zh!("desktop.exit")),
];

pub(super) struct DesktopSettings {
    focus: FocusHandle,
    recording: Option<ShortcutRecording>,
}

impl DesktopSettings {
    pub(super) fn new(_window: &mut Window, cx: &mut Context<LibraryWindow>) -> Self {
        Self {
            focus: cx.focus_handle().tab_stop(true),
            recording: None,
        }
    }

    pub(super) fn cancel_recording(&mut self) {
        self.recording = None;
    }
}

impl LibraryWindow {
    pub(super) fn watch_foreground(installed: &crate::desktop::Desktop, cx: &mut Context<Self>) {
        let changes = installed.foreground_events();
        cx.spawn(async move |view, cx| {
            loop {
                let hwnd = if let Some(events) = &changes {
                    let Ok(hwnd) = events.recv().await else { break };
                    hwnd
                } else {
                    // Only needed if Windows rejected the foreground observer.
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(250))
                        .await;
                    0
                };
                if view
                    .update(cx, |v, cx| {
                        let Some(desktop) = &v.desktop else { return };
                        if let Some(errors) = desktop.foreground_changed(&v.state, hwnd) {
                            v.catalog.invalidate_key_status();
                            v.update_key_status(errors, cx);
                            if let Some((_, palette)) = &v.palette {
                                let _ = palette.update(cx, |_, cx| cx.notify());
                            }
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn desktop_disabled(&self, id: &'static str) -> bool {
        self.pending.is_some()
            || !self.state.writable
            || self.state.activity.closing
            || self.page_edits.saving(&Field::Desktop(id))
    }

    fn save_desktop(&mut self, id: &'static str, change: Change, cx: &mut Context<Self>) {
        self.save_edit(
            Field::Desktop(id),
            Command::Activity(ActivityCommand::Desktop(change)),
            cx,
        );
    }

    fn cancel_panel_recording(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.desktop_settings.cancel_recording();
        cx.notify();
    }

    fn change_panel_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.desktop_settings.recording.is_some() {
            self.cancel_panel_recording(window, cx);
            return;
        }
        if self.desktop_disabled(PANEL_KEY) {
            return;
        }
        self.page_edits.clear_error(&Field::Desktop(PANEL_KEY));
        let recording = ShortcutRecording::start_with_report(
            window,
            cx,
            &self.desktop_settings.focus,
            crate::desktop::KeyUse::Panel,
            || crate::platform_log::record("panel_shortcut_capture_failed", None, None),
            Self::cancel_panel_recording,
            |view, result, _, cx| {
                view.desktop_settings.cancel_recording();
                match result {
                    Ok(Some(key)) => {
                        return view.save_desktop(PANEL_KEY, Change::PanelKey(key), cx);
                    }
                    Ok(None) => {}
                    Err(reason) => view.page_edits.fail(Field::Desktop(PANEL_KEY), reason),
                }
                cx.notify();
            },
        );
        match recording {
            Ok(recording) => self.desktop_settings.recording = Some(recording),
            Err(reason) => self.page_edits.fail(Field::Desktop(PANEL_KEY), reason),
        }
        cx.notify();
    }

    fn panel_shortcut(&self, cx: &mut Context<Self>) -> Div {
        let key = &self.state.activity.desktop.panel_key;
        let listening = self.desktop_settings.recording.is_some();
        let registered = self
            .desktop
            .as_ref()
            .is_some_and(|desktop| desktop.registered_keys().contains(key));
        let paused = self.desktop.as_ref().is_some_and(|d| d.key_paused(key));
        let status = if paused {
            zh!("desktop.pausedByApp")
        } else if registered {
            zh!("desktop.registered")
        } else {
            zh!("desktop.unregistered")
        };
        let label = if listening {
            zh!("library.cancel")
        } else {
            zh!("registry.change")
        };
        let scale = self.manager.text_scale;
        let size = CompactControlSize::new(scale);
        let toggle = main_style::button(PANEL_KEY)
            .outline()
            .h(size.face_height())
            .track_focus(&self.desktop_settings.focus)
            .toggled(listening)
            .disabled(!listening && self.desktop_disabled(PANEL_KEY))
            .tooltip(format!("{key} · {status}"))
            .accessibility_label(format!(
                "{} · {key} · {status} · {label}",
                zh!("desktop.panelShortcut")
            ))
            .child(design::auxiliary(div(), scale).child(label))
            .on_click(cx.listener(|view, _, window, cx| view.change_panel_key(window, cx)));
        let controls = design::actions()
            .max_w_full()
            .when_else(
                listening,
                |row| {
                    row.child(
                        design::auxiliary(Label::new(zh!("shortcut.pressKeys")), scale)
                            .whitespace_normal()
                            .max_w_full(),
                    )
                },
                |row| {
                    row.child(super::key_hint::keycap(key, cx))
                        .when(registered && !paused, |row| {
                            row.child(design::muted(status, scale, cx))
                        })
                },
            )
            .child(toggle)
            .when(listening, |row| {
                row.on_mouse_down_out(cx.listener(|v, _, window, cx| {
                    v.cancel_panel_recording(window, cx);
                }))
            });
        design::compact_field()
            .items_end()
            .max_w_full()
            .child(controls)
            .children(self.edit_feedback(&Field::Desktop(PANEL_KEY), cx))
            .when((!registered || paused) && !listening, |row| {
                let reason = self.key_errors.iter().find(|text| {
                    text.strip_prefix(key)
                        .is_some_and(|tail| tail.starts_with(' '))
                });
                let message = reason.map_or_else(
                    || format!("{key} · {status}"),
                    |text| crate::library::public_error("shortcut_registration", text),
                );
                row.child(
                    if paused {
                        design::muted(message, scale, cx)
                    } else {
                        design::error(message, scale, cx)
                    }
                    .max_w_full(),
                )
            })
    }

    fn desktop_menu<T: Copy + Eq + 'static>(
        &self,
        id: &'static str,
        title: &'static str,
        choices: [(T, &'static str); 3],
        current: fn(&Self) -> T,
        change: fn(T) -> Change,
        cx: &mut Context<Self>,
    ) -> Div {
        let active = current(self);
        let label = choices
            .iter()
            .find(|(value, _)| *value == active)
            .map_or(choices[0].1, |(_, name)| *name);
        let owner = cx.weak_entity();
        let menu = compact_button(
            id,
            label,
            CompactButtonStyle::Outline,
            self.desktop_disabled(id),
            CompactControlSize::new(self.manager.text_scale),
            cx,
            |button| {
                button
                    .dropdown_caret(true)
                    .accessibility_label(format!("{title} · {label}"))
                    .dropdown_menu(move |mut menu, _, _| {
                        for (value, name) in choices {
                            let owner = owner.clone();
                            menu = menu.item(
                                design::menu_item(name).checked(active == value).on_click(
                                    move |_, _, app| {
                                        let _ = owner.update(app, |v, cx| {
                                            if !v.desktop_disabled(id) && current(v) != value {
                                                v.save_desktop(id, change(value), cx);
                                            }
                                        });
                                    },
                                ),
                            );
                        }
                        menu
                    })
            },
        );
        design::compact_field()
            .max_w_full()
            .items_end()
            .child(menu)
            .children(self.edit_feedback(&Field::Desktop(id), cx))
    }

    fn order_menu(&self, cx: &mut Context<Self>) -> Div {
        self.desktop_menu(
            "panel-home-order",
            zh!("desktop.panelOrder"),
            ORDERS,
            |v| v.state.activity.desktop.home_order,
            Change::HomeOrder,
            cx,
        )
    }

    pub(super) fn close_mode_menu(&self, cx: &mut Context<Self>) -> Div {
        self.desktop_menu(
            "window-close-mode",
            zh!("desktop.close"),
            CLOSE_MODES,
            |v| v.state.activity.desktop.close_mode,
            Change::CloseMode,
            cx,
        )
    }

    pub(super) fn login_start_setting(&self, cx: &mut Context<Self>) -> Option<Div> {
        use crate::installation::login::Status;

        let id = "settings-login-start";
        let status = self.state.activity.login_start?;
        let hint = match status {
            Status::Enabled | Status::Disabled => zh!("desktop.loginStartHint"),
            Status::Blocked => zh!("desktop.loginStartBlocked"),
            Status::Conflict => zh!("desktop.loginStartConflict"),
            Status::Failed => zh!("desktop.loginStartFailure"),
        };
        let toggle = design::switch(id)
            .checked(status == Status::Enabled)
            .disabled(
                self.desktop_disabled(id) || !matches!(status, Status::Enabled | Status::Disabled),
            )
            .on_change(cx.listener(move |view, checked: &bool, _, cx| {
                view.save_edit(
                    Field::Desktop(id),
                    Command::Activity(ActivityCommand::LoginStart(Some(*checked))),
                    cx,
                );
            }));
        Some(
            design::compact_field()
                .child(design::switch_row(
                    id,
                    zh!("desktop.loginStart"),
                    hint,
                    toggle,
                    self.manager.text_scale,
                    cx,
                ))
                .children(self.edit_feedback(&Field::Desktop(id), cx)),
        )
    }

    fn desktop_switch(
        &self,
        id: &'static str,
        title: &'static str,
        hint: &'static str,
        checked: bool,
        change: fn(bool) -> Change,
        cx: &mut Context<Self>,
    ) -> Div {
        let toggle = design::switch(id)
            .checked(checked)
            .disabled(self.desktop_disabled(id))
            .on_change(cx.listener(move |view, checked: &bool, _, cx| {
                view.save_desktop(id, change(*checked), cx);
            }));
        design::compact_field()
            .child(design::switch_row(
                id,
                title,
                hint,
                toggle,
                self.manager.text_scale,
                cx,
            ))
            .children(self.edit_feedback(&Field::Desktop(id), cx))
    }

    pub(super) fn elevated_wheel_setting(&self, cx: &mut Context<Self>) -> Div {
        self.desktop_switch(
            "settings-elevated-wheel",
            zh!("desktop.elevatedWheel"),
            zh!("desktop.elevatedWheelHint"),
            self.state.activity.desktop.elevated_wheel,
            Change::ElevatedWheel,
            cx,
        )
    }

    pub(super) fn wheel_skip_injected_setting(&self, cx: &mut Context<Self>) -> Div {
        self.desktop_switch(
            "settings-wheel-skip-injected",
            zh!("desktop.wheelSkipInjected"),
            zh!("desktop.wheelSkipInjectedHint"),
            self.state.activity.desktop.wheel_skip_injected,
            Change::WheelSkipInjected,
            cx,
        )
    }

    pub(super) fn selection_copy_setting(&self, cx: &mut Context<Self>) -> Div {
        self.desktop_switch(
            "settings-selection-copy",
            zh!("desktop.selectionCopy"),
            zh!("desktop.selectionCopyHint"),
            self.state.activity.desktop.selection_copy,
            Change::SelectionCopy,
            cx,
        )
    }

    pub(super) fn panel_settings_view(&self, width: Pixels, cx: &mut Context<Self>) -> Div {
        let prefs = &self.state.activity.desktop;
        let scale = self.manager.text_scale;
        let inner = width - (main_style::CARD_PADDING.pixels() + design::HAIRLINE.pixels()) * 2.;
        let stacked = inner < px(448.) * scale;
        let setting = |name: &'static str, description: &'static str, cx: &gpui_kit::App| {
            design::form_row()
                .flex_none()
                .when(stacked, |row| {
                    row.flex_col()
                        .items_start()
                        .justify_start()
                        .gap(design::FIELD_GAP)
                })
                .when(!stacked, |row| row.flex_wrap())
                .child(
                    design::compact_field()
                        .when(!stacked, |text| text.flex_1().min_w(px(168.) * scale))
                        .child(design::section_title(name, scale).whitespace_normal())
                        .child(design::muted(description, scale, cx)),
                )
        };
        let id = "panel-blur";
        let blur = design::switch(id)
            .checked(prefs.close_on_blur)
            .disabled(self.desktop_disabled(id))
            .on_change(cx.listener(move |v, checked: &bool, _, cx| {
                v.save_desktop(id, Change::Blur(*checked), cx);
            }));
        let open = main_style::button("open-command-palette")
            .outline()
            .label(zh!("desktop.open"))
            .on_click(cx.listener(|v, _, window, cx| {
                v.open_palette(TargetContext::capture(), None, window, cx);
            }));
        let shortcut = self
            .surfaces
            .card(cx)
            .child(
                design::form_row()
                    .flex_wrap()
                    .child(design::card_title(
                        Label::new(zh!("desktop.panelEntry")),
                        scale,
                    ))
                    .child(open),
            )
            .child(
                setting(
                    zh!("desktop.panelShortcut"),
                    zh!("desktop.panelKeyHint"),
                    cx,
                )
                .child(self.panel_shortcut(cx)),
            )
            .children(Navigation::ALL.into_iter().filter_map(|nav| {
                let current = prefs.nav_key(nav);
                let key = nav.default_key();
                (current != key).then(|| {
                    design::muted(
                        format!(
                            zh!("desktop.navigationFallback"),
                            key = key,
                            action = nav.label(),
                            current = current
                        ),
                        scale,
                        cx,
                    )
                })
            }));
        let behavior = self
            .surfaces
            .card(cx)
            .child(design::card_title(
                Label::new(zh!("desktop.panelBehavior")),
                scale,
            ))
            .child(
                setting(zh!("desktop.panelOrder"), zh!("desktop.orderHint"), cx)
                    .child(self.order_menu(cx)),
            )
            .child(
                design::divided_group(cx)
                    .child(design::switch_row(
                        id,
                        zh!("desktop.closeOnBlur"),
                        zh!("desktop.blurHint"),
                        blur,
                        scale,
                        cx,
                    ))
                    .children(self.edit_feedback(&Field::Desktop(id), cx)),
            );
        design::card_stack()
            .w_full()
            .child(shortcut)
            .child(behavior)
    }
}
