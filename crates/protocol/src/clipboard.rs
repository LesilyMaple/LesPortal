//! Private control channel for the clipboard plugin. No history payloads or
//! clipboard writes are available through the management session.
use serde::{Deserialize, Serialize};

pub const FEATURE: &str = "clipboard.settings.v1";
pub const PRIVACY_FEATURE: &str = "clipboard.settings.v2";
pub const SELECTION_GUARD: &str = "clipboard.selectionGuard.v1";
pub const MAX_EXCLUDED: usize = 128;

/// The v1 channel must already be available. The peer list is Hello on
/// the plugin side and Register on the host side.
pub fn privacy_negotiated(manifest: &crate::Manifest, peer: &[String]) -> bool {
    manifest
        .optional_features
        .iter()
        .any(|f| f == PRIVACY_FEATURE)
        && peer.iter().any(|f| f == PRIVACY_FEATURE)
}

pub fn selection_negotiated(manifest: &crate::Manifest, peer: &[String]) -> bool {
    manifest
        .optional_features
        .iter()
        .any(|f| f == SELECTION_GUARD)
        && peer.iter().any(|f| f == SELECTION_GUARD)
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExcludedApp {
    pub process: String,
    pub enabled: bool,
}

impl std::fmt::Debug for ExcludedApp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ExcludedApp { .. }")
    }
}

/// Only executable file names are accepted, never a path or command line.
/// Dotted names must include the final extension to avoid accepting e.g. a DLL.
pub fn normalize_process(input: &str) -> Option<String> {
    if input.contains(['/', '\\']) || input.chars().any(char::is_control) {
        return None;
    }
    let mut name = input.trim().to_lowercase();
    if !name.contains('.') {
        name.push_str(".exe");
    }
    let stem = name.strip_suffix(".exe")?;
    if stem.is_empty() || stem.ends_with([' ', '.']) || name.encode_utf16().count() > 255 {
        return None;
    }
    crate::package::entry_path(&name).ok()?;
    Some(name)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClipboardPrivacy {
    pub plain_text: bool,
    pub images: bool,
    pub files: bool,
    pub password_managers: bool,
    pub skip_unknown: bool,
    pub excluded: Vec<ExcludedApp>,
}

impl Default for ClipboardPrivacy {
    fn default() -> Self {
        Self {
            plain_text: false,
            images: true,
            files: true,
            password_managers: true,
            skip_unknown: false,
            excluded: Vec::new(),
        }
    }
}

impl ClipboardPrivacy {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.excluded.len() > MAX_EXCLUDED {
            return Err("排除应用最多可设置 128 个");
        }
        let mut seen = std::collections::BTreeSet::new();
        for app in &self.excluded {
            if normalize_process(&app.process).as_deref() != Some(app.process.as_str()) {
                return Err("排除应用须使用规范的 exe 文件名");
            }
            if !seen.insert(&app.process) {
                return Err("排除应用中有重复的程序名");
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum ClipboardRequest {
    Read,
    Pause(bool),
    AutoPaste(bool),
    Privacy(ClipboardPrivacy),
    Preview(CleanScope),
    Clean(CleanScope, u64),
}

impl ClipboardRequest {
    /// Closing a page can discard a read, but not a change the user already submitted.
    pub fn read_only(&self) -> bool {
        matches!(self, Self::Read | Self::Preview(_))
    }

    pub fn validate(&self, privacy: bool) -> Result<(), &'static str> {
        match self {
            Self::Privacy(_) if !privacy => Err("当前会话不支持剪贴板隐私设置，请更新主程序和插件"),
            Self::Privacy(value) => value.validate(),
            _ => Ok(()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CleanScope {
    Normal,
    Days30,
    Days90,
    All,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Stats {
    pub count: usize,
    pub images: usize,
    pub image_bytes: u64,
    pub bytes: u64,
    pub disk_bytes: u64,
    pub pending: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClipboardSettings {
    pub authorized: bool,
    pub listening: bool,
    pub paused: bool,
    pub auto_paste: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub privacy: Option<ClipboardPrivacy>,
    pub stats: Stats,
    pub preview: Option<Stats>,
    pub revision: u64,
}
