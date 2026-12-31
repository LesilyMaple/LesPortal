use super::{Catalog, Library};
use crate::{catalog::CLIPBOARD_PLUGIN, session::ClipboardReply};
use lesportal_protocol::clipboard::ClipboardRequest;

impl Library {
    pub(super) fn clipboard_settings(
        &mut self,
        catalog: &Catalog,
        hash: &str,
        source: &str,
        generation: u64,
        request: ClipboardRequest,
        reply: ClipboardReply,
    ) -> Result<(), String> {
        let id = CLIPBOARD_PLUGIN;
        let state = &self.state;
        let package = state
            .packages
            .iter()
            .find(|p| {
                p.supports_clipboard_settings() && p.content_hash == hash && p.source == source
            })
            .ok_or("剪贴板插件已变更，请重新打开设置。")?;
        if !state.writable
            || state.activity.closing
            || state.upgrade_pending(id)
            || !state.accepts_runtime(package)
        {
            return Err("剪贴板插件未启用或正在维护，请在可用后重试。".into());
        }
        if let Some(reason) = state.dependency_issue(id) {
            return Err(reason);
        }
        if request.read_only() && reply.is_closed() {
            return Ok(());
        }
        // Only the initial read can start an on-demand session. A preview or a
        // write must never move to the next process after an upgrade or restart.
        let background = state.runtime.background_enabled(package);
        if !self.live.contains_key(id) {
            if generation != 0 || request != ClipboardRequest::Read {
                return Err("剪贴板会话已结束，请刷新设置。".into());
            }
            self.start(catalog, id)?;
        }
        let session = self.live.get(id).ok_or("剪贴板插件尚未启动。")?;
        session.set_background(background);
        session.request_clipboard_settings(generation, request, reply)
    }
}
