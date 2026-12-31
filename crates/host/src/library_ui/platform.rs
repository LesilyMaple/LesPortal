mod storage;
mod update;

use super::*;
use crate::{host_update, installation, main_style};
use gpui_kit::Div;
use lesportal_ui::{design, zh};
use std::path::PathBuf;

pub(super) struct Platform {
    updates: host_update::Status,
    switchable: bool,
    checking_folder: bool,
    profile: Option<installation::ProfileChange>,
    rollback: Option<String>,
    pub(super) restart_queued: bool,
}

impl Platform {
    pub(super) fn new(cx: &mut Context<LibraryWindow>) -> Self {
        let events = host_update::start();
        cx.spawn(async move |view, cx| {
            while events.recv().await.is_ok() {
                if view
                    .update(cx, |v, cx| {
                        v.platform.updates = host_update::status();
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            updates: host_update::status(),
            switchable: installation::switchable(),
            checking_folder: false,
            profile: None,
            rollback: None,
            restart_queued: false,
        }
    }

    pub(super) fn has_update(&self) -> bool {
        self.updates.enabled && self.updates.latest.is_some()
    }

    pub(super) fn clear_confirmations(&mut self) {
        self.profile = None;
        self.rollback = None;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Selection {
    Profile,
    LocalUpdate,
}

impl Selection {
    fn id(self) -> &'static str {
        match self {
            Self::Profile => "profile-change",
            Self::LocalUpdate => "host-update-local",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Profile => zh!("storage.change"),
            Self::LocalUpdate => zh!("update.local"),
        }
    }
}

impl LibraryWindow {
    pub(super) fn settings_card(&self, cx: &Context<Self>) -> Div {
        self.surfaces
            .card(cx)
            .map(|text| design::body(text, self.manager.text_scale))
    }

    #[track_caller]
    pub(super) fn platform_title(&self, title: impl Into<gpui_kit::SharedString>) -> Label {
        Label::new(title)
            .min_w_0()
            .whitespace_normal()
            .map(|text| design::card_title(text, self.manager.text_scale))
    }

    #[track_caller]
    pub(super) fn platform_hint(
        &self,
        text: impl Into<gpui_kit::SharedString>,
        cx: &Context<Self>,
    ) -> Label {
        design::muted(text, self.manager.text_scale, cx).min_w_0()
    }

    fn platform_busy(&self) -> bool {
        self.picking
            || self.platform.checking_folder
            || self.exit_requested
            || self.platform.restart_queued
            || self.state.activity.closing
            || self.platform.updates.busy
            || self.pending.is_some()
    }

    fn restart_blocked(&self) -> bool {
        self.platform_busy()
            || self.state.official.busy.is_some()
            || self.state.upgrades.values().any(|u| {
                !matches!(
                    u.phase,
                    UpgradePhase::Completed
                        | UpgradePhase::RolledBack
                        | UpgradePhase::RecoveryFailed
                )
            })
    }

    // Both operations run after shutdown. A cancelled exit must never carry
    // a previously approved change into a later, ordinary quit.
    pub(super) fn cancel_platform_restart(&mut self) {
        if self.platform.restart_queued {
            self.platform.restart_queued = false;
            host_update::cancel_restart();
            installation::cancel_switch();
        }
    }

    fn restart_after(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        if let Err(message) = result {
            self.local_error = Some(message);
            cx.notify();
            return;
        }
        self.platform.clear_confirmations();
        self.platform.restart_queued = true;
        self.request_exit(cx);
        if !self.exit_requested && !matches!(self.script_leave, Some(script_settings::Leave::Exit))
        {
            self.cancel_platform_restart();
        }
    }

    fn choose_path(&self, choice: Selection, cx: &mut Context<Self>) -> Button {
        main_style::button(choice.id())
            .outline()
            .label(choice.title())
            .disabled(self.platform_busy())
            .on_click(cx.listener(move |v, _, _, cx| v.pick_platform_path(choice, cx)))
    }

    fn pick_platform_path(&mut self, choice: Selection, cx: &mut Context<Self>) {
        if self.platform_busy() {
            return;
        }
        self.picking = true;
        self.local_error = None;
        self.platform.clear_confirmations();
        cx.notify();
        let page = self.page.clone();
        let setup = self.state.official.onboarding;
        let file = choice == Selection::LocalUpdate;
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: file,
            directories: !file,
            multiple: false,
            prompt: Some(choice.title().into()),
        });
        cx.spawn(async move |view, cx| {
            let selection = paths.await;
            let _ = view.update(cx, |v, cx| {
                v.picking = false;
                cx.notify();
                if page != v.page
                    || setup != v.state.official.onboarding
                    || v.state.activity.closing
                {
                    return;
                }
                match selection {
                    Ok(Ok(Some(paths))) => {
                        let Some(path) = paths.into_iter().next() else {
                            return;
                        };
                        if v.platform_busy() {
                            v.local_error = Some(zh!("platform.busy").into());
                        } else if file {
                            host_update::import(path);
                        } else {
                            v.prepare_profile(path, cx);
                        }
                    }
                    Ok(Ok(None)) => {}
                    failure => {
                        let code = match failure {
                            Ok(Err(e)) => e
                                .downcast_ref::<std::io::Error>()
                                .and_then(std::io::Error::raw_os_error),
                            _ => None,
                        };
                        crate::platform_log::record("platform_picker", None, code);
                        v.local_error = Some(zh!("platform.pickerFailed").into());
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn platform_notice_limit(&self) -> Option<gpui_kit::Pixels> {
        (self.state.revision > 0
            && self.platform.updates.enabled
            && self.platform.updates.first_notice)
            .then(|| gpui_kit::px(140.))
    }

    pub(super) fn platform_notice(&self, cx: &mut Context<Self>) -> Option<Div> {
        let limit = self.platform_notice_limit()?;
        let banner = self
            .update_notice(cx)
            .when_some(self.platform.updates.error.clone(), |d, error| {
                d.child(design::error(error, self.manager.text_scale, cx))
            });
        Some(
            div()
                .flex_none()
                .border_b(design::HAIRLINE.pixels())
                .border_color(cx.theme().border)
                .child(
                    ScrollContainer::vertical(
                        div()
                            .id("platform-startup-notice")
                            .max_h(limit)
                            .px(main_style::PAGE_PADDING)
                            .py(design::ROW_PADDING_Y)
                            .child(banner),
                    )
                    .with_subtle_scrollbar(),
                ),
        )
    }
}
