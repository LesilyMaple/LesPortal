use super::*;
use crate::installation::ProfileChange;
use std::io;

fn profile_error(step: &'static str, err: io::Error) -> String {
    crate::platform_log::record(step, None, err.raw_os_error());
    format!(zh!("storage.error"), err)
}

impl LibraryWindow {
    pub(in crate::library_ui) fn can_switch_profile(&self) -> bool {
        self.platform.switchable
    }

    pub(in crate::library_ui) fn preparing_profile(&self) -> bool {
        self.platform.checking_folder || self.platform.profile.is_some()
    }

    pub(super) fn prepare_profile(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !self.can_switch_profile() || self.platform_busy() {
            return;
        }
        self.local_error = None;
        self.platform.checking_folder = true;
        self.platform.profile = None;
        let page = self.page.clone();
        let setup = self.state.official.onboarding;
        let check = cx.background_executor().spawn(async move {
            installation::prepare_switch(path).map_err(|e| profile_error("profile_prepare", e))
        });
        cx.spawn(async move |view, cx| {
            let result = check.await;
            let _ = view.update(cx, |v, cx| {
                v.platform.checking_folder = false;
                if v.page == page
                    && v.state.official.onboarding == setup
                    && !v.state.activity.closing
                {
                    match result {
                        Ok(change) => v.platform.profile = Some(change),
                        Err(message) => v.local_error = Some(message),
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn profile_confirmation(
        &self,
        current: &std::path::Path,
        change: &ProfileChange,
        cx: &mut Context<Self>,
    ) -> Div {
        // Use the prepared operation, not a second directory inspection. The
        // pinned source is present only for a copy into an empty location.
        let (title, from, hint, confirm) = if let Some(source) = &change.source {
            (
                zh!("storage.copyTitle"),
                format!(zh!("storage.source"), source.display()),
                zh!("storage.copyHint"),
                zh!("storage.copyRestart"),
            )
        } else {
            (
                zh!("storage.switchTitle"),
                format!(zh!("storage.currentPath"), current.display()),
                zh!("storage.switchHint"),
                zh!("storage.switchRestart"),
            )
        };
        self.settings_card(cx)
            .child(self.platform_title(title))
            .child(
                design::compact_field()
                    .child(self.platform_hint(from, cx))
                    .child(design::medium_body(
                        Label::new(format!(zh!("storage.destination"), change.target.display()))
                            .whitespace_normal(),
                        self.manager.text_scale,
                    )),
            )
            .child(self.platform_hint(hint, cx))
            .when(self.state.official.onboarding, |d| {
                d.child(self.platform_hint(zh!("storage.firstSetup"), cx))
            })
            .when(self.restart_blocked(), |d| {
                d.child(self.platform_hint(zh!("platform.busy"), cx))
            })
            .child(
                design::actions()
                    .child(
                        main_style::button("profile-restart")
                            .primary()
                            .label(confirm)
                            .disabled(self.restart_blocked())
                            .on_click(cx.listener(|v, _, _, cx| {
                                if v.restart_blocked()
                                    || !v.can_switch_profile()
                                    || host_update::status().busy
                                {
                                    return;
                                }
                                if let Some(change) = v.platform.profile.clone() {
                                    let result = installation::queue_switch(change)
                                        .map_err(|e| profile_error("profile_switch", e));
                                    v.restart_after(result, cx);
                                }
                            })),
                    )
                    .child(
                        main_style::button("profile-cancel")
                            .ghost()
                            .label(zh!("platform.cancel"))
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.platform.profile = None;
                                v.local_error = None;
                                cx.notify();
                            })),
                    ),
            )
    }

    pub(in crate::library_ui) fn profile_card(&self, cx: &mut Context<Self>) -> Div {
        let Ok(current) = installation::current() else {
            return self
                .settings_card(cx)
                .child(self.platform_title(zh!("storage.title")))
                .child(design::error(
                    zh!("storage.unavailable"),
                    self.manager.text_scale,
                    cx,
                ));
        };
        if let Some(change) = self.platform.profile.as_ref() {
            return self.profile_confirmation(&current.profile, change, cx);
        }
        let default = current.directory.join("UserData");
        let mode = if !self.can_switch_profile() {
            zh!("platform.dev")
        } else if current.profile == default {
            zh!("storage.default")
        } else {
            zh!("storage.custom")
        };
        let setup = self.state.official.onboarding;
        let expanded =
            !setup || self.official.show_location_options || self.platform.checking_folder;
        let heading = design::form_row()
            .flex_wrap()
            .child(
                design::actions()
                    .child(self.platform_title(zh!("storage.title")))
                    .child(self.platform_hint(mode, cx)),
            )
            .when(setup, |row| {
                row.child(
                    design::disclosure(
                        main_style::button("setup-location-options"),
                        zh!("official.locationOptions"),
                        expanded,
                    )
                    .disabled(self.official_busy())
                    .on_click(cx.listener(|view, _, _, cx| {
                        if !view.official_busy() {
                            view.official.show_location_options =
                                !view.official.show_location_options;
                            cx.notify();
                        }
                    })),
                )
            });
        let card = self
            .settings_card(cx)
            .child(design::compact_field().child(heading).child(design::body(
                Label::new(current.profile.display().to_string()).whitespace_normal(),
                self.manager.text_scale,
            )));
        if !expanded {
            return card;
        }
        let buttons = design::actions()
            .child(
                main_style::button("profile-open")
                    .outline()
                    .label(zh!("storage.open"))
                    .on_click(move |_, _, cx| cx.open_with_system(&current.profile)),
            )
            .child(
                main_style::button("profile-data")
                    .outline()
                    .label(zh!("storage.data"))
                    .on_click(move |_, _, cx| cx.open_with_system(&current.profile.join("Data"))),
            )
            .child(
                main_style::button("profile-plugins")
                    .outline()
                    .label(zh!("storage.plugins"))
                    .on_click(move |_, _, cx| {
                        cx.open_with_system(&current.profile.join("Plugins"))
                    }),
            );
        let card = card.child(buttons);
        if self.can_switch_profile() {
            let changes = design::actions()
                .child(self.choose_path(Selection::Profile, cx))
                .child(
                    main_style::button("profile-reset")
                        .outline()
                        .label(zh!("storage.reset"))
                        .disabled(self.platform_busy() || current.profile == default)
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.prepare_profile(default.clone(), cx);
                        })),
                );
            return card.child(
                design::divided_group(cx)
                    .child(design::section_title(
                        zh!("storage.moveTitle"),
                        self.manager.text_scale,
                    ))
                    .child(self.platform_hint(zh!("storage.options"), cx))
                    .child(changes)
                    .when(self.platform.checking_folder, |d| {
                        d.child(self.platform_hint(zh!("storage.checking"), cx))
                    }),
            );
        }
        card.child(self.platform_hint(zh!("storage.development"), cx))
    }
}
