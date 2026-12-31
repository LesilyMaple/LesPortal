use super::*;

use std::time::{SystemTime, UNIX_EPOCH};

fn last_check(seconds: Option<u64>) -> String {
    let Some(stamp) = seconds else {
        return zh!("update.never").into();
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    match now.saturating_sub(stamp) {
        0..60 => zh!("update.justNow").into(),
        n @ 60..3600 => format!(zh!("update.minutes"), n / 60),
        n @ 3600..86400 => format!(zh!("update.hours"), n / 3600),
        n => format!(zh!("update.days"), n / 86400),
    }
}

fn size(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_000_000.)
}

impl LibraryWindow {
    pub(super) fn update_notice(&self, cx: &mut Context<Self>) -> Div {
        design::actions()
            .child(self.platform_hint(zh!("update.notice"), cx).flex_grow(1.))
            .child(
                main_style::button("update-acknowledge")
                    .primary()
                    .label(zh!("update.acknowledge"))
                    .on_click(|_, _, _| host_update::acknowledge()),
            )
            .child(
                main_style::button("update-disable")
                    .ghost()
                    .label(zh!("update.disable"))
                    .on_click(|_, _, _| host_update::set_automatic(false)),
            )
    }

    fn auto_check(&self, cx: &mut Context<Self>) -> Div {
        if self.platform.updates.first_notice {
            return self.update_notice(cx);
        }
        let id = "update-automatic";
        design::switch_row(
            id,
            zh!("update.auto"),
            zh!("update.autoHint"),
            design::switch(id)
                .checked(self.platform.updates.automatic)
                .on_change(|checked, _, _| host_update::set_automatic(*checked)),
            self.manager.text_scale,
            cx,
        )
    }

    fn request_host_restart(&mut self, rollback: bool, cx: &mut Context<Self>) {
        if self.restart_blocked() {
            return;
        }
        let status = host_update::status();
        if !status.enabled
            || status.busy
            || if rollback {
                status.rollback.is_none() || status.rollback != self.platform.rollback
            } else {
                !status.ready || status.latest != self.platform.updates.latest
            }
        {
            self.platform.rollback = None;
            crate::platform_log::record("host_update_changed", None, None);
            self.local_error = Some(zh!("update.changed").into());
            cx.notify();
            return;
        }
        self.local_error = None;
        self.restart_after(host_update::request_restart(rollback), cx);
    }

    fn update_controls(&self, cx: &mut Context<Self>) -> Div {
        let status = &self.platform.updates;
        let mut buttons = design::actions();
        if status.downloading {
            let percent = 100. * status.received as f32 / status.size.max(1) as f32;
            let text = if status.size > 0 {
                format!(
                    zh!("update.progress"),
                    size(status.received),
                    size(status.size),
                    percent.min(100.) as u32
                )
            } else {
                format!(zh!("update.received"), size(status.received))
            };
            return design::field()
                .child(
                    design::progress("host-update-progress", text.clone())
                        .loading(status.size == 0)
                        .value(percent.min(100.)),
                )
                .child(
                    design::actions()
                        .child(div().flex_grow(1.).child(text))
                        .child(
                            main_style::button("host-update-cancel")
                                .outline()
                                .label(zh!("update.cancel"))
                                .on_click(|_, _, _| host_update::cancel()),
                        ),
                );
        }
        if status.busy {
            return buttons.child(zh!("update.working"));
        }
        if status.ready {
            buttons = buttons.child(
                main_style::button("host-update-install")
                    .primary()
                    .label(zh!("update.install"))
                    .disabled(self.restart_blocked())
                    .on_click(cx.listener(|v, _, _, cx| v.request_host_restart(false, cx))),
            );
        } else if status.latest.is_some() {
            buttons = buttons.child(
                main_style::button("host-update-download")
                    .primary()
                    .label(if status.error.is_some() {
                        zh!("update.retryDownload")
                    } else {
                        zh!("update.download")
                    })
                    .disabled(self.platform_busy())
                    .on_click(|_, _, _| host_update::download()),
            );
        }
        buttons.child(
            main_style::button("host-update-check")
                .when_else(
                    !status.ready && status.latest.is_none() && !status.first_notice,
                    |b| b.primary(),
                    |b| b.outline(),
                )
                .label(if status.error.is_some() {
                    zh!("update.retryCheck")
                } else {
                    zh!("update.check")
                })
                .disabled(self.platform_busy())
                .on_click(|_, _, _| host_update::check()),
        )
    }

    fn recovery_card(&self, cx: &mut Context<Self>) -> Div {
        let status = &self.platform.updates;
        let card = self
            .settings_card(cx)
            .child(self.platform_title(zh!("update.recovery")));
        let Some(version) = &status.rollback else {
            return card.child(self.platform_hint(zh!("update.noBackup"), cx));
        };
        let card = card.child(design::medium_body(
            Label::new(format!(zh!("update.previous"), version)),
            self.manager.text_scale,
        ));
        if self.platform.rollback.as_ref() != Some(version) {
            return card.child(
                design::actions().child(
                    main_style::button("update-rollback")
                        .outline()
                        .label(zh!("update.rollback"))
                        .disabled(self.restart_blocked())
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.platform.rollback = v.platform.updates.rollback.clone();
                            cx.notify();
                        })),
                ),
            );
        }
        card.child(design::feedback_row(
            design::FeedbackTone::Warning,
            zh!("update.rollbackWarning"),
            self.manager.text_scale,
            cx,
        ))
        .child(
            design::actions()
                .child(
                    main_style::button("update-rollback-yes")
                        .danger()
                        .outline()
                        .label(zh!("update.confirmRollback"))
                        .disabled(self.restart_blocked())
                        .on_click(cx.listener(|v, _, _, cx| v.request_host_restart(true, cx))),
                )
                .child(
                    main_style::button("update-rollback-no")
                        .ghost()
                        .label(zh!("platform.cancel"))
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.platform.rollback = None;
                            cx.notify();
                        })),
                ),
        )
    }

    pub(in crate::library_ui) fn about_page(&self, cx: &mut Context<Self>) -> Div {
        let status = &self.platform.updates;
        let edition = if !status.enabled && status.error.is_none() {
            zh!("platform.dev")
        } else {
            zh!("update.zip")
        };
        let scale = self.manager.text_scale;
        let mut summary = self.settings_card(cx).child(
            design::form_row()
                .flex_wrap()
                .child(self.platform_title(format!(
                    zh!("update.current"),
                    env!("CARGO_PKG_VERSION"),
                    edition
                )))
                .when(status.enabled, |row| {
                    row.child(self.platform_hint(last_check(status.last_check), cx))
                }),
        );
        if !status.enabled {
            if let Some(error) = &status.error {
                return summary.child(design::error(error.clone(), scale, cx));
            }
            return summary.child(self.platform_hint(zh!("update.development"), cx));
        }
        if let Some(version) = &status.latest {
            summary = summary.child(
                design::actions()
                    .child(design::section_title(
                        format!(zh!("update.latest"), version, size(status.size)),
                        scale,
                    ))
                    .when(status.ready, |row| {
                        row.child(design::count_badge(zh!("update.ready"), scale, cx))
                    }),
            );
        }
        if let Some(message) = &status.error {
            summary = summary.child(design::error(message.clone(), scale, cx));
        } else if let Some(message) = &status.message {
            summary = summary.child(self.platform_hint(message.clone(), cx));
        }
        if !status.busy && self.restart_blocked() {
            summary = summary.child(self.platform_hint(zh!("platform.busy"), cx));
        }
        // Keep the live action and cancel target above potentially long notes.
        summary = summary.child(self.update_controls(cx)).when(
            status.latest.is_some() && !status.notes.is_empty(),
            |card| card.child(self.platform_hint(format!(zh!("update.notes"), status.notes), cx)),
        );
        let options = self.settings_card(cx).child(self.auto_check(cx)).child(
            design::divided_group(cx)
                .child(
                    design::form_row()
                        .flex_wrap()
                        .child(design::section_title(zh!("update.offline"), scale))
                        .child(self.choose_path(Selection::LocalUpdate, cx)),
                )
                .child(self.platform_hint(zh!("update.localZip"), cx)),
        );
        design::card_stack()
            .child(summary)
            .child(options)
            .child(self.recovery_card(cx))
    }
}
