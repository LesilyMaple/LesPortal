use super::{
    Attachment, Candidate, ExportItem, MAX_MANIFEST_BYTES, MAX_TOTAL_BYTES, archive, atomic_write,
    invalid, native,
};
use crate::model::{Interpreter, Passing, Profile, RunMode, Script, Source};
use lesportal_protocol::MAX_SCRIPT_ITEMS;
use lesportal_ui::{IconCatalog, IconChoice, IconStyle, ScriptIcon};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    io::{self, Write},
    path::Path,
};
use uuid::Uuid;

const FORMAT: &str = "lesportal.script-actions";
const SCRIPT_PACKAGE: u16 = 1;
const SHORTCUT_PACKAGE: u16 = 2;
const ICON_PACKAGE: u16 = 3;
const STYLE_PACKAGE: u16 = 4;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: String,
    version: u16,
    actions: Vec<Action>,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Action {
    source_id: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    icon: Option<IconRef>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    icon_style: Option<IconStyle>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    shell_unset: bool,
    name: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    mode: Option<RunMode>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    elevated: Option<bool>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    arguments: Option<Vec<String>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    working_directory: Option<String>,
    source: Payload,
}

// Omission distinguishes shortcut and process fields. An explicit null is not a valid option.
fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
enum Payload {
    Shortcut {
        chord: lesportal_protocol::AppChord,
    },
    Inline {
        body: String,
        environment: Environment,
    },
    File {
        path: String,
        environment: Environment,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attachment: Option<FileRef>,
    },
    Program {
        path: String,
    },
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Environment {
    interpreter: Interpreter,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    distribution: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile: Option<Definition>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    name: String,
    executable: String,
    arguments: Vec<String>,
    extension: String,
    passing: Passing,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileRef {
    member: String,
    filename: String,
    bytes: usize,
    sha256: String,
    encoding: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct IconRef {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    builtin: Option<String>,
    #[serde(
        rename = "isAutomatic",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    automatic: bool,
    member: String,
    bytes: usize,
    sha256: String,
}

fn icon_member(id: &str) -> String {
    format!("icons/{id}.png")
}

impl IconRef {
    fn read(
        self,
        id: &str,
        version: u16,
        archive: &mut archive::Archive,
        remaining: &mut usize,
        names: &mut HashSet<String>,
    ) -> io::Result<ScriptIcon> {
        if version < ICON_PACKAGE
            || self.member != icon_member(id)
            || !names.insert(self.member.clone())
            || self.bytes > super::MAX_ICON_BYTES
            || (self.automatic && self.builtin.is_some())
        {
            return Err(invalid("动作图标的版本、名称或成员路径无效。"));
        }
        let bytes = archive.bytes(&self.member, remaining)?;
        if bytes.len() != self.bytes || !self.sha256.eq_ignore_ascii_case(&sha(&bytes)) {
            return Err(invalid("动作图标的大小或 SHA-256 不匹配。"));
        }
        IconChoice::validate_png(&bytes).map_err(invalid)?;
        let mut icon = ScriptIcon::default();
        if let Some(name) = self.builtin {
            if !IconCatalog::contains(&name) {
                icon.fallback = Some(bytes.into());
            }
            icon.choice = IconChoice::Builtin(name);
        } else if self.automatic {
            icon.automatic = Some(bytes.into());
        } else {
            icon.choice = IconChoice::Png(bytes.into());
        }
        icon.validate().map_err(invalid)?;
        Ok(icon)
    }
}

pub(super) fn valid_id(s: &str) -> bool {
    Uuid::try_parse(s).is_ok_and(|id| id.hyphenated().to_string() == s)
}
fn member(id: &str, name: &str) -> String {
    format!("files/{id}/{name}")
}
fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

impl Environment {
    fn selected(s: &Script) -> Self {
        Self {
            interpreter: s.interpreter,
            distribution: (s.interpreter == Interpreter::Wsl && !s.distribution.is_empty())
                .then(|| s.distribution.clone()),
            profile: s
                .profile
                .as_ref()
                .filter(|_| s.interpreter == Interpreter::Custom)
                .map(|p| Definition {
                    name: p.name.clone(),
                    executable: p.executable.clone(),
                    arguments: p.arguments.clone(),
                    extension: p.extension.clone(),
                    passing: p.passing,
                }),
        }
    }
    fn apply(self, script: &mut Script) -> io::Result<()> {
        if self.profile.is_some() && self.interpreter != Interpreter::Custom
            || self.distribution.is_some() && self.interpreter != Interpreter::Wsl
        {
            return Err(invalid("动作包包含与所选解释器无关的环境定义。"));
        }
        script.interpreter = self.interpreter;
        script.distribution = self.distribution.unwrap_or_default();
        script.profile = self.profile.map(|p| Profile {
            name: p.name,
            executable: p.executable,
            arguments: p.arguments,
            extension: p.extension,
            passing: p.passing,
        });
        Ok(())
    }
}

impl Action {
    fn build(item: &ExportItem) -> io::Result<Self> {
        let s = &item.script;
        s.validate_portable().map_err(invalid)?;
        if item.shell_unset
            && (s.source != Source::File
                || !matches!(s.interpreter, Interpreter::GitBash | Interpreter::Wsl))
        {
            return Err(invalid("待选择 Shell 的动作必须是 Shell 脚本文件。"));
        }
        if item.attachment.is_some() && s.source != Source::File {
            return Err(invalid("只有文件型动作可以附带主脚本。"));
        }
        let source = match s.source {
            Source::Shortcut => Payload::Shortcut {
                chord: s.chord.ok_or_else(|| invalid("发送按键动作缺少组合键。"))?,
            },
            Source::Program => Payload::Program {
                path: s.path.clone(),
            },
            Source::Inline => Payload::Inline {
                body: s.body.clone(),
                environment: Environment::selected(s),
            },
            Source::File => {
                let attachment = item
                    .attachment
                    .as_ref()
                    .map(|f| -> io::Result<FileRef> {
                        native::validate_attachment(f)?;
                        Ok(FileRef {
                            member: member(&item.source_id, &f.filename),
                            filename: f.filename.clone(),
                            bytes: f.bytes.len(),
                            sha256: sha(&f.bytes),
                            encoding: native::encoding(&f.bytes).into(),
                        })
                    })
                    .transpose()?;
                Payload::File {
                    path: s.path.clone(),
                    environment: Environment::selected(s),
                    attachment,
                }
            }
        };
        let process = s.source != Source::Shortcut;
        Ok(Self {
            source_id: item.source_id.clone(),
            icon: None,
            icon_style: item
                .icon
                .as_ref()
                .map(|icon| icon.style)
                .filter(|style| !style.is_default()),
            shell_unset: item.shell_unset,
            name: s.name.clone(),
            mode: process.then_some(s.mode),
            elevated: process.then_some(s.elevated),
            arguments: process.then(|| s.arguments.clone()),
            working_directory: process.then(|| s.working_directory.clone()),
            source,
        })
    }

    fn candidate(
        self,
        version: u16,
        archive: &mut archive::Archive,
        remaining: &mut usize,
        names: &mut HashSet<String>,
    ) -> io::Result<Candidate> {
        let mut script = Script {
            name: self.name,
            ..Default::default()
        };
        let process = (
            self.mode,
            self.elevated,
            self.arguments,
            self.working_directory,
        );
        match (matches!(&self.source, Payload::Shortcut { .. }), process) {
            (true, (None, None, None, None)) if version >= SHORTCUT_PACKAGE => {}
            (true, _) => {
                return Err(invalid(
                    "发送按键须使用 v2 或更高版本动作包，且不能附带脚本运行选项。",
                ));
            }
            (false, (Some(mode), Some(elevated), Some(arguments), Some(directory))) => {
                script.mode = mode;
                script.elevated = elevated;
                script.arguments = arguments;
                script.working_directory = directory;
            }
            (false, _) => return Err(invalid("脚本或程序的运行选项不完整。")),
        }
        let mut file = None;
        match self.source {
            Payload::Shortcut { chord } => {
                script.source = Source::Shortcut;
                script.chord = Some(chord);
            }
            Payload::Program { path } => {
                script.source = Source::Program;
                script.path = path;
            }
            Payload::Inline { body, environment } => {
                script.source = Source::Inline;
                script.body = body;
                environment.apply(&mut script)?;
            }
            Payload::File {
                path,
                environment,
                attachment,
            } => {
                script.source = Source::File;
                script.path = path;
                environment.apply(&mut script)?;
                if let Some(a) = attachment {
                    native::check_filename(&a.filename)?;
                    if a.member != member(&self.source_id, &a.filename)
                        || !names.insert(a.member.clone())
                    {
                        return Err(invalid("附件成员路径与动作 ID 或文件名不匹配。"));
                    }
                    let bytes = archive.bytes(&a.member, remaining)?;
                    if a.bytes != bytes.len()
                        || !a.sha256.eq_ignore_ascii_case(&sha(&bytes))
                        || a.encoding != native::encoding(&bytes)
                    {
                        return Err(invalid(format!(
                            "附件「{}」的大小、编码标记或 SHA-256 不匹配。",
                            a.filename
                        )));
                    }
                    let attachment = Attachment {
                        filename: a.filename,
                        bytes,
                    };
                    native::validate_attachment(&attachment)?;
                    file = Some(attachment);
                }
            }
        }
        script.validate_portable().map_err(invalid)?;
        if self.shell_unset
            && (script.source != Source::File
                || !matches!(script.interpreter, Interpreter::GitBash | Interpreter::Wsl))
        {
            return Err(invalid("动作包的待选择 Shell 标记与动作类型不匹配。"));
        }
        if self
            .icon
            .as_ref()
            .is_some_and(|icon| icon.automatic && script.source != Source::Program)
        {
            return Err(invalid("只有程序动作可携带自动提取的图标。"));
        }
        let mut icon = self
            .icon
            .map(|icon| icon.read(&self.source_id, version, archive, remaining, names))
            .transpose()?;
        if let Some(style) = self.icon_style {
            if version < STYLE_PACKAGE || style.is_default() {
                return Err(invalid("动作图标配色须在第 4 版动作包中明确指定。"));
            }
            style.validate().map_err(invalid)?;
            icon.get_or_insert_with(ScriptIcon::default).style = style;
        }
        Ok(Candidate {
            icon,
            source_id: Some(self.source_id),
            shell_unset: self.shell_unset,
            script,
            attachment: file,
        })
    }
}

pub fn read_package(path: &Path) -> io::Result<Vec<Candidate>> {
    let mut budget = MAX_TOTAL_BYTES;
    read_limited(path, &mut budget, MAX_SCRIPT_ITEMS)
}

pub(super) fn read_limited(
    path: &Path,
    budget: &mut usize,
    max_items: usize,
) -> io::Result<Vec<Candidate>> {
    let mut zip = archive::Archive::open(path, *budget)?;
    let raw = zip.bytes("manifest.json", budget)?;
    let json = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw);
    #[derive(Deserialize)]
    struct Version {
        format: String,
        version: u64,
    }
    let header: Version =
        serde_json::from_slice(json).map_err(|e| invalid(format!("动作包清单无效：{e}")))?;
    if header.format != FORMAT
        || !(u64::from(SCRIPT_PACKAGE)..=u64::from(STYLE_PACKAGE)).contains(&header.version)
    {
        return Err(invalid(format!(
            "不支持该动作包格式或版本 {}。",
            header.version
        )));
    }
    let manifest: Manifest =
        serde_json::from_slice(json).map_err(|e| invalid(format!("动作包清单无效：{e}")))?;
    if manifest.actions.is_empty() || manifest.actions.len() > max_items {
        return Err(invalid("动作包为空或所选动作数量超过上限。"));
    }
    let mut ids = HashSet::new();
    let mut names = HashSet::from(["manifest.json".into()]);
    let mut out = Vec::with_capacity(manifest.actions.len());
    for a in manifest.actions {
        if !valid_id(&a.source_id) || !ids.insert(a.source_id.clone()) {
            return Err(invalid("动作来源 ID 无效或重复。"));
        }
        out.push(a.candidate(manifest.version, &mut zip, budget, &mut names)?);
    }
    let mut directories = Vec::new();
    for name in zip.names() {
        let expected = if name.ends_with('/') {
            directories.push(name.to_owned());
            names.iter().any(|n| n.starts_with(name))
        } else {
            names.contains(name)
        };
        if !expected {
            return Err(invalid("动作包包含清单未声明的文件或目录。"));
        }
    }
    for name in directories {
        zip.bytes(&name, budget)?;
    }
    Ok(out)
}

struct ManifestBytes(Vec<u8>);
impl Write for ManifestBytes {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_MANIFEST_BYTES - self.0.len() {
            return Err(invalid("动作包清单超过 8 MiB。"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub fn write_package(path: &Path, items: &[ExportItem]) -> io::Result<()> {
    if !path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("lescripts"))
    {
        return Err(invalid("动作包须保存为 .lescripts 文件。"));
    }
    if items.is_empty() || items.len() > MAX_SCRIPT_ITEMS {
        return Err(invalid("请选择有效数量的动作。"));
    }
    let mut ids = HashSet::new();
    let mut total = 0usize;
    let mut members = Vec::new();
    let mut icons = Vec::new();
    let version = if items.iter().any(|item| {
        item.icon
            .as_ref()
            .is_some_and(|icon| !icon.style.is_default())
    }) {
        STYLE_PACKAGE
    } else if items.iter().any(|item| {
        item.icon
            .as_ref()
            .is_some_and(|icon| icon.effective() != IconChoice::Default)
    }) {
        ICON_PACKAGE
    } else if items
        .iter()
        .any(|item| item.script.source == Source::Shortcut)
    {
        SHORTCUT_PACKAGE
    } else {
        SCRIPT_PACKAGE
    };
    let mut manifest = ManifestBytes(Vec::new());
    write!(
        manifest,
        "{{\"format\":\"{FORMAT}\",\"version\":{version},\"actions\":["
    )?;
    for item in items {
        if !valid_id(&item.source_id) || !ids.insert(&item.source_id) {
            return Err(invalid("导出列表包含无效或重复的来源 ID。"));
        }
        if item.script.body.len() > MAX_MANIFEST_BYTES && item.script.source == Source::Inline {
            return Err(invalid("动作正文超过清单容量。"));
        }
        if let Some(f) = &item.attachment {
            total = total
                .checked_add(f.bytes.len())
                .filter(|n| *n <= MAX_TOTAL_BYTES)
                .ok_or_else(|| invalid("动作包总量超过 64 MiB。"))?;
            members.push((member(&item.source_id, &f.filename), f.bytes.as_slice()));
        }
        if ids.len() > 1 {
            manifest.write_all(b",")?;
        }
        let mut action = Action::build(item)?;
        if let Some(style) = action.icon_style {
            style.validate().map_err(invalid)?;
        }
        // Keep the original artwork portable. A style alone needs no PNG.
        if let Some(icon) = &item.icon
            && icon.effective() != IconChoice::Default
        {
            let png = icon.effective().png().map_err(invalid)?;
            IconChoice::validate_png(&png).map_err(invalid)?;
            total = total
                .checked_add(png.len())
                .filter(|n| *n <= MAX_TOTAL_BYTES)
                .ok_or_else(|| invalid("动作包总量超过 64 MiB。"))?;
            let member = icon_member(&item.source_id);
            action.icon = Some(IconRef {
                builtin: match &icon.choice {
                    IconChoice::Builtin(id) => Some(id.clone()),
                    _ => None,
                },
                automatic: icon.choice == IconChoice::Default
                    && item.script.source == Source::Program,
                member: member.clone(),
                bytes: png.len(),
                sha256: sha(&png),
            });
            icons.push((member, png));
        }
        serde_json::to_writer(&mut manifest, &action)?;
    }
    manifest.write_all(b"]}")?;
    if manifest.0.len() > MAX_TOTAL_BYTES - total {
        return Err(invalid("动作包总量超过 64 MiB。"));
    }
    atomic_write(path, |f| {
        archive::write(
            f,
            std::iter::once(("manifest.json".into(), manifest.0.as_slice()))
                .chain(members)
                .chain(icons.iter().map(|(name, png)| (name.clone(), png.as_ref()))),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(script: Script) -> ExportItem {
        ExportItem {
            source_id: Uuid::new_v4().to_string(),
            icon: None,
            shell_unset: false,
            attachment: None,
            script,
        }
    }

    #[test]
    fn script_only_package_stays_v1_and_mixed_package_round_trips_shortcut() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("actions.lescripts");
        let text = item(Script {
            name: "脚本".into(),
            body: "echo example".into(),
            ..Default::default()
        });
        let shortcut = item(Script {
            name: "返回开头".into(),
            source: Source::Shortcut,
            chord: Some("Ctrl+Home".parse().unwrap()),
            ..Default::default()
        });
        let manifest = |path: &Path| -> io::Result<serde_json::Value> {
            let mut remaining = MAX_TOTAL_BYTES;
            let mut archive = archive::Archive::open(path, remaining)?;
            Ok(serde_json::from_slice(
                &archive.bytes("manifest.json", &mut remaining)?,
            )?)
        };
        write_package(&path, std::slice::from_ref(&text))?;
        assert_eq!(manifest(&path)?["version"], 1);
        assert_eq!(read_package(&path)?[0].script, text.script);
        write_package(&path, &[text, shortcut.clone()])?;
        let doc = manifest(&path)?;
        assert_eq!(doc["version"], 2);
        assert_eq!(
            doc["actions"][1],
            serde_json::json!({
                "name": shortcut.script.name,
                "sourceId": shortcut.source_id,
                "source": {"type": "shortcut", "chord": "Ctrl+Home"}
            })
        );
        let imported = read_package(&path)?;
        assert_eq!(imported[1].script, shortcut.script);
        assert!(imported[1].attachment.is_none());

        for (version, field) in [
            (1, None),
            (2, Some("workingDirectory")),
            (2, Some("elevated")),
        ] {
            let mut altered = doc.clone();
            altered["version"] = version.into();
            if let Some(field) = field {
                altered["actions"][1][field] = serde_json::Value::Null;
            }
            let bytes = serde_json::to_vec(&altered)?;
            atomic_write(&path, |f| {
                archive::write(
                    f,
                    std::iter::once(("manifest.json".into(), bytes.as_slice())),
                )
            })?;
            assert!(read_package(&path).is_err());
        }
        Ok(())
    }
}
