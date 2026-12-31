use std::collections::{BTreeMap, BTreeSet};
use std::io;

use semver::Version;
use serde::de::Error as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{FEATURES, FOREGROUND_HANDOFF, HOST_API, MAX_MANIFEST_BYTES, Schema, invalid, json};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ForegroundMode {
    Normal,
    Capture,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub enum ForegroundChord {
    #[serde(rename = "Ctrl+Home")]
    CtrlHome,
    #[serde(rename = "Ctrl+End")]
    CtrlEnd,
    #[serde(rename = "Ctrl+Shift+Tab")]
    CtrlShiftTab,
    #[serde(rename = "Ctrl+Tab")]
    CtrlTab,
    #[serde(rename = "Ctrl+R")]
    CtrlR,
    #[serde(rename = "Ctrl+Shift+T")]
    CtrlShiftT,
    #[serde(rename = "Ctrl+T")]
    CtrlT,
    #[serde(rename = "Ctrl+W")]
    CtrlW,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ForegroundWindow {
    pub window_id: String,
    pub mode: ForegroundMode,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PaletteTextInput {
    field: String,
    #[serde(rename = "match")]
    rule: PaletteTextMatch,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
enum PaletteTextMatch {
    NonEmptyText,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct Extensions {
    #[serde(
        rename = "windows.foregroundHandoff",
        skip_serializing_if = "Option::is_none"
    )]
    foreground: Option<BTreeMap<String, ForegroundWindow>>,
    #[serde(
        rename = "input.foregroundChord",
        skip_serializing_if = "Option::is_none"
    )]
    chords: Option<BTreeMap<String, ForegroundChord>>,
    #[serde(
        rename = "windows.foregroundTopmost",
        skip_serializing_if = "Option::is_none"
    )]
    topmost: Option<Vec<String>>,
    #[serde(rename = "palette.textInput", skip_serializing_if = "Option::is_none")]
    palette_text: Option<BTreeMap<String, PaletteTextInput>>,
    #[serde(flatten)]
    other: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Publisher {
    pub name: String,
    pub url: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ActionEntrypoint {
    Palette,
    Wheel,
    Shortcut,
}

impl ActionEntrypoint {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Palette => "palette",
            Self::Wheel => "wheel",
            Self::Shortcut => "shortcut",
        }
    }
}

fn deserialize_entrypoints<'de, D>(
    deserializer: D,
) -> Result<Option<BTreeSet<ActionEntrypoint>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let items = Vec::<ActionEntrypoint>::deserialize(deserializer)
        .map_err(|err| D::Error::custom(format!("supportedEntrypoints: {err}")))?;
    let mut entries = BTreeSet::new();
    for item in items {
        if !entries.insert(item) {
            return Err(D::Error::custom(format!(
                "supportedEntrypoints 包含重复值 {}",
                item.as_str()
            )));
        }
    }
    Ok(Some(entries))
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionDefinition {
    pub action_id: String,
    pub contract_version: String,
    pub title_key: String,
    pub visibility: String,
    #[serde(
        default,
        deserialize_with = "deserialize_entrypoints",
        skip_serializing_if = "Option::is_none"
    )]
    pub supported_entrypoints: Option<BTreeSet<ActionEntrypoint>>,
    pub input: Schema,
    pub output: Schema,
    #[serde(default = "empty_object")]
    pub defaults: Value,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub context_inputs: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feedback: Option<String>,
    pub risk: String,
    pub concurrency: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_concurrency: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_parallel: Option<u32>,
    pub cancellation: String,
    pub retry_safety: String,
}

fn empty_object() -> Value {
    Value::Object(Default::default())
}

impl ActionDefinition {
    pub fn supports_entrypoint(&self, entry: ActionEntrypoint) -> bool {
        self.supported_entrypoints
            .as_ref()
            .is_none_or(|entries| entries.contains(&entry))
    }

    pub fn permits_concurrency(&self, policy: &str) -> bool {
        (self.concurrency == policy || self.allowed_concurrency.iter().any(|item| item == policy))
            && match policy {
                "parallel" => self.max_parallel.is_some_and(|n| (2..=32).contains(&n)),
                "safeReplace" => self.cancellation == "cooperative",
                "queue" | "rejectDuplicate" => true,
                _ => false,
            }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimePolicy {
    #[serde(default = "on_demand")]
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_seconds: Option<u64>,
}

fn on_demand() -> String {
    "onDemand".into()
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WindowDefinition {
    pub window_id: String,
    pub title_key: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FormatVersion {
    major: u16,
    minor: u16,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WireRange {
    major: u16,
    min_minor: u16,
    max_minor: u16,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApiRange {
    pub min_inclusive: String,
    pub max_exclusive: String,
}

impl ApiRange {
    fn contains(&self, version: &Version, field: &str) -> io::Result<bool> {
        let min = semver_at(&self.min_inclusive, &format!("{field}/minInclusive"))?;
        let max = semver_at(&self.max_exclusive, &format!("{field}/maxExclusive"))?;
        if !min.cmp_precedence(&max).is_lt() {
            return Err(at(field, "上下界顺序无效"));
        }
        Ok(version.pre.is_empty()
            && !version.cmp_precedence(&min).is_lt()
            && version.cmp_precedence(&max).is_lt())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Target {
    os: String,
    arch: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Dependency {
    pub dependency_id: String,
    pub kind: String,
    pub target_id: String,
    pub version_range: ApiRange,
    pub required: bool,
    #[serde(default)]
    pub affected_action_ids: Vec<String>,
    #[serde(default)]
    pub required_features: Vec<String>,
}

impl Dependency {
    pub fn accepts(&self, version: &str) -> bool {
        Version::parse(version).is_ok_and(|v| {
            self.version_range
                .contains(&v, "/dependencies/versionRange")
                .unwrap_or(false)
        })
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Capability {
    pub capability_id: String,
    pub version: String,
    pub action_id: String,
    #[serde(default)]
    pub features: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluginSetting {
    pub key: String,
    pub title: String,
    pub schema: Schema,
    pub default: Option<Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    manifest_version: FormatVersion,
    pub plugin_id: String,
    pub name: String,
    pub version: String,
    pub publisher: Publisher,
    #[serde(default)]
    pub description: String,
    pub license: String,
    pub entrypoint: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub package_files: Vec<crate::package::PackageFile>,
    target: Target,
    host_api: ApiRange,
    wire_protocol: WireRange,
    pub required_features: Vec<String>,
    pub optional_features: Vec<String>,
    pub roles: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<RuntimePolicy>,
    pub actions: Vec<ActionDefinition>,
    #[serde(default)]
    pub windows: Vec<WindowDefinition>,
    pub dependencies: Vec<Dependency>,
    #[serde(default)]
    pub capabilities: Vec<Capability>,
    #[serde(default)]
    pub settings: Vec<PluginSetting>,
    pub requested_permissions: Vec<String>,
    data_schema_version: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    data_migrations_from: Vec<u32>,
    #[serde(default)]
    resources: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default)]
    extensions: Extensions,
}

fn at(field: &str, reason: &str) -> io::Error {
    invalid(format!("MANIFEST_INVALID {field}：{reason}"))
}

fn semver_at(text: &str, field: &str) -> io::Result<Version> {
    Version::parse(text).map_err(|_| at(field, "需要完整 SemVer 版本"))
}

/// Parse a public GitHub repository URL into the two path segments used by the
/// Releases API. Keep the original URL in the manifest for serialization.
pub fn github_repository(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let (host, path) = rest.split_once('/')?;
    if !scheme.eq_ignore_ascii_case("https") || !host.eq_ignore_ascii_case("github.com") {
        return None;
    }
    let path = path.strip_suffix('/').unwrap_or(path);
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, repo) = path.split_once('/')?;
    if !(1..=39).contains(&owner.len())
        || owner.starts_with('-')
        || owner.ends_with('-')
        || owner.contains("--")
        || !owner
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        || repo.len() > 100
        || repo.trim_matches('.').is_empty()
        || repo.ends_with(".git")
        || !repo
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
    {
        return None;
    }
    Some(path.to_owned())
}

fn valid_id(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 128
        && text.split('.').all(|part| {
            !part.is_empty()
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        })
}

fn text_field(text: &str, field: &str) -> io::Result<()> {
    if text.trim().is_empty() || text.len() > 4096 {
        return Err(at(field, "文本为空或超过 4096 字节"));
    }
    Ok(())
}

fn distinct(list: &[String], field: &str) -> io::Result<()> {
    let mut unique = BTreeSet::new();
    for item in list {
        text_field(item, field)?;
        if !unique.insert(item) {
            return Err(at(field, "包含重复值"));
        }
    }
    Ok(())
}

impl Manifest {
    /// Repository suggested by the author. A local override belongs to the Host.
    pub fn update_source(&self) -> Option<&str> {
        self.extensions
            .other
            .get("lesportal.updateSource")?
            .as_str()
    }

    // Presentation fields are optional. Keep the full extension intact when a
    // package is serialized, including unknown keys and malformed old values.
    fn metadata_text(&self, field: &str) -> Option<&str> {
        let value = self
            .extensions
            .other
            .get("lesportal.metadata")?
            .get(field)?
            .as_str()?;
        let text = value.trim();
        (!text.is_empty() && value.len() <= 4096).then_some(text)
    }

    pub fn author(&self) -> Option<&str> {
        self.metadata_text("author")
    }

    /// Preserve the optional declaration for SDK diagnostics. Presentation
    /// data never changes action registration, permissions or compatibility.
    pub fn action_icons(&self) -> Option<&Value> {
        self.extensions.other.get("lesportal.actionIcons")
    }

    /// A suggested catalog ID. The renderer must resolve it against its own
    /// bundled icons and fall back when this Host does not know the ID.
    pub fn action_icon(&self, action_id: &str) -> Option<&str> {
        self.action_icons()?.get(action_id)?.as_str()
    }

    /// Returns the declared version release time with its original UTC offset.
    pub fn published_at(&self) -> Option<&str> {
        self.metadata_text("publishedAt")
            .filter(|text| chrono::DateTime::parse_from_rfc3339(text).is_ok())
    }

    pub fn foreground_chord(&self, action: &str) -> Option<ForegroundChord> {
        self.extensions.chords.as_ref()?.get(action).copied()
    }

    pub fn foreground_topmost(&self, action: &str) -> bool {
        self.extensions
            .topmost
            .as_ref()
            .is_some_and(|ids| ids.iter().any(|id| id == action))
    }

    fn check_foreground_topmost(&self) -> io::Result<()> {
        let feature = crate::FOREGROUND_TOPMOST;
        let required = self.required_features.iter().any(|f| f == feature);
        let permission = self.requested_permissions.iter().any(|p| p == feature);
        let field = "/extensions/windows.foregroundTopmost";
        let Some(actions) = &self.extensions.topmost else {
            return if required || permission {
                Err(at(field, "需要至少一个前台窗口置顶动作绑定"))
            } else {
                Ok(())
            };
        };
        if actions.is_empty() || !required || !permission {
            return Err(at(field, "需要声明前台窗口置顶权限、必需特性和动作绑定"));
        }
        distinct(actions, field)?;
        for id in actions {
            if self.foreground_window(id).is_some()
                || self.foreground_chord(id).is_some()
                || !self.actions.iter().any(|a| {
                    &a.action_id == id
                        && a.visibility == "public"
                        && a.risk == "privileged"
                        && a.cancellation == "cooperative"
                        && a.retry_safety == "notDeclared"
                })
            {
                return Err(at(
                    field,
                    "窗口置顶切换需要可取消的非幂等高风险公开动作，且不能同时绑定窗口交接或前台组合键",
                ));
            }
        }
        Ok(())
    }

    pub fn supports_translation_sources(&self) -> bool {
        self.plugin_id == crate::TRANSLATION_PLUGIN
            && self
                .required_features
                .iter()
                .any(|f| f == crate::TRANSLATION_SOURCES)
    }

    pub fn supports_script_chords(&self) -> bool {
        self.plugin_id == crate::SCRIPT_PLUGIN
            && [
                crate::SCRIPT_CHORD,
                crate::FOREGROUND_CHORD,
                crate::SCRIPT_CATALOG,
                crate::script_editor::FEATURE,
            ]
            .iter()
            .all(|feature| self.required_features.iter().any(|f| f == feature))
            && [crate::FOREGROUND_CHORD, crate::SCRIPT_CATALOG]
                .iter()
                .all(|permission| self.requested_permissions.iter().any(|p| p == permission))
    }

    pub fn supports_script_system_keys(&self) -> bool {
        self.supports_script_chords()
            && self
                .required_features
                .iter()
                .any(|f| f == crate::SCRIPT_SYSTEM_KEYS)
    }

    pub fn supports_script_icons(&self) -> bool {
        self.plugin_id == crate::SCRIPT_PLUGIN
            && [
                crate::SCRIPT_ICONS,
                crate::SCRIPT_CATALOG,
                crate::script_editor::FEATURE,
            ]
            .iter()
            .all(|feature| self.required_features.iter().any(|f| f == feature))
    }

    pub fn supports_script_icon_style(&self) -> bool {
        self.supports_script_icons()
            && self
                .required_features
                .iter()
                .any(|f| f == crate::SCRIPT_ICON_STYLE)
    }

    fn check_foreground_chords(&self) -> io::Result<()> {
        let Some(bindings) = &self.extensions.chords else {
            return Ok(());
        };
        let field = "/extensions/input.foregroundChord";
        if bindings.is_empty()
            || !self
                .required_features
                .iter()
                .any(|f| f == crate::FOREGROUND_CHORD)
            || !self
                .requested_permissions
                .iter()
                .any(|p| p == crate::FOREGROUND_CHORD)
        {
            return Err(at(field, "需要声明前台组合键权限、必需特性和动作绑定"));
        }
        for id in bindings.keys() {
            if self.foreground_window(id).is_some()
                || !self.actions.iter().any(|a| {
                    &a.action_id == id
                        && a.visibility == "public"
                        && a.risk == "privileged"
                        && a.cancellation == "cooperative"
                })
            {
                return Err(at(
                    field,
                    "需要可取消的高风险公开动作，且不能同时声明插件窗口前台交接",
                ));
            }
        }
        Ok(())
    }

    pub fn foreground_window(&self, action: &str) -> Option<ForegroundWindow> {
        self.extensions.foreground.as_ref()?.get(action).cloned()
    }

    pub fn palette_text_field(&self, action: &str) -> Option<&str> {
        Some(
            self.extensions
                .palette_text
                .as_ref()?
                .get(action)?
                .field
                .as_str(),
        )
    }

    fn check_palette_text(&self) -> io::Result<()> {
        let Some(bindings) = &self.extensions.palette_text else {
            return Ok(());
        };
        let location = "/extensions/palette.textInput";
        if bindings.is_empty()
            || !self
                .required_features
                .iter()
                .chain(&self.optional_features)
                .any(|f| f == crate::PALETTE_TEXT_INPUT)
        {
            return Err(at(location, "需要声明面板文本特性并绑定至少一个动作"));
        }
        for (id, binding) in bindings {
            let action = self
                .actions
                .iter()
                .find(|a| &a.action_id == id && a.visibility == "public");
            let field = action.and_then(|a| a.input.properties().get(&binding.field));
            if !field.is_some_and(|s| s.type_name() == "string" && !s.has_sensitive_fields()) {
                return Err(at(location, "需要已声明的公开动作及普通文本输入字段"));
            }
        }
        Ok(())
    }

    fn check_foreground_windows(&self) -> io::Result<()> {
        let Some(bindings) = &self.extensions.foreground else {
            return Ok(());
        };
        let field = "/extensions/windows.foregroundHandoff";
        let has = |name: &str| {
            self.required_features
                .iter()
                .chain(&self.optional_features)
                .any(|f| f == name)
        };
        if bindings.is_empty() || !has(FOREGROUND_HANDOFF) || !has("windows.open") {
            return Err(at(field, "需要窗口能力和至少一个动作绑定"));
        }
        for (id, binding) in bindings {
            let action = self
                .actions
                .iter()
                .find(|a| &a.action_id == id && a.visibility == "public");
            if action.is_none()
                || !self
                    .windows
                    .iter()
                    .any(|w| w.window_id == binding.window_id)
            {
                return Err(at(field, "需要已声明的公开动作和窗口"));
            }
            if binding.mode == ForegroundMode::Capture
                && !(has("desktop.interaction")
                    && self
                        .requested_permissions
                        .iter()
                        .any(|p| p == "screen.capture")
                    && action
                        .is_some_and(|a| a.risk == "privileged" && a.cancellation == "cooperative"))
            {
                return Err(at(
                    field,
                    "取屏窗口需要桌面交互、取屏权限以及可取消的高风险动作",
                ));
            }
        }
        Ok(())
    }

    /// Only a cooperative privileged action may obtain a target-bound paste request.
    pub fn permits_clipboard_paste(&self, action: &ActionDefinition) -> bool {
        action.risk == "privileged"
            && action.cancellation == "cooperative"
            && self
                .requested_permissions
                .iter()
                .any(|p| p == "clipboard.paste")
            && self
                .required_features
                .iter()
                .chain(&self.optional_features)
                .any(|f| f == "clipboard.paste")
    }

    pub fn platform_issue(&self) -> Option<String> {
        if !self.accepts_host_api(HOST_API).unwrap_or(false) {
            return Some(format!("当前 Host API {HOST_API} 不在包要求的范围内"));
        }
        if self.wire_protocol.major != 1 || self.wire_protocol.min_minor != 0 {
            return Some("Host 与插件没有共同 IPC 版本".into());
        }
        self.required_features
            .iter()
            .find(|name| !FEATURES.contains(&name.as_str()))
            .map(|name| format!("缺少必需平台特性 {name}"))
    }
    pub fn version_precedence(&self, old: &Self) -> io::Result<std::cmp::Ordering> {
        Ok(semver_at(&self.version, "/version")?
            .cmp_precedence(&semver_at(&old.version, "/version")?))
    }

    pub fn can_upgrade_data_from(&self, from: u32) -> bool {
        from == self.data_schema_version || self.data_migrations_from.contains(&from)
    }

    pub fn data_schema_version(&self) -> u32 {
        self.data_schema_version
    }

    pub fn accepts_host_api(&self, version: &str) -> io::Result<bool> {
        self.host_api
            .contains(&semver_at(version, "/hostApi")?, "/hostApi")
    }

    /// The plugin registers its compiled contract during the handshake. Development
    /// builds stamp the same version into this contract and the package manifest.
    pub fn parse_embedded(bytes: &[u8]) -> io::Result<Self> {
        let mut manifest = Self::parse(bytes)?;
        if let Some(version) = option_env!("LESPORTAL_DEV_PLUGIN_VERSION") {
            semver_at(version, "/version")?;
            manifest.version = version.to_owned();
        }
        Ok(manifest)
    }

    pub fn parse(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() > MAX_MANIFEST_BYTES {
            return Err(at("/", "清单超过 256 KiB"));
        }
        let value = json::parse(bytes).map_err(|e| at("/", &e.to_string()))?;
        // 先定位动作序号。反序列化顶层清单时不会把有错误的动作从批次移除。
        if let Some(actions) = value.get("actions").and_then(Value::as_array) {
            if actions.len() > 256 {
                return Err(at("/actions", "动作超过 256 项"));
            }
            for (i, action) in actions.iter().enumerate() {
                ActionDefinition::deserialize(action)
                    .map_err(|e| at(&format!("/actions/{i}"), &e.to_string()))?;
            }
        }
        let result: Self = serde_json::from_value(value).map_err(|e| at("/", &e.to_string()))?;
        result.check()?;
        Ok(result)
    }

    pub fn action_title<'a>(&'a self, action: &'a ActionDefinition) -> &'a str {
        self.resources
            .get("zh-CN")
            .and_then(|r| r.get(&action.title_key))
            .map(String::as_str)
            .unwrap_or(&action.title_key)
    }

    fn check(&self) -> io::Result<()> {
        if (self.manifest_version.major, self.manifest_version.minor) != (1, 0) {
            return Err(invalid("VERSION_INCOMPATIBLE /manifestVersion：需要 1.0"));
        }
        if !valid_id(&self.plugin_id) {
            return Err(at("/pluginId", "无效稳定 ID"));
        }
        text_field(&self.name, "/name")?;
        text_field(&self.publisher.name, "/publisher/name")?;
        text_field(&self.license, "/license")?;
        if self.description.len() > 4096 {
            return Err(at("/description", "说明过长"));
        }
        if let Some(url) = &self.publisher.url {
            text_field(url, "/publisher/url")?;
        }
        if let Some(source) = self.extensions.other.get("lesportal.updateSource")
            && source.as_str().and_then(github_repository).is_none()
        {
            return Err(at(
                "/extensions/lesportal.updateSource",
                "请填写 GitHub 仓库地址 https://github.com/owner/repo",
            ));
        }
        semver_at(&self.version, "/version")?;
        if self.target.os != "windows" || self.target.arch != "x86_64" {
            return Err(invalid("VERSION_INCOMPATIBLE /target：需要 windows/x86_64"));
        }
        if !self.entrypoint.to_ascii_lowercase().ends_with(".exe")
            || self.entrypoint.contains(':')
            || self
                .entrypoint
                .split(['/', '\\'])
                .any(|part| part.is_empty() || part == "." || part == "..")
        {
            return Err(at("/entrypoint", "需要包内相对 EXE 路径"));
        }
        crate::package::validate_package_files(&self.entrypoint, &self.package_files)
            .map_err(|e| at("/packageFiles", &e.to_string()))?;
        let host_api = Version::parse(HOST_API).expect("Host API 常量必须是 SemVer");
        self.host_api.contains(&host_api, "/hostApi")?;
        if self.wire_protocol.min_minor > self.wire_protocol.max_minor {
            return Err(at("/wireProtocol", "协议范围上下界无效"));
        }
        distinct(&self.required_features, "/requiredFeatures")?;
        let mut schemas = BTreeSet::new();
        if !self.data_migrations_from.is_empty()
            && (!self
                .required_features
                .iter()
                .any(|f| f == "upgrade.prepare")
                || self
                    .data_migrations_from
                    .iter()
                    .any(|&from| from >= self.data_schema_version || !schemas.insert(from)))
        {
            return Err(at(
                "/dataMigrationsFrom",
                "迁移来源须唯一且低于目标版本，并声明必需能力 upgrade.prepare",
            ));
        }
        distinct(&self.optional_features, "/optionalFeatures")?;
        distinct(&self.requested_permissions, "/requestedPermissions")?;
        if let Some(runtime) = &self.runtime {
            if !matches!(runtime.mode.as_str(), "onDemand" | "resident" | "scheduled")
                || (runtime.mode == "scheduled") != runtime.interval_seconds.is_some()
                || runtime
                    .interval_seconds
                    .is_some_and(|n| !(1..=86400 * 365).contains(&n))
                || !self
                    .required_features
                    .iter()
                    .any(|k| k == "runtime.control")
                || (runtime.mode != "onDemand"
                    && !self.roles.iter().any(|r| r == "backgroundServices"))
            {
                return Err(at("/runtime", "运行策略、后台角色、心跳能力或调度间隔无效"));
            }
        }
        for f in &self.required_features {
            if self.optional_features.contains(f) {
                return Err(at("/optionalFeatures", "与必需特性重复"));
            }
        }
        for labels in self.resources.values() {
            for (key, label) in labels {
                text_field(key, "/resources")?;
                text_field(label, "/resources")?;
            }
        }
        distinct(&self.roles, "/roles")?;
        if self.roles.iter().any(|role| {
            !matches!(
                role.as_str(),
                "actions" | "windows" | "capabilities" | "backgroundServices"
            )
        }) || self.roles.is_empty()
            || self.roles.iter().any(|role| role == "actions") == self.actions.is_empty()
            || self.roles.iter().any(|role| role == "capabilities") == self.capabilities.is_empty()
            || self.roles.iter().any(|role| role == "windows") == self.windows.is_empty()
        {
            return Err(at("/roles", "角色须与动作、能力及窗口声明对应"));
        }
        let mut ids = BTreeSet::new();
        for (i, action) in self.actions.iter().enumerate() {
            let field = format!("/actions/{i}");
            if !valid_id(&action.action_id) || !ids.insert(&action.action_id) {
                return Err(at(&format!("{field}/actionId"), "动作 ID 无效或重复"));
            }
            semver_at(
                &action.contract_version,
                &format!("{field}/contractVersion"),
            )?;
            text_field(&action.title_key, &format!("{field}/titleKey"))?;
            if !matches!(action.visibility.as_str(), "public" | "private")
                || !matches!(
                    action.risk.as_str(),
                    "readOnly" | "write" | "destructive" | "privileged"
                )
                || !action.permits_concurrency(&action.concurrency)
                || action
                    .allowed_concurrency
                    .iter()
                    .any(|p| !action.permits_concurrency(p))
                || !matches!(action.cancellation.as_str(), "cooperative" | "unsupported")
                || (action.cancellation == "cooperative"
                    && !self.required_features.iter().any(|f| f == "actions.cancel"))
                || !matches!(action.retry_safety.as_str(), "notDeclared" | "idempotent")
            {
                return Err(at(&field, "动作策略未知或超出 M1 支持范围"));
            }
            let mut destinations = BTreeSet::new();
            for (source, name) in &action.context_inputs {
                if !matches!(source.as_str(), "app" | "selection")
                    || !self
                        .requested_permissions
                        .contains(&format!("context.{source}"))
                    || !destinations.insert(name)
                    || !action
                        .input
                        .properties()
                        .get(name)
                        .is_some_and(|s| s.type_name() == "string" && !s.has_sensitive_fields())
                {
                    return Err(at(
                        &format!("{field}/contextInputs"),
                        "上下文需要声明权限并映射到唯一文本字段",
                    ));
                }
            }
            if action
                .feedback
                .as_deref()
                .is_some_and(|mode| !matches!(mode, "task" | "window"))
            {
                return Err(at(&format!("{field}/feedback"), "未知的结果反馈方式"));
            }
            action.input.check_definition(&format!("{field}/input"))?;
            action.output.check_definition(&format!("{field}/output"))?;
            if !action.input.is_object() {
                return Err(at(&format!("{field}/input"), "入参根必须是对象"));
            }
            action
                .input
                .validate_defaults(&action.defaults)
                .map_err(|e| at(&format!("{field}/defaults"), &e.to_string()))?;
        }
        ids.clear();
        for (i, window) in self.windows.iter().enumerate() {
            if !valid_id(&window.window_id) || !ids.insert(&window.window_id) {
                return Err(at(&format!("/windows/{i}/windowId"), "窗口 ID 无效或重复"));
            }
            text_field(&window.title_key, &format!("/windows/{i}/titleKey"))?;
        }
        self.check_foreground_windows()?;
        self.check_foreground_chords()?;
        self.check_foreground_topmost()?;
        self.check_palette_text()?;
        if self
            .required_features
            .iter()
            .chain(&self.optional_features)
            .any(|f| f == crate::SCRIPT_ICON_STYLE)
            && !self.supports_script_icon_style()
        {
            return Err(at(
                "/requiredFeatures",
                "脚本图标配色仅供脚本动作插件使用，须同时声明脚本图标同步与配色为必需特性",
            ));
        }
        if self
            .required_features
            .iter()
            .chain(&self.optional_features)
            .any(|f| f == crate::SCRIPT_ICONS)
            && !self.supports_script_icons()
        {
            return Err(at(
                "/requiredFeatures",
                "脚本图标仅供脚本动作插件使用，须同时声明脚本目录、编辑器和图标为必需特性",
            ));
        }
        if self
            .required_features
            .iter()
            .chain(&self.optional_features)
            .any(|f| f == crate::SCRIPT_CHORD || f == crate::SCRIPT_SYSTEM_KEYS)
            && (!self.supports_script_chords()
                || self.foreground_chord(crate::SCRIPT_RUN).is_some()
                || self.foreground_window(crate::SCRIPT_RUN).is_some()
                || !self.actions.iter().any(|a| {
                    a.action_id == crate::SCRIPT_RUN
                        && a.visibility == "public"
                        && a.input.properties().get("chord").is_some_and(|field| {
                            field.type_name() == "string" && !field.required && !field.nullable()
                        })
                }))
        {
            return Err(at(
                "/requiredFeatures",
                "前台按键需要脚本编辑、目录及输入权限，且公开的运行动作须声明可选的 chord 字符串，由命名条目提供按键",
            ));
        }
        if self.plugin_id == crate::SCRIPT_PLUGIN {
            let declared = self
                .required_features
                .iter()
                .any(|f| f == crate::SCRIPT_CATALOG)
                && self
                    .requested_permissions
                    .iter()
                    .any(|p| p == crate::SCRIPT_CATALOG);
            let manager = self
                .actions
                .iter()
                .any(|a| a.action_id == crate::SCRIPT_MANAGE && a.risk == "write");
            let run = self.actions.iter().any(|a| {
                a.action_id == crate::SCRIPT_RUN
                    && a.risk == "privileged"
                    && a.cancellation == "cooperative"
            });
            if !declared || !manager || !run {
                return Err(at(
                    "/actions",
                    "脚本插件须声明目录权限、管理动作和可取消的高风险运行动作",
                ));
            }
        }
        ids.clear();
        for cap in &self.capabilities {
            if !valid_id(&cap.capability_id)
                || !ids.insert(&cap.capability_id)
                || !self
                    .actions
                    .iter()
                    .any(|a| a.action_id == cap.action_id && a.visibility == "public")
            {
                return Err(at("/capabilities", "能力 ID 须唯一且绑定包内公开动作"));
            }
            semver_at(&cap.version, "/capabilities/version")?;
            distinct(&cap.features, "/capabilities/features")?;
        }
        ids.clear();
        for field in &self.settings {
            if !valid_id(&field.key) || !ids.insert(&field.key) {
                return Err(at("/settings/key", "设置键无效或重复"));
            }
            text_field(&field.title, "/settings/title")?;
            if !field.schema.is_setting_type() {
                return Err(at("/settings/schema", "设置支持文本、数值和布尔类型"));
            }
            field.schema.check_definition("/settings/schema")?;
            if let Some(v) = &field.default {
                if field.schema.has_sensitive_fields() {
                    return Err(at("/settings/default", "敏感设置不能在清单中提供默认值"));
                }
                field.schema.validate(v)?;
            }
        }
        ids.clear();
        for (i, dep) in self.dependencies.iter().enumerate() {
            let field = format!("/dependencies/{i}");
            if !valid_id(&dep.dependency_id)
                || !ids.insert(&dep.dependency_id)
                || !matches!(dep.kind.as_str(), "hostApi" | "capability" | "publicAction")
            {
                return Err(at(&field, "依赖身份重复、无效或种类未知"));
            }
            text_field(&dep.target_id, &format!("{field}/targetId"))?;
            dep.version_range
                .contains(&host_api, &format!("{field}/versionRange"))?;
            distinct(
                &dep.affected_action_ids,
                &format!("{field}/affectedActionIds"),
            )?;
            distinct(&dep.required_features, &format!("{field}/requiredFeatures"))?;
            if dep
                .affected_action_ids
                .iter()
                .any(|id| !self.actions.iter().any(|a| a.action_id == *id))
            {
                return Err(at(&field, "依赖关联了未声明的动作"));
            }
            let valid = if dep.kind == "publicAction" {
                dep.target_id
                    .split_once('/')
                    .is_some_and(|(p, a)| valid_id(p) && valid_id(a))
            } else {
                valid_id(&dep.target_id)
            };
            if !valid {
                return Err(at(
                    &field,
                    "依赖目标 ID 无效，公开动作须使用 pluginId/actionId",
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod foreground_tests {
    use super::*;

    fn example() -> Value {
        serde_json::json!({
            "manifestVersion":{"major":1,"minor":0}, "pluginId":"example.window", "name":"Example",
            "version":"1.0.0", "publisher":{"name":"Example"}, "license":"MIT", "entrypoint":"sample.exe",
            "target":{"os":"windows","arch":"x86_64"},
            "hostApi":{"minInclusive":"0.1.0","maxExclusive":"0.2.0"},
            "wireProtocol":{"major":1,"minMinor":0,"maxMinor":0},
            "requiredFeatures":["windows.open","actions.invoke"], "optionalFeatures":[FOREGROUND_HANDOFF],
            "roles":["actions","windows"], "actions":[{"actionId":"open-window","contractVersion":"1.0.0",
                "titleKey":"open","visibility":"public","input":{"type":"object"},"output":{"type":"object"},
                "risk":"readOnly","concurrency":"rejectDuplicate","cancellation":"unsupported","retrySafety":"notDeclared"}],
            "windows":[{"windowId":"example","titleKey":"window"}], "dependencies":[],
            "requestedPermissions":[], "dataSchemaVersion":0,
            "extensions":{"vendor.example":{"any":1}}
        })
    }

    fn parse(input: &Value) -> io::Result<Manifest> {
        Manifest::parse(&serde_json::to_vec(input).unwrap())
    }

    #[test]
    fn legacy_registration_matches_manifest_without_an_entrypoint_declaration() {
        use ActionEntrypoint::{Palette, Shortcut, Wheel};

        let input = example();
        let manifest = parse(&input).unwrap();
        let registration = serde_json::json!({
            "method": "registry.prepare", "version": "1.0.0",
            "features": ["actions.invoke", "windows.open"], "actions": input["actions"]
        });
        let message: crate::Message = serde_json::from_value(registration).unwrap();
        assert!(
            serde_json::to_value(&message).unwrap()["actions"][0]
                .get("supportedEntrypoints")
                .is_none()
        );
        let crate::Message::Register { actions, .. } = message else {
            panic!("expected registry.prepare")
        };
        assert_eq!(manifest.actions, actions);
        for entry in [Palette, Wheel, Shortcut] {
            assert!(actions[0].supports_entrypoint(entry));
        }
    }

    #[test]
    fn entrypoint_subsets_and_empty_lists_round_trip() {
        use ActionEntrypoint::{Palette, Shortcut, Wheel};

        let mut input = example();
        for (declaration, supports) in [
            (
                serde_json::json!(["wheel", "shortcut"]),
                [false, true, true],
            ),
            (serde_json::json!([]), [false, false, false]),
        ] {
            input["actions"][0]["supportedEntrypoints"] = declaration.clone();
            let manifest = parse(&input).unwrap();
            let action = &manifest.actions[0];
            assert_eq!(
                [Palette, Wheel, Shortcut].map(|entry| action.supports_entrypoint(entry)),
                supports
            );
            let wire = serde_json::to_value(action).unwrap();
            assert_eq!(wire["supportedEntrypoints"], declaration);
            assert_eq!(
                serde_json::from_value::<ActionDefinition>(wire).unwrap(),
                *action
            );
        }
    }

    #[test]
    fn invalid_entrypoint_declarations_reject_the_manifest() {
        let mut input = example();
        for declaration in [
            serde_json::json!(["hotkey"]),
            serde_json::json!(["palette", "palette"]),
            Value::Null,
        ] {
            input["actions"][0]["supportedEntrypoints"] = declaration;
            let error = parse(&input).unwrap_err().to_string();
            assert!(error.contains("/actions/0") && error.contains("supportedEntrypoints"));
        }
    }

    #[test]
    fn release_metadata_is_optional_and_preserved() {
        let mut input = example();
        let legacy = parse(&input).unwrap();
        assert_eq!(legacy.author(), None);
        assert_eq!(legacy.published_at(), None);

        let field = "lesportal.metadata";
        let release = "2026-12-09T10:00:00+08:00";
        input["extensions"][field] =
            serde_json::json!({"author": "工具团队", "publishedAt": release, "future": 1});
        let manifest = parse(&input).unwrap();
        assert_eq!(manifest.author(), Some("工具团队"));
        assert_eq!(manifest.published_at(), Some(release));
        assert_eq!(
            serde_json::to_value(&manifest).unwrap()["extensions"][field],
            input["extensions"][field]
        );

        input["extensions"][field]["publishedAt"] = "2026-12-09T10:00:00".into();
        let malformed = parse(&input).unwrap();
        assert_eq!(malformed.author(), Some("工具团队"));
        assert_eq!(malformed.published_at(), None);
    }

    #[test]
    fn foreground_is_opt_in_per_window_action() {
        let mut input = example();
        assert!(
            parse(&input)
                .unwrap()
                .foreground_window("open-window")
                .is_none()
        );
        input["extensions"][FOREGROUND_HANDOFF] =
            serde_json::json!({"open-window": {"windowId": "example", "mode": "normal"}});
        let manifest = parse(&input).unwrap();
        assert_eq!(
            manifest.foreground_window("open-window").unwrap().mode,
            ForegroundMode::Normal
        );
        assert!(manifest.foreground_window("echo").is_none());
        assert_eq!(
            serde_json::to_value(&manifest).unwrap()["extensions"]["vendor.example"]["any"],
            1
        );
    }

    #[test]
    fn foreground_rejects_an_unknown_window_and_unprivileged_capture() {
        let mut input = example();
        input["extensions"][FOREGROUND_HANDOFF] =
            serde_json::json!({"open-window": {"windowId": "other", "mode": "normal"}});
        assert!(parse(&input).is_err());
        input["extensions"][FOREGROUND_HANDOFF]["open-window"] =
            serde_json::json!({"windowId": "example", "mode": "capture"});
        assert!(parse(&input).is_err());
    }
}
