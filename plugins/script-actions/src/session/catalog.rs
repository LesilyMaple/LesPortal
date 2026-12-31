use super::icon_history_sync::Receipt;
use super::*;
use crate::model::Script;
use uuid::Uuid;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, GetForegroundWindow, GetWindowThreadProcessId,
};

const CLEANUP_RETRY: &str = "入口已同步，本地记录清理失败，请点「重试同步」。";
const HISTORY_WARNING: &str = "上次图标收藏或最近使用的修改无法确认，已保留平台记录，请核对。";

pub(super) enum Pending {
    Refresh,
    Import {
        owner: String,
        summary: String,
        selected: Option<String>,
    },
    Retry {
        owner: String,
    },
    Edit {
        owner: String,
        saved: Option<(String, u64)>,
        run: bool,
    },
    Run {
        owner: String,
    },
}

impl Session<'_> {
    pub(super) fn replace_store(&mut self, mut updated: Store) {
        // A Host snapshot can arrive while the file worker is running.
        if let Ok(current) = &self.store {
            updated.icons = current.icons.clone();
        }
        self.store = Ok(updated);
    }

    pub(super) fn notify_icons(&self) -> io::Result<()> {
        if self.icons_ready
            && (self.window.is_some() || self.embedded.is_some())
            && let Ok(store) = &self.store
        {
            self.ui(Event::Icons {
                snapshot: store.displayed_icons(self.icon_sync.displayed(&store.icons.history)),
                conflict: self.icon_conflict,
            })?;
        }
        Ok(())
    }

    pub(super) fn sync_catalog(&mut self, pending: Pending) -> io::Result<()> {
        if self.icon_sync.publishing() {
            return Ok(());
        }
        let store = self
            .store
            .as_ref()
            .map_err(|_| io::Error::other("无法读取脚本库"))?;
        let request_id = Uuid::new_v4().to_string();
        if (store.has_icon_changes() || store.saved_history().is_some())
            && (self.cleanup.running() || self.transfer.busy())
        {
            // A refresh on editor mount may overlap a worker. Its write will refresh the index.
            return Ok(());
        }
        if let Some(update) = self.icon_sync.prepare(store, &request_id) {
            lesportal_protocol::script_editor::send(&update, |part| {
                self.wire.send(Message::ScriptIconData { part })
            })?;
        }
        self.wire.send(Message::ScriptCatalogSync {
            request_id: request_id.clone(),
            items: store.catalog(),
        })?;
        self.latest_catalog_request = Some(request_id.clone());
        self.pending.insert(request_id, pending);
        Ok(())
    }

    pub(super) fn edit_owner(&self, id: &str) -> bool {
        self.window.as_ref().is_some_and(|w| w.ready && w.id == id)
            || self.embedded.as_ref().is_some_and(|e| e.owner == id)
    }

    pub(super) fn editing(&self) -> bool {
        self.icon_sync.publishing() || self.edit_pending()
    }

    pub(super) fn edit_pending(&self) -> bool {
        self.transfer.busy()
            || self.pending.values().any(|p| {
                matches!(
                    p,
                    Pending::Edit { .. } | Pending::Import { .. } | Pending::Retry { .. }
                )
            })
    }

    pub(super) fn history_unavailable(&self, owner: &str) -> io::Result<()> {
        diagnostics::record(None, "SCRIPT_HISTORY_BASE_UNAVAILABLE", None, None, None);
        self.notify_icons()?;
        self.ui_to(
            owner,
            Event::EditFailed("图标记录已变化，请核对后重新保存。".into()),
        )
    }

    pub(super) fn save(
        &mut self,
        owner: String,
        id: Option<String>,
        revision: u64,
        script: Script,
        run: bool,
        shell_confirmed: bool,
        assigned_id: Option<Uuid>,
        icon: Option<lesportal_ui::ScriptIconChange>,
        history_edit: Option<lesportal_script_editor::IconHistoryDraft>,
    ) -> io::Result<()> {
        if run && script.source == crate::model::Source::Shortcut {
            if let Some(editor) = self.embedded.as_mut().filter(|e| e.owner == owner) {
                editor.ticket = None;
            }
            return self.ui_to(
                &owner,
                Event::EditFailed("请保存动作，再从目标应用触发发送按键。".into()),
            );
        }
        // Capture before starting the worker. Keep the original Some even
        // for a no-op so save_configured retains artwork-only validation.
        let (history, draft) = if let Some(edit) = history_edit {
            let Some((target, draft)) = self
                .store
                .as_ref()
                .ok()
                .filter(|_| self.icons_ready)
                .and_then(|store| self.icon_sync.capture(&store.icons.history, edit))
            else {
                return self.history_unavailable(&owner);
            };
            (Some(target), Some(draft))
        } else {
            (None, None)
        };
        self.start_work(owner, transfer::WorkKind::Save, move |mut store| {
            let saved = store.save_configured(
                id,
                revision,
                script,
                shell_confirmed,
                assigned_id,
                icon,
                history,
            )?;
            Ok(transfer::Outcome::Edit {
                store,
                saved: Some(saved),
                deleted: None,
                history: draft,
                run,
            })
        })
    }

    pub(super) fn delete(&mut self, owner: String, id: &str, revision: u64) -> io::Result<()> {
        let id = id.to_owned();
        self.start_work(owner, transfer::WorkKind::Delete, move |mut store| {
            store.delete(&id, revision)?;
            Ok(transfer::Outcome::Edit {
                store,
                saved: None,
                deleted: Some(id),
                history: None,
                run: false,
            })
        })
    }

    fn sync_state(&self, needed: bool) -> io::Result<()> {
        for owner in self
            .embedded
            .iter()
            .map(|e| &e.owner)
            .chain(self.window.iter().map(|w| &w.id))
        {
            self.ui(Event::SyncState {
                owner: owner.clone(),
                needed,
            })?;
        }
        Ok(())
    }

    pub(super) fn retry_sync(&mut self, owner: String, use_local: Option<bool>) -> io::Result<()> {
        if self.editing() || self.cleanup.running() {
            return self.ui(Event::TransferError {
                owner,
                message: "正在处理上一项修改，请稍后重试同步。".into(),
            });
        }
        if let Ok(store) = &mut self.store
            && store.needs_icon_cleanup
        {
            if let Err(e) = store.flush_icon_cleanup() {
                diagnostics::record(
                    None,
                    "SCRIPT_ICON_CLEANUP_RETRY",
                    e.raw_os_error(),
                    None,
                    None,
                );
                return self.ui_to(&owner, Event::Notice(CLEANUP_RETRY.into()));
            }
            if !self.catalog_failed {
                self.sync_state(false)?;
                let notice = if self.icon_sync.take_warning() {
                    HISTORY_WARNING
                } else {
                    ""
                };
                return self.ui_to(&owner, Event::Notice(notice.into()));
            }
        }
        if let Some(use_local) = use_local
            && self.icon_conflict
        {
            if let Ok(store) = &mut self.store
                && let Err(error) = store.resolve_icons(use_local)
            {
                diagnostics::record(
                    Some(&owner),
                    "RESOLVE_SCRIPT_ICONS",
                    error.raw_os_error(),
                    None,
                    None,
                );
                return self.ui_to(&owner, Event::Notice("图标选择未保存，请重试。".into()));
            }
            self.icon_conflict = false;
            self.notify_icons()?;
        }
        self.sync_catalog(Pending::Retry { owner })
    }

    pub(super) fn host_result(
        &mut self,
        id: String,
        status: &str,
        error: Option<String>,
    ) -> io::Result<()> {
        let Some(pending) = self.pending.remove(&id) else {
            return Ok(());
        };
        let receipt = match &mut self.store {
            Ok(store) => {
                self.icon_sync
                    .finish(store, &id, status, error.as_deref(), self.icons_ready)
            }
            Err(_) => Receipt::Unrelated,
        };
        if matches!(receipt, Receipt::Processed | Receipt::CleanupFailed) {
            self.icon_conflict = error
                .as_deref()
                .is_some_and(|e| e.starts_with("SCRIPT_ICON_CONFLICT"));
            self.notify_icons()?;
        }
        let stale = matches!(receipt, Receipt::Stale);
        let cleanup = matches!(receipt, Receipt::CleanupFailed);
        let dirty = self.store.as_ref().is_ok_and(|s| s.needs_icon_cleanup);
        let mut warning = false;
        if self.latest_catalog_request.as_deref() == Some(&id) {
            self.latest_catalog_request = None;
            self.catalog_failed = status != "synced" || stale;
            self.sync_state(self.catalog_failed || dirty)?;
            let can_report = match &pending {
                Pending::Refresh => self.window.is_some() || self.embedded.is_some(),
                Pending::Edit { owner, .. }
                | Pending::Retry { owner }
                | Pending::Import { owner, .. } => self.edit_owner(owner),
                Pending::Run { .. } => false,
            };
            warning =
                !self.catalog_failed && !cleanup && can_report && self.icon_sync.take_warning();
        }
        // Preserve the existing save-and-run gate on local ACK failure.
        let status = if cleanup || stale { "failed" } else { status };
        if let Pending::Import { owner, .. } | Pending::Edit { owner, .. } = &pending {
            self.refresh_other_editor(owner)?;
        }
        let retry = if cleanup {
            CLEANUP_RETRY
        } else if self.icon_conflict {
            "图标已在其他位置更改，请在脚本列表选择要保留的版本。"
        } else {
            "入口未同步，请点「重试同步」。"
        };
        match pending {
            Pending::Import { owner, .. } | Pending::Retry { owner }
                if !self.edit_owner(&owner) =>
            {
                Ok(())
            }
            Pending::Import {
                owner,
                mut summary,
                selected,
            } => {
                if warning {
                    summary.push('。');
                    summary.push_str(HISTORY_WARNING);
                }
                let notice = if status == "synced" {
                    summary
                } else {
                    diagnostics::record(Some(&owner), "SYNC_SCRIPT_INDEX", None, None, None);
                    format!("{summary}。{retry}")
                };
                let store = self
                    .store
                    .as_ref()
                    .map_err(|_| io::Error::other("无法读取脚本库"))?;
                self.ui(Event::Imported {
                    owner,
                    selected,
                    entries: store.entries(),
                    profiles: store.profiles(),
                    notice,
                })
            }
            Pending::Retry { owner } => {
                if status != "synced" {
                    diagnostics::record(Some(&owner), "SYNC_SCRIPT_INDEX", None, None, None);
                }
                self.ui_to(
                    &owner,
                    Event::Notice(if warning {
                        HISTORY_WARNING.into()
                    } else if status == "synced" {
                        String::new()
                    } else {
                        retry.into()
                    }),
                )
            }
            Pending::Refresh if status != "synced" || warning => {
                if status != "synced" {
                    diagnostics::record(
                        self.window
                            .as_ref()
                            .map(|w| w.id.as_str())
                            .or_else(|| self.embedded.as_ref().map(|e| e.owner.as_str())),
                        "SYNC_SCRIPT_INDEX",
                        None,
                        None,
                        None,
                    );
                }
                let notice = String::from(if warning { HISTORY_WARNING } else { retry });
                if let Some(e) = &self.embedded {
                    self.ui_to(&e.owner, Event::Notice(notice.clone()))?;
                }
                self.ui(Event::Notice(notice))
            }
            Pending::Refresh => Ok(()),
            Pending::Edit { owner, saved, run } => {
                let synced = status == "synced";
                if !synced {
                    diagnostics::record(Some(&owner), "SYNC_SCRIPT_INDEX", None, None, None);
                }
                if !self.edit_owner(&owner) {
                    return Ok(());
                }
                let store = self
                    .store
                    .as_ref()
                    .map_err(|_| io::Error::other("无法读取脚本库"))?;
                let notice = if !synced {
                    format!("本地修改已保存。{retry}")
                } else if warning {
                    HISTORY_WARNING.into()
                } else {
                    String::new()
                };
                self.ui_to(
                    &owner,
                    Event::Library {
                        entries: store.entries(),
                        profiles: store.profiles(),
                        selected: saved.as_ref().map(|s| s.0.clone()),
                        notice,
                    },
                )?;
                if synced
                    && run
                    && let Some((script_id, revision)) = saved
                {
                    if let Some(editor) = self.embedded.as_mut().filter(|e| e.owner == owner) {
                        if let Some(ticket) = editor.ticket.take() {
                            self.wire.send(Message::ScriptEditorSavedRun {
                                owner,
                                ticket,
                                script_id,
                                revision,
                            })?;
                        }
                        return Ok(());
                    }
                    let request_id = Uuid::new_v4().to_string();
                    let mut owner_pid = 0;
                    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut owner_pid) };
                    if owner_pid == std::process::id()
                        && unsafe { AllowSetForegroundWindow(self.wire.host_pid) } == 0
                    {
                        diagnostics::record(
                            Some(&owner),
                            "ALLOW_HOST_FOREGROUND",
                            io::Error::last_os_error().raw_os_error(),
                            None,
                            None,
                        );
                    }
                    self.wire.send(Message::ScriptRunRequest {
                        request_id: request_id.clone(),
                        management_execution_id: owner.clone(),
                        script_id,
                        revision,
                    })?;
                    self.pending.insert(request_id, Pending::Run { owner });
                }
                Ok(())
            }
            Pending::Run { owner } if self.edit_owner(&owner) => match status {
                "confirmation" => {
                    self.pending.insert(id, Pending::Run { owner });
                    self.ui(Event::Notice("请在 LesPortal 中确认本次脚本调用。".into()))
                }
                "submitted" => Ok(()),
                _ => {
                    diagnostics::record(Some(&owner), "REQUEST_SCRIPT_RUN", None, None, None);
                    let message = match error.as_deref().and_then(|e| e.split_whitespace().next()) {
                        Some("SCRIPT_VERSION_CHANGED") => "脚本已更新，请重新选择。",
                        Some("SCRIPT_ALREADY_RUNNING") => "脚本正在运行。",
                        Some("SCRIPT_RUN_DISMISSED") => "",
                        _ => "脚本未启动，请检查设置后重试。",
                    };
                    self.ui(Event::Notice(message.into()))
                }
            },
            Pending::Run { .. } => Ok(()),
        }
    }
}
