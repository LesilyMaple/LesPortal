//! Route each form reply exactly once. Never retain submitted values or credentials.
use super::{plugin_settings_header::Installation, *};
use crate::library::{
    ActivityCommand, AiSettingsCommand, GovernanceCommand, ImportIssue, OfficialCommand,
    PageFeedback,
};
use gpui_kit::{App, Div, WeakEntity};
use lesportal_ui::{design::FeedbackTone, zh};

enum Owner {
    Source(Installation),
    Blacklist,
    Ai,
    Recording,
    Setting {
        target: Installation,
        key: String,
        inline: bool,
        generation: Option<u64>,
    },
}

struct Request {
    id: u64,
    owner: Owner,
    dialog_alive: Option<Box<dyn Fn() -> bool>>,
}

enum SettingStatus {
    NextStart(Option<u64>),
    Failed(String),
}

#[derive(Default)]
pub(super) struct FormFeedback {
    request: Option<Request>,
    interrupted: Option<u64>,
    settings: Vec<(Installation, String, SettingStatus)>,
    sources: Vec<(Installation, String)>,
    blacklist: Option<String>,
}

impl FormFeedback {
    pub(super) fn leave_page(&mut self) {
        self.sources.clear();
        self.blacklist = None;
        self.settings
            .retain(|(_, _, status)| matches!(status, SettingStatus::NextStart(_)));
    }

    pub(super) fn open_source(&mut self, id: &str) {
        self.sources.retain(|(target, _)| target.id != id);
    }

    pub(super) fn open_blacklist(&mut self) {
        self.blacklist = None;
    }

    fn reconcile(&mut self, state: &LibraryState) {
        let installed = |target: &Installation| state.packages.iter().any(|p| target.represents(p));
        self.sources.retain(|(target, _)| installed(target));
        self.settings.retain(|(target, _, status)| {
            if !installed(target) {
                return false;
            }
            !matches!(status, SettingStatus::NextStart(previous)
                if state.sessions.get(&target.id).is_some_and(|s|
                    matches!(s.phase, SessionPhase::Ready { .. }) && Some(s.generation) != *previous))
        });
    }
}

impl LibraryWindow {
    pub(super) fn saving_form(&self) -> bool {
        self.forms.request.is_some()
    }

    fn form_target(&self, plugin: &str, hash: &str, source: &str) -> Result<Installation, String> {
        self.state
            .packages
            .iter()
            .find(|p| {
                p.manifest.plugin_id == plugin && p.content_hash == hash && p.source == source
            })
            .map(Installation::new)
            .ok_or_else(|| zh!("manager.outdated").to_owned())
    }

    pub(super) fn send_dialog<T: 'static>(
        &mut self,
        command: Command,
        dialog: WeakEntity<T>,
        cx: &mut Context<Self>,
    ) -> Result<u64, String> {
        let owner = match &command {
            Command::Official(OfficialCommand::SetSource {
                plugin,
                hash,
                source,
                ..
            }) => Owner::Source(self.form_target(plugin, hash, source)?),
            Command::Activity(ActivityCommand::Blacklist(_)) => Owner::Blacklist,
            _ => return Err(zh!("platform.busy").into()),
        };
        let id = self.enqueue_page(command, cx)?;
        self.forms.request = Some(Request {
            id,
            owner,
            dialog_alive: Some(Box::new(move || dialog.upgrade().is_some())),
        });
        Ok(id)
    }

    pub(super) fn send_form(
        &mut self,
        command: Command,
        cx: &mut Context<Self>,
    ) -> Result<u64, String> {
        let owner = match &command {
            Command::AiSettings(AiSettingsCommand::Save(_)) => Owner::Ai,
            Command::Governance(GovernanceCommand::SaveRecordingTool { .. }) => Owner::Recording,
            Command::Governance(GovernanceCommand::SaveSetting {
                plugin,
                hash,
                source,
                key,
                ..
            }) => {
                let target = self.form_target(plugin, hash, source)?;
                let inline = target.current(self).is_some_and(|p| {
                    p.manifest.settings.iter().any(|f| {
                        f.key == *key
                            && f.schema.type_name() == "boolean"
                            && !f.schema.has_sensitive_fields()
                    })
                });
                let generation = self.state.sessions.get(plugin).map(|s| s.generation);
                self.clear_setting_feedback(plugin, key);
                Owner::Setting {
                    target,
                    key: key.clone(),
                    inline,
                    generation,
                }
            }
            _ => return Err(zh!("platform.busy").into()),
        };
        match self.enqueue_page(command, cx) {
            Ok(id) => {
                self.forms.request = Some(Request {
                    id,
                    owner,
                    dialog_alive: None,
                });
                Ok(id)
            }
            Err(message) => {
                if let Owner::Setting {
                    target,
                    key,
                    inline: true,
                    ..
                } = owner
                {
                    self.forms
                        .settings
                        .push((target, key, SettingStatus::Failed(message.clone())));
                    cx.notify();
                }
                Err(message)
            }
        }
    }

    pub(super) fn form_result(&self, id: u64) -> Option<Result<(), String>> {
        if self.forms.interrupted == Some(id) {
            return Some(Err(zh!("library.serviceEnded").into()));
        }
        if self.state.page_ack != id {
            return None;
        }
        Some(if self.state.page_ok {
            Ok(())
        } else if let PageFeedback::Error(message) = &self.state.page_feedback {
            Err(message.clone())
        } else {
            Err(zh!("platform.busy").into())
        })
    }

    /// Returns true if the page must not announce this receipt a second time.
    pub(super) fn settle_form(&mut self, disconnected: bool) -> bool {
        self.forms.reconcile(&self.state);
        let Some(id) = self.forms.request.as_ref().map(|request| request.id) else {
            return false;
        };
        if disconnected {
            self.forms.interrupted = Some(id);
            self.pending = None;
            self.pending_page = None;
        }
        let Some(result) = self.form_result(id) else {
            return false;
        };
        let request = self.forms.request.take().unwrap();
        if request.dialog_alive.is_some_and(|alive| alive()) {
            return true;
        }
        match (request.owner, result) {
            (Owner::Recording, result) => self.recording_edit.finish_save(id, result),
            (
                Owner::Setting {
                    target,
                    key,
                    inline,
                    generation,
                },
                result,
            ) if target.matches(self) => {
                let status = match result {
                    Ok(()) => {
                        self.forms
                            .settings
                            .retain(|(installed, field, _)| installed != &target || field != &key);
                        SettingStatus::NextStart(generation)
                    }
                    Err(error) if inline => SettingStatus::Failed(error),
                    Err(_) => return true, // The editor keeps its draft and error.
                };
                self.forms.settings.push((target, key, status));
            }
            (Owner::Source(target), Err(error)) if target.matches(self) => {
                self.forms.sources.push((target, error));
            }
            (Owner::Blacklist, Err(error)) if self.page == ShellPage::AppBlacklist => {
                self.forms.blacklist = Some(error);
            }
            (Owner::Ai, _) | (_, Ok(())) => {}
            (owner, Err(_)) if !self.state.activity.closing => {
                let source = match owner {
                    Owner::Source(target) => {
                        topmost_hint::HintKey::Edit("plugin_source", Some(target.id))
                    }
                    Owner::Setting { target, .. } => {
                        topmost_hint::HintKey::Edit("plugin_setting", Some(target.id))
                    }
                    Owner::Blacklist => topmost_hint::HintKey::Edit("blacklist_add", None),
                    Owner::Ai | Owner::Recording => return true,
                };
                topmost_hint::attention(source, zh!("hint.pageFailed"), None)
            }
            _ => {}
        }
        true
    }

    pub(super) fn clear_setting_feedback(&mut self, plugin: &str, key: &str) {
        self.forms.settings.retain(|(target, field, status)| {
            target.id != plugin || field != key || matches!(status, SettingStatus::NextStart(_))
        });
    }

    pub(super) fn setting_feedback(
        &self,
        package: &InstalledPackage,
        key: &str,
        cx: &App,
    ) -> Option<Div> {
        let scale = self.manager.text_scale;
        if matches!(self.forms.request.as_ref().map(|r| &r.owner),
            Some(Owner::Setting { target, key: field, .. }) if target.represents(package) && field == key)
        {
            return design::save_feedback(true, None, scale, cx);
        }
        let (_, _, status) = self
            .forms
            .settings
            .iter()
            .rev()
            .find(|(target, field, _)| target.represents(package) && field == key)?;
        match status {
            SettingStatus::NextStart(_) => Some(design::feedback_row(
                FeedbackTone::Information,
                zh!("host.setting.nextStart"),
                scale,
                cx,
            )),
            SettingStatus::Failed(error) => design::save_feedback(false, Some(error), scale, cx),
        }
    }

    pub(super) fn blacklist_form_feedback(&self, cx: &App) -> Option<Div> {
        design::save_feedback(
            false,
            self.forms.blacklist.as_deref(),
            self.manager.text_scale,
            cx,
        )
    }

    pub(super) fn manager_feedback(&self, package: &InstalledPackage, cx: &App) -> Vec<Div> {
        let mut rows = Vec::new();
        let scale = self.manager.text_scale;
        if let Some((_, error)) = self
            .forms
            .sources
            .iter()
            .find(|(target, _)| target.represents(package))
        {
            rows.push(design::feedback_row(
                FeedbackTone::Error,
                error.clone(),
                scale,
                cx,
            ));
        }
        if let Some(notice) = self.state.import_issues.get(&package.manifest.plugin_id) {
            let message = match &notice.issue {
                ImportIssue::Preferences => zh!("host.import.enableLater"),
                ImportIssue::Enable => zh!("host.import.enableNow"),
                ImportIssue::Refresh => zh!("host.import.refresh"),
                ImportIssue::Failed(message) => message.as_str(),
            };
            rows.push(design::feedback_row(
                FeedbackTone::Warning,
                message.to_owned(),
                scale,
                cx,
            ));
        }
        rows
    }
}
