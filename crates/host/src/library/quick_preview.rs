//! The dedicated Space gesture is available only to the catalog-verified plugin.
//! Shell paths belong to this invocation, never to a saved shortcut or a result.
use super::{
    Catalog, Execution, ExecutionState, Library, LibraryState, PanelContext, PanelReceipt, TargetId,
};
use crate::desktop::file_preview::Request;
use lesportal_protocol::ActionEntrypoint;
use std::path::Path;

pub(crate) const PLUGIN: &str = "org.lesportal.quick-preview";

fn target() -> TargetId {
    TargetId {
        plugin: PLUGIN.into(),
        action: "preview.file".into(),
        config: None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Filters {
    explorer: bool,
    desktop: bool,
    images: bool,
    audio: bool,
    video: bool,
    archives: bool,
    pdf: bool,
    office: bool,
    text: bool,
    markdown: bool,
    close_on_blur: bool,
    auto_size: bool,
    keep_size: bool,
}

impl Filters {
    pub(crate) fn location_enabled(&self, desktop: bool) -> bool {
        if desktop { self.desktop } else { self.explorer }
    }
    pub(crate) fn allows(&self, desktop: bool, path: &Path) -> bool {
        if !self.location_enabled(desktop) {
            return false;
        }
        let Some(ext) = path.extension().and_then(|v| v.to_str()) else {
            return false;
        };
        match ext.to_ascii_lowercase().as_str() {
            "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp" | "ico" | "svg" => self.images,
            "mp3" | "wav" => self.audio,
            "mp4" | "mov" => self.video,
            "zip" | "7z" | "rar" => self.archives,
            "pdf" => self.pdf,
            "docx" | "docm" | "dotx" | "dotm" | "xls" | "xlsx" | "xlsm" | "xltx" | "xltm"
            | "ppt" | "pptx" | "pptm" | "potx" | "potm" | "ppsx" | "ppsm" => {
                self.office
                    && !path
                        .file_name()
                        .is_some_and(|name| name.as_encoded_bytes().starts_with(b"~$"))
            }
            "md" | "markdown" => self.markdown,
            "txt" | "log" | "ini" | "cfg" | "conf" | "rs" | "py" | "js" | "ts" | "tsx" | "jsx"
            | "cpp" | "c" | "h" | "hpp" | "cs" | "go" | "java" | "css" | "html" | "htm"
            | "json" | "jsonc" | "xml" | "yaml" | "yml" | "toml" | "sql" | "ps1" | "bat"
            | "cmd" | "sh" | "lua" | "vue" => self.text,
            _ => false,
        }
    }
}

pub(crate) fn enabled(state: &LibraryState) -> Option<Filters> {
    if !state.official.installed.contains(PLUGIN)
        || state.upgrade_blocks(PLUGIN)
        || state.pending_disables.contains(PLUGIN)
    {
        return None;
    }
    let target = target();
    let (pkg, action, _) = state.resolve_target(&target).ok()?;
    if !state.action_entrypoint_enabled(&target, action, ActionEntrypoint::Shortcut)
        || action.risk != "readOnly"
        || action.contract_version != "1.0.0"
    {
        return None;
    }
    let option = |key| {
        pkg.settings
            .get(key)
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    };
    let filters = Filters {
        explorer: option("explorer"),
        desktop: option("desktop"),
        images: option("images"),
        audio: option("audio"),
        video: option("video"),
        archives: option("archives"),
        pdf: option("pdf"),
        office: option("office"),
        text: option("text"),
        markdown: option("markdown"),
        close_on_blur: option("close-on-blur"),
        auto_size: option("auto-size"),
        keep_size: option("keep-size"),
    };
    ((filters.explorer || filters.desktop)
        && (filters.images
            || filters.audio
            || filters.video
            || filters.archives
            || filters.pdf
            || filters.office
            || filters.text
            || filters.markdown))
        .then_some(filters)
}

impl Library {
    pub(super) fn quick_preview(&mut self, c: &Catalog, request: Request) -> Result<(), String> {
        let Some(filters) = enabled(&self.state) else {
            crate::platform_log::record("preview_disabled", None, None);
            return Ok(());
        };
        if !request.is_current() || request.neighbors.get(request.index) != Some(&request.path) {
            crate::platform_log::record("preview_origin_changed", None, None);
            return Ok(());
        }
        let input = serde_json::json!({
            "files":request.neighbors, "index":request.index, "hwnd":request.hwnd(),
            "closeOnBlur":filters.close_on_blur, "autoSize":filters.auto_size, "keepSize":filters.keep_size,
        });
        if let PanelReceipt::Submitted(id) = self
            .prepare_target(
                c,
                target(),
                None,
                Some(input),
                PanelContext::default(),
                ActionEntrypoint::Shortcut,
            )
            .inspect_err(|_| crate::platform_log::record("preview_dispatch_failed", None, None))?
        {
            self.preview = Some((id, request));
        } else {
            crate::platform_log::record("preview_not_submitted", None, None);
        }
        Ok(())
    }
}

pub(super) fn observe(pending: &mut Option<(String, Request)>, executions: &[Execution]) {
    let Some((id, request)) = pending else { return };
    let Some(done) = executions.iter().find(|e| e.id == *id && !e.state.active()) else {
        return;
    };
    if let ExecutionState::Succeeded(output) = &done.state
        && let Some(index) = output["index"].as_u64()
        && (index as usize) < request.neighbors.len()
    {
        request.restore_selection(index as usize);
    }
    *pending = None;
}
