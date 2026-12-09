use super::*;
use lesportal_protocol::{SCRIPT_CATALOG, SCRIPT_PLUGIN, SCRIPT_RUN, script_editor::FEATURE};

type Events = async_channel::Sender<Result<Value, String>>;

struct RunTicket {
    nonce: String,
    script: String,
    base: u64,
}

fn consume_ticket(
    pending: &mut Option<RunTicket>,
    nonce: &str,
    script: &str,
    revision: u64,
) -> bool {
    if !pending
        .as_ref()
        .is_some_and(|t| t.accepts(nonce, script, revision))
    {
        return false;
    }
    pending.take();
    true
}

impl RunTicket {
    fn accepts(&self, nonce: &str, script: &str, revision: u64) -> bool {
        self.nonce == nonce
            && self.script == script
            && revision != 0
            && (revision == self.base || Some(revision) == self.base.checked_add(1))
    }
}

pub(super) struct Editor {
    owner: String,
    runtime: String,
    mounted: bool,
    events: Events,
    pending: Option<RunTicket>,
    confirmation: Option<String>,
}

impl Library {
    fn editor_available(&self) -> bool {
        self.state.writable
            && !self.state.activity.closing
            && !self.state.upgrade_blocks(SCRIPT_PLUGIN)
            && !self.state.pending_disables.contains(SCRIPT_PLUGIN)
            && !self.state.pending_uninstalls.contains_key(SCRIPT_PLUGIN)
            && !self.state.runtime.blocked.contains(SCRIPT_PLUGIN)
            && self.state.packages.iter().any(|p| {
                p.manifest.plugin_id == SCRIPT_PLUGIN
                    && p.enabled
                    && p.pending_uninstall.is_none()
                    && p.manifest
                        .required_features
                        .iter()
                        .chain(&p.manifest.optional_features)
                        .any(|f| f == FEATURE)
                    && p.manifest
                        .requested_permissions
                        .iter()
                        .any(|p| p == SCRIPT_CATALOG)
            })
    }

    pub(super) fn open_script_editor(
        &mut self,
        catalog: &Catalog,
        owner: String,
        events: Events,
    ) -> Result<(), String> {
        if Uuid::parse_str(&owner).is_err() || !self.editor_available() {
            return Err("脚本编辑页不可用，请检查插件版本、启用状态和当前操作。".into());
        }
        if let Some(current) = self
            .runtime
            .scripts
            .editor
            .as_ref()
            .map(|e| e.owner.clone())
        {
            self.close_script_editor(&current, Some("已打开新的脚本编辑页。"));
        }
        if !self.live.contains_key(SCRIPT_PLUGIN) {
            self.start(catalog, SCRIPT_PLUGIN)?;
        }
        let runtime = self
            .live
            .get(SCRIPT_PLUGIN)
            .ok_or("脚本插件尚未启动")?
            .snapshot()
            .runtime_id;
        self.runtime.scripts.editor = Some(Editor {
            owner,
            runtime,
            mounted: false,
            events,
            pending: None,
            confirmation: None,
        });
        self.advance_script_editor();
        Ok(())
    }

    pub(super) fn close_script_editor(&mut self, owner: &str, reason: Option<&str>) {
        if !self
            .runtime
            .scripts
            .editor
            .as_ref()
            .is_some_and(|e| e.owner == owner)
        {
            return;
        }
        let old = self.runtime.scripts.editor.take().unwrap();
        if let Some(s) = self.live.get(SCRIPT_PLUGIN)
            && s.snapshot().runtime_id == old.runtime
            && old.mounted
        {
            s.unmount_editor(owner);
        }
        if let Some(token) = old.confirmation
            && self
                .state
                .activity
                .prompt
                .as_ref()
                .is_some_and(|p| p.token == token)
        {
            self.state.activity.prompt = None;
        }
        if let Some(reason) = reason {
            let _ = old.events.try_send(Err(reason.into()));
        }
        old.events.close();
    }

    pub(super) fn advance_script_editor(&mut self) -> bool {
        let Some(editor) = &self.runtime.scripts.editor else {
            return false;
        };
        let owner = editor.owner.clone();
        if editor.events.is_closed() || !self.editor_available() {
            self.close_script_editor(
                &owner,
                Some("脚本插件已停用或正在维护，请在可用后重新进入。"),
            );
            return true;
        }
        let Some(session) = self.live.get(SCRIPT_PLUGIN) else {
            self.close_script_editor(&owner, Some("脚本插件会话已结束，请重新进入。"));
            return true;
        };
        let s = session.snapshot();
        if s.runtime_id != editor.runtime
            || matches!(
                s.phase,
                SessionPhase::Failed(_) | SessionPhase::Exited { .. }
            )
        {
            self.close_script_editor(&owner, Some("脚本插件会话已变更，请重新进入。"));
            return true;
        }
        if !s.ready_for_calls() {
            return false;
        }
        if !session.editor_capable() {
            self.close_script_editor(&owner, Some("此版本未协商脚本编辑页，请升级插件。"));
            return true;
        }
        if editor.mounted {
            return false;
        }
        session.mount_editor(&owner, editor.events.clone());
        self.runtime.scripts.editor.as_mut().unwrap().mounted = true;
        true
    }

    pub(super) fn live_editor(&self, owner: &str) -> bool {
        self.editor_available()
            && self.runtime.scripts.editor.as_ref().is_some_and(|e| {
                e.owner == owner
                    && e.mounted
                    && !e.events.is_closed()
                    && self.live.get(SCRIPT_PLUGIN).is_some_and(|s| {
                        let live = s.snapshot();
                        live.runtime_id == e.runtime && live.ready_for_calls()
                    })
            })
    }
    pub(super) fn editor_feedback(&self, owner: &str, operation: &str, reason: String) {
        if let Some(e) = &self.runtime.scripts.editor
            && e.owner == owner
        {
            let event = match operation {
                "Save" | "Delete" => serde_json::json!({"EditFailed":reason}),
                "Export" | "PreviewImport" | "ApplyImport" | "RetrySync" => {
                    serde_json::json!({"TransferError":{"owner":owner,"message":reason}})
                }
                _ => serde_json::json!({"Notice":reason}),
            };
            let _ = e.events.try_send(Ok(event));
        }
    }
    pub(super) fn editor_action(&mut self, owner: &str, action: Value) {
        if !self.live_editor(owner) {
            return;
        }
        let kind = action
            .as_object()
            .and_then(|o| o.keys().next())
            .cloned()
            .unwrap_or_default();
        if kind != "Stop" && action[&kind]["owner"].as_str() != Some(owner) {
            return;
        }
        if !matches!(
            kind.as_str(),
            "Stop"
                | "Save"
                | "Delete"
                | "PreviewImport"
                | "ApplyImport"
                | "DiscardPreview"
                | "Export"
                | "RetrySync"
        ) {
            return;
        }
        let new_id =
            (kind == "Save" && action["Save"]["id"].is_null()).then(|| Uuid::new_v4().to_string());
        let ticket =
            (kind == "Save" && action["Save"]["run"].as_bool() == Some(true)).then(|| RunTicket {
                nonce: Uuid::new_v4().to_string(),
                script: action["Save"]["id"]
                    .as_str()
                    .or(new_id.as_deref())
                    .unwrap_or_default()
                    .to_owned(),
                base: action["Save"]["revision"].as_u64().unwrap_or(0),
            });
        let body = serde_json::json!({"new_id":new_id,"ticket":ticket.as_ref().map(|t|&t.nonce),"action":action});
        if let Err(e) = self.live[SCRIPT_PLUGIN].editor_action(owner, &body) {
            host_log(format_args!(
                "event=script_editor_failed owner={owner} step=send_action system_code={:?}",
                e.raw_os_error()
            ));
            self.diagnostics.host(SCRIPT_PLUGIN, "SCRIPT_EDITOR_FAILED");
            self.editor_feedback(owner, &kind, e.to_string());
        } else if kind == "Save" {
            self.runtime.scripts.editor.as_mut().unwrap().pending = ticket;
        }
    }

    pub(super) fn check_editor_confirmation(&self, token: &str) -> Result<(), String> {
        if self.runtime.scripts.editor.as_ref().is_some_and(|e| {
            e.confirmation.as_deref() == Some(token) && !self.live_editor(&e.owner)
        }) {
            return Err("脚本编辑页已关闭或执行环境已变化。".into());
        }
        Ok(())
    }
    pub(super) fn finish_editor_confirmation(
        &mut self,
        token: &str,
        result: &Result<PanelReceipt, String>,
    ) {
        let Some(e) = self
            .runtime
            .scripts
            .editor
            .as_mut()
            .filter(|e| e.confirmation.as_deref() == Some(token))
        else {
            return;
        };
        e.confirmation = None;
        if let Err(reason) = result {
            let owner = e.owner.clone();
            host_log(format_args!(
                "event=script_editor_failed owner={owner} step=confirm_script"
            ));
            self.diagnostics
                .host(SCRIPT_PLUGIN, "SCRIPT_EDITOR_RUN_FAILED");
            self.editor_feedback(&owner, "Run", reason.clone());
        }
    }

    pub(super) fn editor_saved_run(
        &mut self,
        catalog: &Catalog,
        runtime: &str,
        owner: &str,
        nonce: &str,
        script: &str,
        revision: u64,
    ) {
        if !self.live_editor(owner) {
            return;
        }
        let editor = self.runtime.scripts.editor.as_mut().unwrap();
        if editor.runtime != runtime
            || !consume_ticket(&mut editor.pending, nonce, script, revision)
        {
            return;
        }
        self.editor_run(catalog, owner, script, revision);
    }
    pub(super) fn editor_run(
        &mut self,
        catalog: &Catalog,
        owner: &str,
        script: &str,
        revision: u64,
    ) {
        if !self.live_editor(owner) {
            return;
        }
        let target = TargetId {
            plugin: SCRIPT_PLUGIN.into(),
            action: SCRIPT_RUN.into(),
            config: Some(script.into()),
        };
        let input = serde_json::json!({"scriptId":script,"revision":revision});
        match self.request_target(catalog, target, input, false, Default::default()) {
            Ok(PanelReceipt::Confirmation(token)) => {
                self.runtime.scripts.editor.as_mut().unwrap().confirmation = Some(token);
            }
            Ok(PanelReceipt::Submitted(_)) => {}
            Ok(PanelReceipt::ScriptSettings) => {
                self.editor_feedback(owner, "Run", "无法运行所选脚本。".into())
            }
            Err(e) => {
                host_log(format_args!(
                    "event=script_editor_failed owner={owner} step=request_run"
                ));
                self.diagnostics
                    .host(SCRIPT_PLUGIN, "SCRIPT_EDITOR_RUN_FAILED");
                self.editor_feedback(owner, "Run", e);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saved_run_consumes_only_the_matching_receipt_once() {
        let mut pending = Some(RunTicket {
            nonce: "nonce".into(),
            script: "item".into(),
            base: 9,
        });
        assert!(!consume_ticket(&mut pending, "other", "item", 10));
        assert!(!consume_ticket(&mut pending, "nonce", "other", 10));
        assert!(!consume_ticket(&mut pending, "nonce", "item", 15));
        assert!(consume_ticket(&mut pending, "nonce", "item", 10));
        assert!(!consume_ticket(&mut pending, "nonce", "item", 10));
        let mut fresh = Some(RunTicket {
            nonce: "ticket".into(),
            script: "reserved-new-id".into(),
            base: 0,
        });
        assert!(!consume_ticket(
            &mut fresh,
            "ticket",
            "already-in-library",
            1
        ));
        assert!(!consume_ticket(&mut fresh, "ticket", "reserved-new-id", 0));
        assert!(consume_ticket(&mut fresh, "ticket", "reserved-new-id", 1));
    }
}
