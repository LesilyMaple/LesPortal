mod catalog;
mod cleanup;
mod embedded;
mod embedded_output;
mod execution;
mod icon_history_sync;
mod transfer;
mod wire;

use crate::{
    diagnostics,
    store::Store,
    ui::{Action, Event},
};
use async_channel::Sender;
use catalog::Pending;
use cleanup::Cleanup;
use execution::{Completed, Job, Preview};
use lesportal_protocol::{Message, SCRIPT_MANAGE, SCRIPT_RUN};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    io,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};
use transfer::Transfer;
use wire::{Wire, setting};

struct Window {
    id: String,
    active: Arc<AtomicBool>,
    ready: bool,
}

impl Drop for Window {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
    }
}

struct Session<'a> {
    wire: Wire,
    store: io::Result<Store>,
    temp: PathBuf,
    events: &'a Sender<Event>,
    window: Option<Window>,
    embedded: Option<embedded::Embedded>,
    pending: HashMap<String, Pending>,
    latest_catalog_request: Option<String>,
    catalog_failed: bool,
    icon_input: lesportal_protocol::script_editor::Assembly,
    icons_ready: bool,
    icon_sync: icon_history_sync::IconHistorySync,
    icon_conflict: bool,
    transfer: Transfer,
    cleanup: Cleanup,
    jobs: HashMap<String, Job>,
    done: mpsc::Sender<Completed>,
    recent: VecDeque<String>,
    previews: VecDeque<Preview>,
}

pub fn run(events: &Sender<Event>, actions: mpsc::Receiver<Action>) -> io::Result<()> {
    let wire = Wire::connect().inspect_err(|e| {
        diagnostics::record(None, "SESSION_CONNECT", e.raw_os_error(), None, None)
    })?;
    let (done, finished) = mpsc::channel();
    let mut session = Session {
        wire,
        store: Store::open(setting("LESPORTAL_PLUGIN_DATA_DIR")?.into()),
        temp: setting("LESPORTAL_PLUGIN_TEMP_DIR")?.into(),
        events,
        window: None,
        embedded: None,
        pending: HashMap::new(),
        latest_catalog_request: None,
        catalog_failed: false,
        icon_input: Default::default(),
        icons_ready: false,
        icon_sync: Default::default(),
        icon_conflict: false,
        transfer: Transfer::default(),
        cleanup: Cleanup::default(),
        jobs: HashMap::new(),
        done,
        recent: VecDeque::new(),
        previews: VecDeque::new(),
    };
    if let Err(e) = &session.store {
        diagnostics::record(None, "OPEN_SCRIPT_LIBRARY", e.raw_os_error(), None, None);
    }
    session.serve(actions, finished).inspect_err(|e| {
        diagnostics::record(
            session.window.as_ref().map(|w| w.id.as_str()),
            "SESSION_IO",
            e.raw_os_error(),
            None,
            None,
        );
        for id in session.jobs.keys() {
            diagnostics::record(Some(id), "SESSION_IO", e.raw_os_error(), None, None);
        }
    })
}

impl Session<'_> {
    fn ui(&self, event: Event) -> io::Result<()> {
        if let Some(id) = self.embedded.as_ref().map(|p| p.owner.as_str()) {
            match &event {
                Event::Run { .. } | Event::Icons { .. } => self.send_editor_event(id, &event)?,
                Event::ImportPreview { owner, .. }
                | Event::Imported { owner, .. }
                | Event::SyncState { owner, .. }
                | Event::TransferError { owner, .. }
                | Event::Exported { owner, .. }
                    if owner == id =>
                {
                    return self.send_editor_event(id, &event);
                }
                _ => {}
            }
        }
        self.events
            .send_blocking(event)
            .map_err(|_| io::Error::other("脚本管理窗口已退出"))
    }

    fn manager(&self, id: &str) -> bool {
        self.window.as_ref().is_some_and(|w| w.id == id)
    }

    fn remember(&mut self, id: &str) {
        self.recent.push_back(id.to_owned());
        if self.recent.len() > 1024 {
            self.recent.pop_front();
        }
    }

    fn result(&mut self, id: String, output: Value) -> io::Result<()> {
        self.remember(&id);
        self.wire.send(Message::Result {
            execution_id: id,
            output,
        })
    }

    fn fail(
        &mut self,
        id: String,
        step: &str,
        system: Option<i32>,
        message: &str,
    ) -> io::Result<()> {
        diagnostics::record(Some(&id), step, system, None, None);
        let code = if step.len() <= 64
            && !step.is_empty()
            && step
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        {
            step
        } else {
            "SCRIPT_FAILED"
        };
        if self.wire.features.iter().any(|f| f == "diagnostics.events") {
            self.wire.send(Message::Diagnostic {
                execution_id: Some(id.clone()),
                level: "error".into(),
                code: code.chars().take(32).collect(),
            })?;
        }
        self.remember(&id);
        self.wire.send(Message::Error {
            execution_id: id,
            namespace: format!("plugin:{}", self.wire.manifest.plugin_id),
            code: code.into(),
            message: Some(message.to_owned()),
        })
    }

    fn cancel(&mut self, id: String) -> io::Result<()> {
        self.remember(&id);
        self.wire.send(Message::Cancelled { execution_id: id })
    }

    fn open(&mut self, id: String, handoff: bool) -> io::Result<()> {
        // A recovery-only refresh can supply this window's first snapshot.
        if self.edit_pending()
            || self.icon_sync.sending_changes()
            || self.window.as_ref().is_some_and(|window| {
                !window.ready
                    || self.pending.values().any(
                        |request| matches!(request, Pending::Run {owner} if *owner == window.id),
                    )
            })
        {
            return self.fail(
                id,
                "SCRIPT_EDIT_PENDING",
                None,
                "管理窗口正在打开、保存或等待确认，请稍后再试。",
            );
        }
        if let Some(old) = self.window.take() {
            self.result(old.id.clone(), json!({"outcome":"refocused"}))?;
        }
        let active = Arc::new(AtomicBool::new(true));
        let store = match &self.store {
            Ok(s) => s,
            Err(e) => {
                return self.fail(
                    id,
                    "OPEN_SCRIPT_LIBRARY",
                    e.raw_os_error(),
                    "无法读取脚本库，请检查插件标准数据目录及本地诊断。",
                );
            }
        };
        self.ui(Event::Open {
            execution: id.clone(),
            active: active.clone(),
            handoff,
            entries: store.entries(),
            profiles: store.profiles(),
        })?;
        self.window = Some(Window {
            id,
            active,
            ready: false,
        });
        self.notify_icons()?;
        self.sync_catalog(Pending::Refresh)?;
        Ok(())
    }

    fn invoke(
        &mut self,
        id: String,
        action: String,
        parameters: Value,
        handoff: bool,
    ) -> io::Result<()> {
        if self.recent.contains(&id) || self.manager(&id) || self.jobs.contains_key(&id) {
            // IPC can repeat a frame; it must never execute the user's command twice.
            return Ok(());
        }
        self.wire.send(Message::Accepted {
            execution_id: id.clone(),
        })?;
        let valid = self
            .wire
            .manifest
            .actions
            .iter()
            .find(|a| a.action_id == action)
            .is_some_and(|a| a.input.validate(&parameters).is_ok());
        if !valid {
            return self.fail(id, "INPUT_INVALID", None, "脚本动作参数无效。");
        }
        match action.as_str() {
            SCRIPT_MANAGE => self.open(id, handoff),
            SCRIPT_RUN => self.start_job(id, parameters),
            _ => self.fail(id, "ACTION_UNKNOWN", None, "无法找到此动作。"),
        }
    }

    fn close_window(&mut self, id: String, cancelled: bool) -> io::Result<()> {
        self.window.take();
        self.transfer.close_manager(&id);
        self.ui(Event::Close(id.clone()))?;
        if cancelled {
            self.cancel(id)
        } else {
            self.result(id, json!({"outcome":"closed"}))
        }
    }

    fn user_action(&mut self, action: Action) -> io::Result<()> {
        match action {
            Action::Ready(id, hwnd) if self.manager(&id) => {
                self.wire.send(Message::ForegroundReady {
                    execution_id: id,
                    window_id: "scripts".into(),
                    hwnd,
                })
            }
            Action::Attempted(id, result) if self.manager(&id) => {
                self.wire.send(Message::ForegroundAttempted {
                    execution_id: id,
                    activated: result.is_ok(),
                    system_code: result.err().flatten(),
                })
            }
            Action::Opened(id) if self.manager(&id) => {
                self.window.as_mut().unwrap().ready = true;
                self.show_results()
            }
            Action::Closed(id) if self.manager(&id) => self.close_window(id, false),
            Action::Failed(id, step, system) if self.manager(&id) => {
                self.window.take();
                self.transfer.close_manager(&id);
                self.ui(Event::Close(id.clone()))?;
                self.fail(
                    id,
                    &step,
                    system.map(|c| c as i32),
                    "脚本管理窗口打开失败。",
                )
            }
            Action::Report(id, step, system) if self.manager(&id) => {
                diagnostics::record(Some(&id), &step, system.map(|c| c as i32), None, None);
                Ok(())
            }
            Action::Save {
                owner,
                id,
                revision,
                icon,
                history,
                history_edit,
                script,
                run,
                shell_confirmed,
            } if self.edit_owner(&owner) => {
                if history.is_some() != history_edit.is_some() {
                    return self.history_unavailable(&owner);
                }
                self.save(
                    owner,
                    id,
                    revision,
                    script,
                    run,
                    shell_confirmed,
                    None,
                    icon,
                    history_edit.map(|edit| *edit),
                )
            }
            Action::Delete {
                owner,
                id,
                revision,
            } if self.edit_owner(&owner) => self.delete(owner, &id, revision),
            Action::PreviewImport { owner, paths } if self.edit_owner(&owner) => {
                self.preview_import(owner, paths)
            }
            Action::ApplyImport {
                owner,
                token,
                choices,
            } if self.edit_owner(&owner) => self.apply_import(owner, token, choices),
            Action::DiscardPreview { owner, token } if self.edit_owner(&owner) => {
                self.transfer.discard_token(&owner, &token);
                Ok(())
            }
            Action::Export {
                owner,
                destination,
                items,
                plain,
            } if self.edit_owner(&owner) => self.export_scripts(owner, destination, items, plain),
            Action::RetrySync { owner, use_local } if self.edit_owner(&owner) => {
                self.retry_sync(owner, use_local)
            }
            Action::Stop(id)
                if self.embedded.is_some() || self.window.as_ref().is_some_and(|w| w.ready) =>
            {
                if let Some(job) = self.jobs.get(&id) {
                    job.cancel.store(true, Ordering::Release);
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn serve(
        &mut self,
        actions: mpsc::Receiver<Action>,
        finished: mpsc::Receiver<Completed>,
    ) -> io::Result<()> {
        let mode = setting("LESPORTAL_START_MODE")?;
        let mut active = mode == "normal";
        let diagnostics = self.wire.features.iter().any(|f| f == "diagnostics.events");
        if active && self.store.is_ok() {
            self.sync_catalog(Pending::Refresh)?;
            self.schedule_cleanup(None);
        }
        loop {
            self.poll_transfer()?;
            self.poll_cleanup()?;
            let quiet = self.window.is_none() && self.jobs.is_empty() && !self.transfer.busy();
            let wait_for_host = quiet && !self.cleanup.pending();
            let mut transferring = false;
            if wait_for_host || self.wire.available()? {
                let message = self.wire.read()?;
                let editor_enabled = active
                    && self
                        .wire
                        .features
                        .iter()
                        .any(|f| f == lesportal_protocol::script_editor::FEATURE);
                let handoff = matches!(message, Message::ForegroundInvoke { .. });
                transferring = matches!(
                    message,
                    Message::ScriptIconData { .. }
                        | Message::ScriptEditorNext { .. }
                        | Message::ScriptEditorData { .. }
                );
                match message {
                    Message::ScriptIconData { part } if active => {
                        let snapshot = self
                            .icon_input
                            .push::<lesportal_ui::ScriptIconSnapshot>(part)?;
                        self.wire.send(Message::ScriptIconNext)?;
                        if let Some(mut snapshot) = snapshot
                            && let Ok(store) = &mut self.store
                        {
                            // Source defaults are derived from each script, never user edits.
                            snapshot.icons.retain(|_, icon| {
                                icon.source_icon = None;
                                *icon != lesportal_ui::ScriptIcon::default()
                            });
                            if !self.icons_ready || snapshot != *store.icons {
                                self.icons_ready = true;
                                store.icons = Arc::new(snapshot);
                                self.icon_sync.observe(&store.icons.history);
                                if !self.icon_sync.publishing() {
                                    self.notify_icons()?;
                                }
                            }
                        }
                    }
                    Message::ScriptEditorNext { owner } if editor_enabled => {
                        self.editor_next(owner)?
                    }
                    Message::ScriptEditorMount { owner, open } if editor_enabled => {
                        self.mount_editor(owner, open)?
                    }
                    Message::ScriptEditorData { owner, part } if editor_enabled => {
                        self.editor_input(owner, part)?
                    }
                    Message::Invoke {
                        execution_id,
                        action_id,
                        parameters,
                    }
                    | Message::ForegroundInvoke {
                        execution_id,
                        action_id,
                        parameters,
                    } if active => self.invoke(execution_id, action_id, parameters, handoff)?,
                    Message::ForegroundProceed {
                        execution_id,
                        expected_foreground,
                    } if self.manager(&execution_id) => self.ui(Event::Proceed {
                        execution: execution_id,
                        expected: expected_foreground,
                    })?,
                    Message::ForegroundResult {
                        execution_id,
                        status,
                        system_code,
                    } if self.manager(&execution_id) => match status.as_str() {
                        "activated" => self.ui(Event::Confirmed(execution_id))?,
                        "cancelled" => self.close_window(execution_id, true)?,
                        _ => {
                            self.window.take();
                            self.transfer.close_manager(&execution_id);
                            self.ui(Event::Close(execution_id.clone()))?;
                            self.fail(
                                execution_id,
                                "WINDOW_FOREGROUND_FAILED",
                                system_code.map(|n| n as i32),
                                "未能取得前台窗口。",
                            )?;
                        }
                    },
                    Message::ForegroundProceed { .. } | Message::ForegroundResult { .. } => {}
                    Message::ForegroundChordResult {
                        execution_id,
                        status,
                        step,
                        system_code,
                    } => {
                        self.finish_shortcut(execution_id, &status, &step, system_code)?;
                    }
                    Message::ScriptHostResult {
                        request_id,
                        status,
                        error,
                        ..
                    } => self.host_result(request_id, &status, error)?,
                    Message::Cancel { execution_id } => {
                        if self.manager(&execution_id) {
                            self.close_window(execution_id, true)?;
                        } else if let Some(job) = self.jobs.get(&execution_id) {
                            job.cancel.store(true, Ordering::Release);
                        }
                    }
                    Message::Ping { sequence } => self.wire.send(Message::Pong { sequence })?,
                    Message::SetBackground { .. } => self
                        .wire
                        .send(Message::BackgroundState { enabled: false })?,
                    Message::PrepareUpgrade {
                        from_schema,
                        to_schema,
                    } if mode == "upgrade-check"
                        && self.store.is_ok()
                        && self.wire.manifest.can_upgrade_data_from(from_schema)
                        && self.wire.manifest.data_schema_version() == to_schema =>
                    {
                        self.wire.send(Message::UpgradePrepared {
                            data_schema_version: to_schema,
                        })?
                    }
                    Message::PrepareUpgrade { .. } if mode == "upgrade-check" => {
                        self.wire.send(Message::UpgradeRejected {
                            code: "SCHEMA_UNSUPPORTED".into(),
                        })?
                    }
                    Message::ActivateUpgrade if mode != "upgrade-check" => {
                        active = true;
                        if self.store.is_ok() {
                            self.sync_catalog(Pending::Refresh)?;
                            self.schedule_cleanup(None);
                        }
                    }
                    Message::Stop => {
                        self.finish_writes_on_stop();
                        return Ok(());
                    }
                    _ => return Err(io::Error::other("脚本插件收到未预期的消息")),
                }
            }
            for action in actions.try_iter().take(32) {
                self.user_action(action)?;
            }
            for result in finished.try_iter().take(32) {
                self.finish_job(result)?;
            }
            if active && diagnostics {
                while let Some(code) = lesportal_ui::design::take_ui_diagnostic() {
                    self.wire.send(Message::Diagnostic {
                        level: "warn".into(),
                        code,
                        execution_id: None,
                    })?;
                }
            }
            if !wait_for_host && !transferring {
                std::thread::sleep(Duration::from_millis(if quiet { 80 } else { 8 }));
            }
        }
    }
}
