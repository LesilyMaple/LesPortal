use super::*;
use crate::model::Script;
use uuid::Uuid;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, GetForegroundWindow, GetWindowThreadProcessId,
};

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
    pub(super) fn sync_catalog(&mut self, pending: Pending) -> io::Result<()> {
        let store = self
            .store
            .as_ref()
            .map_err(|_| io::Error::other("无法读取脚本库"))?;
        let request_id = Uuid::new_v4().to_string();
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
        self.transfer.busy()
            || self.pending.values().any(|p| {
                matches!(
                    p,
                    Pending::Edit { .. } | Pending::Import { .. } | Pending::Retry { .. }
                )
            })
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
        self.start_work(owner, transfer::WorkKind::Save, move |mut store| {
            let saved =
                store.save_configured(id, revision, script, shell_confirmed, assigned_id)?;
            Ok(transfer::Outcome::Edit {
                store,
                saved: Some(saved),
                deleted: None,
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
                run: false,
            })
        })
    }

    pub(super) fn retry_sync(&mut self, owner: String) -> io::Result<()> {
        if self.editing() {
            return self.ui(Event::TransferError {
                owner,
                message: "正在处理上一项修改，请稍后重试同步。".into(),
            });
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
        let reason = error.as_deref().unwrap_or("HOST_UNAVAILABLE");
        if self.latest_catalog_request.as_deref() == Some(&id) {
            self.latest_catalog_request = None;
            if let Some(editor) = &self.embedded {
                self.ui(Event::SyncState {
                    owner: editor.owner.clone(),
                    needed: status != "synced",
                })?;
            }
            if let Some(window) = &self.window {
                self.ui(Event::SyncState {
                    owner: window.id.clone(),
                    needed: status != "synced",
                })?;
            }
        }
        if let Pending::Import { owner, .. } | Pending::Edit { owner, .. } = &pending {
            self.refresh_other_editor(owner)?;
        }
        match pending {
            Pending::Import { owner, .. } | Pending::Retry { owner }
                if !self.edit_owner(&owner) =>
            {
                Ok(())
            }
            Pending::Import {
                owner,
                summary,
                selected,
            } => {
                let notice = if status == "synced" {
                    format!("{summary}。入口已同步。")
                } else {
                    diagnostics::record(Some(&owner), "SYNC_SCRIPT_INDEX", None, None, None);
                    format!("{summary}。已保存到本机，入口未同步，请点「重试同步」。{reason}")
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
                    Event::Notice(if status == "synced" {
                        "入口已同步。".into()
                    } else {
                        format!("入口未同步，可再次重试。{reason}")
                    }),
                )
            }
            Pending::Refresh if status != "synced" => {
                diagnostics::record(
                    self.window.as_ref().map(|w| w.id.as_str()),
                    "SYNC_SCRIPT_INDEX",
                    None,
                    None,
                    None,
                );
                let notice = format!("入口未同步，请点「重试同步」。{reason}");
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
                    format!("本地修改已保存，入口未同步。请点「重试同步」。{reason}")
                } else if saved.is_some() {
                    "动作已保存。".into()
                } else {
                    "动作已删除。".into()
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
                    self.ui(Event::Notice(format!("本次脚本未启动。{reason}")))
                }
            },
            Pending::Run { .. } => Ok(()),
        }
    }
}
