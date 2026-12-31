//! Synchronous command handling on the library thread. The loop owns the
//! receiver, selection permits, timers, and the next publication boundary.
use super::{
    ActivityCommand, Catalog, Command, GovernanceCommand, Library, LibraryState, PageFeedback,
    PanelCommand, RuntimeCommand, Stage, TargetId, TranslationReadingChange, WheelCommand,
    host_log, public_error,
};
use crate::{
    catalog::wheel::{WheelBinding, WheelLayout},
    desktop::Change,
};
use lesportal_protocol::clipboard::ClipboardRequest;
use std::{sync::Arc, time::Instant};

/// A reply can succeed or fail independently of whether a snapshot is due.
#[must_use]
pub(super) enum CommandOutcome {
    Unchanged,
    Publish,
    PublishImport(u64),
    ServiceClosed,
    SystemEnding,
}

// A catalog command carries its own reply inside PanelCommand.
enum Reply {
    Direct,
    Page(u64),
    Edit(async_channel::Sender<Result<(), String>>),
}

impl Reply {
    fn page_id(&self) -> Option<u64> {
        match self {
            Self::Page(id) => Some(*id),
            _ => None,
        }
    }

    fn complete(
        self,
        state: &mut LibraryState,
        step: &str,
        result: &Result<Option<String>, String>,
    ) {
        match self {
            Self::Direct => {}
            Self::Edit(reply) => {
                let response = match result {
                    Ok(_) => Ok(()),
                    Err(reason) => Err(public_error(step, reason)),
                };
                let _ = reply.try_send(response);
            }
            Self::Page(id) => {
                state.page_ack = id;
                state.page_ok = result.is_ok();
                state.page_feedback = match result {
                    Ok(_) => PageFeedback::Silent,
                    // These commands have a dedicated result surface and reply.
                    Err(_)
                        if matches!(
                            step,
                            "official_plugins"
                                | "diagnostics_export"
                                | "result_delivery"
                                | "import_enable"
                        ) =>
                    {
                        PageFeedback::Silent
                    }
                    Err(reason) => PageFeedback::Error(public_error(step, reason)),
                };
            }
        }
    }
}

impl LibraryState {
    fn cloud_target(&self, target: &TargetId) -> bool {
        target.config.is_none()
            && target.plugin != lesportal_protocol::SCRIPT_PLUGIN
            && self.official.installed.contains(&target.plugin)
            && self
                .packages
                .iter()
                .any(|p| p.enabled && p.manifest.plugin_id == target.plugin)
    }

    fn cloud_slot<'a>(
        &self,
        wheel: &'a WheelLayout,
        scene: &str,
        slot: u8,
    ) -> Option<&'a WheelBinding> {
        let binding = wheel.slots.get(scene)?.get(&slot)?.as_ref()?;
        self.cloud_target(&binding.target).then_some(binding)
    }
}

impl Command {
    fn changes_cloud_preference(&self, state: &LibraryState) -> bool {
        match self {
            Self::Activity(ActivityCommand::Desktop(change)) => {
                let current = &state.activity.desktop;
                match change {
                    Change::PanelKey(key) => *key != current.panel_key,
                    Change::Blur(close) => *close != current.close_on_blur,
                    Change::HomeOrder(order) => *order != current.home_order,
                    Change::CloseMode(mode) => *mode != current.close_mode,
                    _ => false,
                }
            }
            Self::Governance(GovernanceCommand::SaveTranslationReading { change, .. }) => {
                if !state
                    .official
                    .installed
                    .contains(lesportal_protocol::TRANSLATION_PLUGIN)
                    || !state
                        .packages
                        .iter()
                        .any(|p| p.enabled && p.supports_translation_reading())
                {
                    return false;
                }
                let current = state
                    .translation_reading
                    .as_ref()
                    .and_then(|v| v.as_ref().ok());
                current.is_none_or(|prefs| match change {
                    TranslationReadingChange::Focus(focus) => prefs.focus != *focus,
                    TranslationReadingChange::Palette(palette) => prefs.palette != *palette,
                })
            }
            Self::Governance(GovernanceCommand::SaveSetting {
                plugin, key, value, ..
            }) => {
                let supported = match plugin.as_str() {
                    "org.lesportal.quick-preview" => {
                        !matches!(key.as_str(), "desktop" | "explorer")
                    }
                    "org.lesportal.smart-search" => key == "engine",
                    _ => false,
                };
                supported
                    && state.official.installed.contains(plugin)
                    && state.packages.iter().any(|p| {
                        p.enabled
                            && p.manifest.plugin_id == *plugin
                            && p.settings.get(key) != Some(value)
                    })
            }
            _ => false,
        }
    }

    fn record_entry_queue(&self, at: Instant) {
        match self {
            Command::Wheel(WheelCommand::Submit { .. }) => Stage::WheelQueue.record(at),
            Command::Panel(PanelCommand::Submit { .. }) => Stage::PaletteQueue.record(at),
            Command::Activity(
                ActivityCommand::HotkeyWithContext(..) | ActivityCommand::QuickPreview(_),
            ) => Stage::HotkeyQueue.record(at),
            Command::Activity(ActivityCommand::Confirm(_))
            | Command::Panel(PanelCommand::Confirm { .. }) => Stage::ConfirmationQueue.record(at),
            _ => {}
        }
    }

    fn allowed_while_closing(&self, choosing_exit: bool) -> bool {
        let exit_decision = choosing_exit
            && matches!(
                self,
                Command::Activity(ActivityCommand::KeepRunning | ActivityCommand::BeginExit { .. })
            );
        exit_decision
            || matches!(
                self,
                Command::Panel(_)
                    | Command::Wheel(_)
                    | Command::Activity(
                        ActivityCommand::ForceExit(_)
                            | ActivityCommand::RetryExitHistory
                            | ActivityCommand::ExitWithoutHistory(_)
                    )
                    | Command::Runtime(
                        RuntimeCommand::ScriptEditorClose { .. }
                            | RuntimeCommand::Cancel { .. }
                            | RuntimeCommand::Force(_)
                            | RuntimeCommand::Resync
                    )
            )
    }
}

impl Library {
    fn cloud_edited(&mut self) {
        self.cloud.edited();
        self.state.cloud = Arc::new(self.cloud.view.clone());
    }

    // An import or update request may just open a preview. Detect durable transitions,
    // including background upgrades and pending uninstalls, before polling the worker.
    pub(super) fn check_cloud_installations(&mut self) -> bool {
        let active = self.state.packages.iter().filter(|p| {
            p.pending_uninstall.is_none()
                && self
                    .state
                    .official
                    .installed
                    .contains(&p.manifest.plugin_id)
        });
        if let Some(previous) = &self.cloud_installations
            && active.clone().count() == previous.len()
            && active.clone().all(|p| {
                previous
                    .get(&p.manifest.plugin_id)
                    .is_some_and(|(hash, enabled)| *hash == p.content_hash && *enabled == p.enabled)
            })
        {
            return false;
        }
        let current = active
            .map(|p| {
                (
                    p.manifest.plugin_id.clone(),
                    (p.content_hash.clone(), p.enabled),
                )
            })
            .collect();
        let Some(previous) = self.cloud_installations.replace(current) else {
            return false;
        };
        for (id, (hash, _)) in previous {
            if self
                .cloud_installations
                .as_ref()
                .and_then(|map| map.get(&id))
                .is_none_or(|(new_hash, _)| *new_hash != hash)
            {
                self.cloud.revoke(&id);
            }
        }
        self.cloud_edited();
        true
    }

    pub(super) fn dispatch_command(
        &mut self,
        catalog: &Catalog,
        command: Command,
    ) -> CommandOutcome {
        if let Command::PanelActivationFailed(failure) = command {
            if let Err(error) = failure.write(catalog.platform_dir()) {
                host_log(format_args!(
                    "event=panel_diagnostic_write_failed request_id={} system_code={:?}",
                    failure.request_id,
                    error.raw_os_error()
                ));
                crate::platform_log::record("save_panel_diagnostics", None, error.raw_os_error());
                self.state.storage_warning.panel_log_lost = true;
                return CommandOutcome::Publish;
            }
            return CommandOutcome::Unchanged;
        }

        // Unwrap in sender order. A page confirmation can also have both
        // a desktop source and an explicit interaction surface.
        let (reply, command) = match command {
            Command::FromPageEdit(id, inner, reply) => {
                self.state.page_edit_ack = id;
                (Reply::Edit(reply), *inner)
            }
            Command::FromPage(id, inner) => (Reply::Page(id), *inner),
            Command::FromCatalog(id, panel) => {
                self.state.catalog_ack = id;
                (Reply::Direct, Command::Panel(panel))
            }
            command => (Reply::Direct, command),
        };
        let (foreground, queued_at, command) = match command {
            Command::FromDesktop(source, at, inner) => (source, Some(at), *inner),
            other => (None, None, other),
        };
        let (origin, command) = match command {
            Command::FromSurface(origin, inner) => (origin, *inner),
            command => (
                foreground.as_ref().map(|s| s.surface()).unwrap_or_default(),
                command,
            ),
        };
        if let Some(at) = queued_at {
            command.record_entry_queue(at);
        }

        // Control messages bypass the ordinary command count and exit gate.
        match command {
            Command::AppearanceSaved => {
                self.cloud_edited();
                return CommandOutcome::Publish;
            }
            Command::SystemEnding => return CommandOutcome::SystemEnding,
            Command::Close => {
                self.begin_exit(false);
                return CommandOutcome::ServiceClosed;
            }
            Command::FeedbackPresented(through) => {
                let queue = &mut self.state.activity.feedback;
                if queue.first().is_some_and(|f| f.sequence <= through) {
                    Arc::make_mut(queue).retain(|f| f.sequence > through);
                    return CommandOutcome::Publish;
                }
                return CommandOutcome::Unchanged;
            }
            Command::ExitFeedbackDrained(through) => {
                if self
                    .exit
                    .acknowledge_feedback(&self.state.activity, through)
                {
                    return CommandOutcome::Publish;
                }
                return CommandOutcome::Unchanged;
            }
            Command::FeedbackOutcome {
                execution,
                channel,
                status,
            } => {
                let error_changed = self.feedback_receipts.record(
                    execution,
                    channel,
                    status,
                    &mut self.state.activity.exit_history_errors.receipts,
                );
                if error_changed && self.exit.is_draining() {
                    return CommandOutcome::Publish;
                }
                return CommandOutcome::Unchanged;
            }
            _ => {}
        }

        self.state.completed += 1;
        if self.exit.is_closing() && !command.allowed_while_closing(self.exit.is_choosing()) {
            const CLOSING: &str = "正在退出，已停止接收新请求。";
            if let Some(source) = foreground {
                source.finish("host_closing", "cancelled", None);
            }
            if let Reply::Edit(edit) = &reply {
                let _ = edit.try_send(Err(CLOSING.into()));
            }
            if let Command::ClipboardSettings { reply, .. } = &command {
                let _ = reply.try_send(Err(CLOSING.into()));
            }
            self.state.notice = Some(Err(CLOSING.into()));
            if let Some(id) = reply.page_id() {
                self.state.page_ack = id;
                self.state.page_ok = false;
                self.state.page_feedback = PageFeedback::Silent;
            }
            return CommandOutcome::Publish;
        }
        self.entry_surface = origin;
        self.entry_foreground = foreground;
        self.execute_command(catalog, command, reply)
    }

    fn execute_command(
        &mut self,
        catalog: &Catalog,
        command: Command,
        reply: Reply,
    ) -> CommandOutcome {
        let page_request = reply.page_id();
        let step = command.operation();
        // Panel controls can receive an error through their own reply while the dispatcher
        // returns Ok. Compare committed state, never treat a submission as an edit.
        let panel = matches!(&command, Command::Panel(
            PanelCommand::Bind { target, .. } | PanelCommand::SetEntrypoint { target, .. }
            | PanelCommand::Favorite { target, .. } | PanelCommand::SetIcon { target, .. }
        ) if self.state.cloud_target(target))
        .then(|| {
            (
                self.state.activity.bindings.clone(),
                self.state.entrypoint_preferences.clone(),
                self.state.favorites.clone(),
                self.state.icons.clone(),
            )
        });
        let wheel = matches!(
            &command,
            Command::Wheel(WheelCommand::Save { .. } | WheelCommand::SaveSlots { .. })
        )
        .then(|| self.state.wheel.clone());
        let preference = command.changes_cloud_preference(&self.state);
        // Clipboard preferences use an existing session and reply directly
        // to its page. Only a read can start a session and change the library.
        let clipboard_preference = page_request.is_none()
            && matches!(
                &command,
                Command::ClipboardSettings {
                    request: ClipboardRequest::Pause(_)
                        | ClipboardRequest::AutoPaste(_)
                        | ClipboardRequest::Privacy(_),
                    ..
                }
            );
        let import = matches!(
            &command,
            Command::Import(_) | Command::PrepareUpgrade { .. }
        )
        .then(|| page_request.unwrap_or(self.state.completed));
        let result = if let Some(id) = import {
            crate::platform_log::during_import(Some(id), || {
                crate::platform_log::import_step("library_received");
                let result = self.apply(command, catalog);
                crate::platform_log::import_step(if result.is_ok() {
                    "command_done"
                } else {
                    "command_failed"
                });
                result
            })
        } else {
            self.apply(command, catalog)
        };
        if let Err(reason) = &result {
            crate::platform_log::record_failure(step, reason);
        } else if preference
            || panel.is_some_and(|(bindings, entrypoints, favorites, icons)| {
                bindings != self.state.activity.bindings
                    || entrypoints != self.state.entrypoint_preferences
                    || favorites != self.state.favorites
                    || icons != self.state.icons
            })
            || wheel.is_some_and(|previous| {
                previous.scenes.iter().filter(|s| s.is_builtin()).any(|s| {
                    (0..24).any(|slot| {
                        self.state.cloud_slot(&previous, &s.id, slot)
                            != self.state.cloud_slot(&self.state.wheel, &s.id, slot)
                    })
                })
            })
        {
            self.cloud_edited();
        }
        let reply_step = if step == "plugin_import"
            && self
                .state
                .imported
                .as_ref()
                .is_some_and(|(sequence, _)| *sequence == self.state.completed)
        {
            "import_enable"
        } else {
            step
        };
        reply.complete(&mut self.state, reply_step, &result);
        if let Some(source) = self.entry_foreground.take() {
            if !source.enrolled() {
                source.finish("not_enrolled", "legacy", None);
            } else if result.is_err() {
                source.finish("submission_failed", "unavailable", None);
            }
        }
        self.entry_surface = Default::default();
        // Command replies have their own recipients. The shared notice is
        // reserved for service failures, never a "last success" banner.
        let cleared_notice = self.state.notice.take().is_some();
        if let Some(id) = import {
            CommandOutcome::PublishImport(id)
        } else if cleared_notice || !clipboard_preference {
            CommandOutcome::Publish
        } else {
            CommandOutcome::Unchanged
        }
    }
}
