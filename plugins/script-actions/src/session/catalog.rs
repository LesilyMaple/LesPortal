use super::*;
use crate::model::Script;
use uuid::Uuid;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, GetForegroundWindow, GetWindowThreadProcessId,
};

pub(super) enum Pending {
    Refresh,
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
        self.pending.insert(request_id, pending);
        Ok(())
    }

    fn edit_owner(&self) -> Option<String> {
        self.window
            .as_ref()
            .filter(|w| w.ready)
            .map(|w| w.id.clone())
    }

    pub(super) fn editing(&self) -> bool {
        self.pending
            .values()
            .any(|p| matches!(p, Pending::Edit { .. }))
    }

    pub(super) fn save(
        &mut self,
        id: Option<String>,
        revision: u64,
        script: Script,
        run: bool,
    ) -> io::Result<()> {
        let Some(owner) = self.edit_owner() else {
            return Ok(());
        };
        if self.editing() {
            return self.ui(Event::EditFailed(
                "正在同步上一项修改，请稍候再保存。".into(),
            ));
        }
        let Some(store) = self.store.as_mut().ok() else {
            return self.ui(Event::EditFailed("无法读取脚本库。".into()));
        };
        match store.save(id, revision, script) {
            Ok(saved) => self.sync_catalog(Pending::Edit {
                owner,
                saved: Some(saved),
                run,
            }),
            Err(e) => {
                diagnostics::record(Some(&owner), "SAVE_SCRIPT", e.raw_os_error(), None, None);
                self.ui(Event::EditFailed(format!("保存失败。{e}")))
            }
        }
    }

    pub(super) fn delete(&mut self, id: &str, revision: u64) -> io::Result<()> {
        let Some(owner) = self.edit_owner() else {
            return Ok(());
        };
        if self.editing() {
            return self.ui(Event::EditFailed(
                "正在同步上一项修改，请稍候再删除。".into(),
            ));
        }
        let Some(store) = self.store.as_mut().ok() else {
            return self.ui(Event::EditFailed("无法读取脚本库。".into()));
        };
        match store.delete(id, revision) {
            Ok(()) => {
                self.previews.retain(|p| p.script_id != id);
                self.sync_catalog(Pending::Edit {
                    owner,
                    saved: None,
                    run: false,
                })
            }
            Err(e) => {
                diagnostics::record(Some(&owner), "DELETE_SCRIPT", e.raw_os_error(), None, None);
                self.ui(Event::EditFailed(format!("删除失败。{e}")))
            }
        }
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
        match pending {
            Pending::Refresh if status != "synced" => {
                diagnostics::record(
                    self.window.as_ref().map(|w| w.id.as_str()),
                    "SYNC_SCRIPT_INDEX",
                    None,
                    None,
                    None,
                );
                self.ui(Event::Notice(format!(
                    "入口未同步。请重新打开管理窗口重试。{reason}"
                )))
            }
            Pending::Refresh => Ok(()),
            Pending::Edit { owner, saved, run } => {
                let synced = status == "synced";
                if !synced {
                    diagnostics::record(Some(&owner), "SYNC_SCRIPT_INDEX", None, None, None);
                }
                if !self.manager(&owner) {
                    return Ok(());
                }
                let store = self
                    .store
                    .as_ref()
                    .map_err(|_| io::Error::other("无法读取脚本库"))?;
                let notice = if !synced {
                    format!("本地修改已保存，入口未同步。请重新打开管理窗口重试。{reason}")
                } else if saved.is_some() {
                    "动作已保存。".into()
                } else {
                    "动作已删除。".into()
                };
                self.ui(Event::Library {
                    entries: store.entries(),
                    profiles: store.profiles(),
                    selected: saved.as_ref().map(|s| s.0.clone()),
                    notice,
                })?;
                if synced
                    && run
                    && let Some((script_id, revision)) = saved
                {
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
            Pending::Run { owner } if self.manager(&owner) => match status {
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
