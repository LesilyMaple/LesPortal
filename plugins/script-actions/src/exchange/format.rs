use super::{
    Attachment, Candidate, ExportItem, MAX_MANIFEST_BYTES, MAX_TOTAL_BYTES, archive, atomic_write,
    invalid, native,
};
use crate::model::{Interpreter, Passing, Profile, RunMode, Script, Source};
use lesportal_protocol::MAX_SCRIPT_ITEMS;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    io::{self, Write},
    path::Path,
};
use uuid::Uuid;

const FORMAT: &str = "lesportal.script-actions";
const VERSION: u16 = 1;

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
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    shell_unset: bool,
    name: String,
    mode: RunMode,
    elevated: bool,
    arguments: Vec<String>,
    working_directory: String,
    source: Payload,
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
enum Payload {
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
        Ok(Self {
            source_id: item.source_id.clone(),
            shell_unset: item.shell_unset,
            name: s.name.clone(),
            mode: s.mode,
            elevated: s.elevated,
            arguments: s.arguments.clone(),
            working_directory: s.working_directory.clone(),
            source,
        })
    }

    fn candidate(
        self,
        archive: &mut archive::Archive,
        remaining: &mut usize,
        names: &mut HashSet<String>,
    ) -> io::Result<Candidate> {
        let mut script = Script {
            name: self.name,
            mode: self.mode,
            elevated: self.elevated,
            arguments: self.arguments,
            working_directory: self.working_directory,
            ..Default::default()
        };
        let mut file = None;
        match self.source {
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
        Ok(Candidate {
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
    if header.format != FORMAT || header.version != u64::from(VERSION) {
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
        out.push(a.candidate(&mut zip, budget, &mut names)?);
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
    let mut manifest = ManifestBytes(Vec::new());
    write!(
        manifest,
        "{{\"format\":\"{FORMAT}\",\"version\":{VERSION},\"actions\":["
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
        serde_json::to_writer(&mut manifest, &Action::build(item)?)?;
    }
    manifest.write_all(b"]}")?;
    if manifest.0.len() > MAX_TOTAL_BYTES - total {
        return Err(invalid("动作包总量超过 64 MiB。"));
    }
    atomic_write(path, |f| {
        archive::write(
            f,
            std::iter::once(("manifest.json".into(), manifest.0.as_slice())).chain(members),
        )
    })
}
