mod app_chord;
pub mod clipboard;
mod json;
mod manifest;
pub mod package;
#[cfg(windows)]
pub mod pipe;
mod schema;
pub mod script_editor;

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use app_chord::AppChord;
pub use manifest::{
    ActionDefinition, ActionEntrypoint, Capability, Dependency, ForegroundChord, ForegroundMode,
    ForegroundWindow, Manifest, PluginSetting, Publisher, WindowDefinition, github_repository,
};
pub use schema::Schema;

pub const HOST_API: &str = "0.1.0";
pub const SCRIPT_CATALOG: &str = "scriptActions.catalog";
pub const SCRIPT_CHORD: &str = "scriptActions.foregroundChord.v1";
pub const SCRIPT_SYSTEM_KEYS: &str = "scriptActions.systemKeys.v1";
pub const SCRIPT_ICONS: &str = "scriptActions.icons.v1";
pub const SCRIPT_ICON_STYLE: &str = "scriptActions.iconStyle.v1";
pub const SCRIPT_PLUGIN: &str = "org.lesportal.script-actions";
pub const SCRIPT_RUN: &str = "script-actions.run";
pub const SCRIPT_MANAGE: &str = "script-actions.manage";
pub const MAX_SCRIPT_ITEMS: usize = 1024;
pub const FOREGROUND_HANDOFF: &str = "windows.foregroundHandoff";
pub const FOREGROUND_CHORD: &str = "input.foregroundChord";
pub const FOREGROUND_TOPMOST: &str = "windows.foregroundTopmost";
pub const PALETTE_TEXT_INPUT: &str = "palette.textInput";
pub const AI_CAPABILITY: &str = "ai.chat";
pub const AI_STREAM: &str = "ai.chat.stream";
pub const TRANSLATION_PLUGIN: &str = "org.lesportal.translation";
pub const TRANSLATION_SOURCES: &str = "translation.sources.v1";
pub const TRANSLATION_UAPI: &str = "translation.sources.uapi.v1";
// The Host must understand all three opt-in sources before the plugin can use them.
pub const TRANSLATION_EXTRA: &str = "translation.sources.extra.v1";
// Require a Host that can edit the public plugin's separate preference file.
pub const TRANSLATION_PUBLIC: &str = "translation.sources.public.v1";
pub const FEATURES: &[&str] = &[
    TRANSLATION_SOURCES,
    TRANSLATION_UAPI,
    TRANSLATION_EXTRA,
    TRANSLATION_PUBLIC,
    SCRIPT_CATALOG,
    SCRIPT_CHORD,
    SCRIPT_SYSTEM_KEYS,
    SCRIPT_ICONS,
    SCRIPT_ICON_STYLE,
    script_editor::FEATURE,
    AI_CAPABILITY,
    AI_STREAM,
    "actions.invoke",
    "windows.open",
    FOREGROUND_HANDOFF,
    FOREGROUND_CHORD,
    FOREGROUND_TOPMOST,
    PALETTE_TEXT_INPUT,
    "upgrade.prepare",
    "runtime.control",
    "runtime.backgroundSettings",
    "actions.cancel",
    "desktop.interaction",
    "clipboard.paste",
    clipboard::FEATURE,
    clipboard::PRIVACY_FEATURE,
    clipboard::SELECTION_GUARD,
    "storage.privateHistory",
    "publicAction.invoke",
    "settings.secret.read",
    "capability.query",
    "diagnostics.events",
];
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;
pub const MAX_MANIFEST_BYTES: usize = 256 * 1024;

pub fn parse_json(bytes: &[u8]) -> io::Result<Value> {
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(invalid("JSON 超过 1 MiB"));
    }
    json::parse(bytes)
}

pub(crate) fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Frame {
    pub protocol_major: u16,
    pub protocol_minor: u16,
    pub plugin_id: String,
    pub runtime_id: String,
    pub generation: u64,
    pub message: Message,
}

impl Frame {
    pub fn new(plugin_id: &str, runtime_id: &str, generation: u64, message: Message) -> Self {
        Self {
            protocol_major: 1,
            protocol_minor: 0,
            plugin_id: plugin_id.into(),
            runtime_id: runtime_id.into(),
            generation,
            message,
        }
    }

    pub fn validate_session(
        &self,
        plugin_id: &str,
        runtime_id: &str,
        generation: u64,
    ) -> io::Result<()> {
        if (self.protocol_major, self.protocol_minor) != (1, 0) {
            return Err(invalid("VERSION_INCOMPATIBLE：会话协议版本不匹配"));
        }
        if self.plugin_id != plugin_id
            || self.runtime_id != runtime_id
            || self.generation != generation
        {
            return Err(invalid("PROTOCOL_INVALID：消息与当前插件运行代不符"));
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AiMessage {
    pub role: String,
    pub content: String,
}

impl std::fmt::Debug for AiMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AiMessage { .. }")
    }
}

pub fn valid_ai_messages(messages: &[AiMessage]) -> bool {
    (1..=128).contains(&messages.len())
        && messages.iter().all(|m| {
            matches!(m.role.as_str(), "system" | "user" | "assistant") && !m.content.is_empty()
        })
        && messages.iter().map(|m| m.content.len()).sum::<usize>() <= 256 * 1024
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScriptCatalogItem {
    pub script_id: String,
    pub name: String,
    pub revision: u64,
    /// Presentation hint only. Never part of the arguments for a saved run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chord: Option<AppChord>,
}

pub fn is_script_source_icon(id: &str) -> bool {
    matches!(
        id,
        "square-terminal" | "file-terminal" | "app-window" | "keyboard"
    )
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "method", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum Message {
    #[serde(rename = "scriptActions.icons.data")]
    ScriptIconData { part: script_editor::Part },
    #[serde(rename = "scriptActions.icons.next")]
    ScriptIconNext,
    #[serde(rename = "scriptActions.editor.mount")]
    ScriptEditorMount { owner: String, open: bool },
    #[serde(rename = "scriptActions.editor.data")]
    ScriptEditorData {
        owner: String,
        part: script_editor::Part,
    },
    #[serde(rename = "scriptActions.editor.next")]
    ScriptEditorNext { owner: String },
    #[serde(rename = "scriptActions.editor.unavailable")]
    ScriptEditorUnavailable { owner: String, reason: String },
    #[serde(rename = "scriptActions.editor.savedRun")]
    ScriptEditorSavedRun {
        owner: String,
        ticket: String,
        script_id: String,
        revision: u64,
    },
    #[serde(rename = "scriptActions.catalog.sync")]
    ScriptCatalogSync {
        request_id: String,
        items: Vec<ScriptCatalogItem>,
    },
    #[serde(rename = "scriptActions.run.request")]
    ScriptRunRequest {
        request_id: String,
        management_execution_id: String,
        script_id: String,
        revision: u64,
    },
    #[serde(rename = "scriptActions.host.result")]
    ScriptHostResult {
        request_id: String,
        status: String,
        execution_id: Option<String>,
        error: Option<String>,
    },
    #[serde(rename = "ai.chat.start")]
    AiChatStart {
        request_id: String,
        parent: Option<String>,
        messages: Vec<AiMessage>,
        stream: bool,
    },
    #[serde(rename = "ai.chat.delta")]
    AiChatDelta { request_id: String, text: String },
    #[serde(rename = "ai.chat.result")]
    AiChatResult {
        request_id: String,
        child: Option<String>,
        output: Option<Value>,
        error: Option<String>,
    },
    #[serde(rename = "ai.chat.cancel")]
    AiChatCancel { request_id: String },
    #[serde(rename = "diagnostics.event")]
    Diagnostic {
        level: String,
        code: String,
        execution_id: Option<String>,
    },
    #[serde(rename = "capability.query")]
    QueryCapability {
        request_id: String,
        capability_id: String,
    },
    #[serde(rename = "capability.providers")]
    CapabilityProviders {
        request_id: String,
        providers: Vec<(String, String, String)>,
    },
    #[serde(rename = "settings.secret.read")]
    ReadSecret { request_id: String, key: String },
    #[serde(rename = "settings.secret.result")]
    SecretRead {
        request_id: String,
        value: Option<Value>,
    },
    #[serde(rename = "session.hello")]
    Hello {
        host_api: String,
        features: Vec<String>,
    },
    #[serde(rename = "registry.prepare")]
    Register {
        version: String,
        actions: Vec<ActionDefinition>,
        features: Vec<String>,
    },
    #[serde(rename = "upgrade.prepare")]
    PrepareUpgrade { from_schema: u32, to_schema: u32 },
    #[serde(rename = "upgrade.prepared")]
    UpgradePrepared { data_schema_version: u32 },
    #[serde(rename = "upgrade.activate")]
    ActivateUpgrade,
    #[serde(rename = "upgrade.rejected")]
    UpgradeRejected { code: String },
    #[serde(rename = "action.invoke")]
    Invoke {
        execution_id: String,
        action_id: String,
        parameters: Value,
    },
    #[serde(rename = "windows.foreground.invoke")]
    ForegroundInvoke {
        execution_id: String,
        action_id: String,
        parameters: Value,
    },
    #[serde(rename = "windows.foreground.ready")]
    ForegroundReady {
        execution_id: String,
        window_id: String,
        hwnd: u64,
    },
    #[serde(rename = "windows.foreground.proceed")]
    ForegroundProceed {
        execution_id: String,
        expected_foreground: u64,
    },
    #[serde(rename = "windows.foreground.attempted")]
    ForegroundAttempted {
        execution_id: String,
        activated: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        system_code: Option<u32>,
    },
    #[serde(rename = "windows.foreground.result")]
    ForegroundResult {
        execution_id: String,
        status: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        system_code: Option<u32>,
    },
    #[serde(rename = "action.accepted")]
    Accepted { execution_id: String },
    #[serde(rename = "desktop.interaction.begin")]
    BeginInteraction { execution_id: String },
    #[serde(rename = "desktop.interaction.ready")]
    InteractionReady {
        execution_id: String,
        error: Option<String>,
    },
    #[serde(rename = "desktop.interaction.end")]
    EndInteraction { execution_id: String },
    #[serde(rename = "input.foregroundChord.request")]
    ForegroundChordRequest { execution_id: String },
    #[serde(rename = "input.foregroundChord.result")]
    ForegroundChordResult {
        execution_id: String,
        status: String,
        step: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        system_code: Option<u32>,
    },
    #[serde(rename = "windows.foregroundTopmost.request")]
    ForegroundTopmostRequest { execution_id: String },
    #[serde(rename = "windows.foregroundTopmost.result")]
    ForegroundTopmostResult {
        execution_id: String,
        status: String,
        step: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        system_code: Option<u32>,
    },
    #[serde(rename = "clipboard.selection.begin")]
    ClipboardSelectionBegin {
        request_id: u64,
        source_pid: u32,
        baseline: u32,
    },
    #[serde(rename = "clipboard.selection.ready")]
    ClipboardSelectionReady { request_id: u64 },
    #[serde(rename = "clipboard.selection.end")]
    ClipboardSelectionEnd {
        request_id: u64,
        temporary: u32,
        restored: u32,
    },
    #[serde(rename = "clipboard.settings.request")]
    ClipboardSettingsRequest {
        request_id: u64,
        request: clipboard::ClipboardRequest,
    },
    #[serde(rename = "clipboard.settings.result")]
    ClipboardSettingsResult {
        request_id: u64,
        result: Result<clipboard::ClipboardSettings, String>,
    },
    #[serde(rename = "clipboard.paste.request")]
    ClipboardPasteRequest {
        execution_id: String,
        sequence: u32,
        panel_window: u64,
    },
    #[serde(rename = "clipboard.paste.result")]
    ClipboardPasteResult {
        execution_id: String,
        status: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        system_code: Option<u32>,
    },
    #[serde(rename = "action.cancel")]
    Cancel { execution_id: String },
    #[serde(rename = "action.cancelled")]
    Cancelled { execution_id: String },
    #[serde(rename = "runtime.backgroundSettings.open")]
    OpenBackgroundSettings { execution_id: String },
    #[serde(rename = "runtime.ping")]
    Ping { sequence: u64 },
    #[serde(rename = "runtime.pong")]
    Pong { sequence: u64 },
    #[serde(rename = "background.set")]
    SetBackground { enabled: bool },
    #[serde(rename = "background.state")]
    BackgroundState { enabled: bool },
    #[serde(rename = "publicAction.invoke")]
    PublicInvoke {
        request_id: String,
        parent: String,
        plugin: String,
        action: String,
        input: Value,
    },
    #[serde(rename = "publicAction.result")]
    PublicResult {
        request_id: String,
        parent: String,
        child: Option<String>,
        output: Option<Value>,
        error: Option<String>,
    },
    #[serde(rename = "action.result")]
    Result { execution_id: String, output: Value },
    #[serde(rename = "action.error")]
    Error {
        execution_id: String,
        namespace: String,
        code: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    #[serde(rename = "runtime.stop")]
    Stop,
}

pub fn read_frame(reader: &mut impl Read) -> io::Result<Frame> {
    let mut header = [0_u8; 4];
    reader.read_exact(&mut header)?;
    let size = u32::from_le_bytes(header) as usize;
    if !(1..=MAX_FRAME_BYTES).contains(&size) {
        return Err(invalid("PROTOCOL_INVALID：帧长度越界"));
    }
    let mut bytes = vec![0; size];
    reader.read_exact(&mut bytes)?;
    let value = json::parse(&bytes).map_err(|_| invalid("PROTOCOL_INVALID：非法 JSON 帧"))?;
    serde_json::from_value(value).map_err(|_| invalid("PROTOCOL_INVALID：消息结构无效"))
}

pub fn write_frame(writer: &mut impl Write, frame: &Frame) -> io::Result<()> {
    let bytes = serde_json::to_vec(frame).map_err(io::Error::other)?;
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(invalid("PROTOCOL_INVALID：发送帧超过容量上限"));
    }
    writer.write_all(&(bytes.len() as u32).to_le_bytes())?;
    writer.write_all(&bytes)?;
    writer.flush()
}
