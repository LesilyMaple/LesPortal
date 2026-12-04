use super::{assets::ManagedFile, *};
use crate::{
    exchange::{self, Attachment, Candidate, ExportItem},
    model::{Interpreter, Source},
};
use sha2::{Digest, Sha256};
use std::path::Path;

mod resolution;
use resolution::{apply_repairs, file_location, portable, propose};
pub(super) use resolution::{
    choose_profile, needs_explicit_probe, requirements, validate_definition,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportKind {
    New,
    Identical,
    Conflict,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportDisposition {
    Add,
    Skip,
    Update,
    Copy,
}

#[derive(Clone, Debug)]
pub struct ImportDecision {
    pub disposition: ImportDisposition,
    pub target_path: Option<String>,
    pub working_directory: Option<String>,
    pub interpreter: Option<Interpreter>,
    pub interpreter_path: Option<String>,
    pub distribution: Option<String>,
}
#[derive(Clone, Debug)]
pub struct AttachmentInfo {
    pub name: String,
    pub size: usize,
    pub preview: String,
}

#[derive(Clone, Debug)]
pub struct ImportRow {
    pub incoming: Script,
    pub proposed: Script,
    pub existing: Option<Entry>,
    pub kind: ImportKind,
    pub issues: Vec<String>,
    pub attachment: Option<AttachmentInfo>,
    pub attachment_changed: bool,
    pub can_adopt_attachment: bool,
    pub needs_shell_choice: bool,
    target_unset: bool,
}

impl ImportRow {
    pub fn default_decision(&self) -> ImportDecision {
        ImportDecision {
            disposition: if self.kind == ImportKind::New {
                ImportDisposition::Add
            } else {
                ImportDisposition::Skip
            },
            target_path: None,
            working_directory: None,
            interpreter: None,
            interpreter_path: None,
            distribution: None,
        }
    }
}

pub struct ImportPlan {
    pub rows: Vec<ImportRow>,
    candidates: Vec<Candidate>,
    fingerprints: Vec<String>,
}
#[derive(Default, Debug)]
pub struct ImportSummary {
    pub added: usize,
    pub updated: usize,
    pub skipped: usize,
    pub pending: usize,
    pub selected: Option<String>,
}

fn fingerprint(
    script: &Script,
    attachment: Option<&Attachment>,
    shell_unset: bool,
) -> io::Result<String> {
    let mut script = portable(script);
    if let Some(file) = attachment {
        script.path.clone_from(&file.filename);
    }
    let mut hash = Sha256::new();
    let json = serde_json::to_vec(&script)?;
    hash.update((json.len() as u64).to_le_bytes());
    hash.update(json);
    hash.update([u8::from(shell_unset)]);
    if let Some(file) = attachment {
        hash.update(&file.bytes);
    }
    Ok(format!("{hash:x}", hash = hash.finalize()))
}

fn file_preview(file: &Attachment) -> String {
    const LIMIT: usize = 8192;
    let bytes = &file.bytes;
    let truncated = bytes.len() > LIMIT;
    let sample = &bytes[..bytes.len().min(LIMIT)];
    let mut text = if sample.starts_with(&[0xff, 0xfe, 0x00, 0x00])
        || sample.starts_with(&[0x00, 0x00, 0xfe, 0xff])
    {
        let little = sample[0] == 0xff;
        sample[4..]
            .chunks_exact(4)
            .map(|v| {
                let bytes = [v[0], v[1], v[2], v[3]];
                let n = if little {
                    u32::from_le_bytes(bytes)
                } else {
                    u32::from_be_bytes(bytes)
                };
                char::from_u32(n).unwrap_or(char::REPLACEMENT_CHARACTER)
            })
            .collect()
    } else if let Some(body) = sample
        .strip_prefix(&[0xff, 0xfe])
        .or_else(|| sample.strip_prefix(&[0xfe, 0xff]))
    {
        let le = sample[0] == 0xff;
        let words = body
            .chunks_exact(2)
            .map(|v| {
                if le {
                    u16::from_le_bytes([v[0], v[1]])
                } else {
                    u16::from_be_bytes([v[0], v[1]])
                }
            })
            .collect::<Vec<_>>();
        String::from_utf16_lossy(&words)
    } else {
        let sample = sample.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(sample);
        match std::str::from_utf8(sample) {
            Ok(text) if !text.contains('\0') => text.to_owned(),
            Err(e) if truncated && e.error_len().is_none() => {
                String::from_utf8_lossy(&sample[..e.valid_up_to()]).into_owned()
            }
            _ => {
                return format!(
                    "无法按 UTF-8 或带 BOM 的 UTF-16、UTF-32 预览。将原样导入 {} 字节。",
                    bytes.len()
                );
            }
        }
    };
    if truncated {
        text.push_str("\n…（预览已截断，导入时保留完整文件）");
    }
    text
}

impl Store {
    fn source_entry(&self, id: &str) -> Option<&Entry> {
        self.library.scripts.iter().find(|e| {
            self.library
                .origins
                .get(&e.id)
                .map_or(e.id.as_str(), |o| o.portable_id.as_str())
                == id
        })
    }

    pub fn plan_import(&self, candidates: Vec<Candidate>) -> io::Result<ImportPlan> {
        if candidates.is_empty() || candidates.len() > MAX_SCRIPT_ITEMS {
            return Err(io::Error::other("请选择 1 至 1024 条动作。"));
        }
        let mut seen = HashSet::new();
        let mut profiles = self.library.profiles.clone();
        let mut rows = Vec::with_capacity(candidates.len());
        let mut fingerprints = Vec::with_capacity(candidates.len());
        for c in &candidates {
            if let Some(id) = &c.source_id
                && (!valid_id(id) || !seen.insert(id))
            {
                return Err(io::Error::other(
                    "本批次包含无效或重复的来源标识，请分别选择动作包。",
                ));
            }
            if let Some(file) = &c.attachment
                && (c.script.source != Source::File
                    || exchange::check_filename(&file.filename).is_err())
            {
                return Err(io::Error::other("附件名称无效或不属于脚本文件动作。"));
            }
            validate_definition(&c.script, true)?;
            let digest = fingerprint(&c.script, c.attachment.as_ref(), c.shell_unset)?;
            let stored = c.source_id.as_ref().and_then(|id| self.source_entry(id));
            let origin = stored.and_then(|e| self.library.origins.get(&e.id));
            let existing = stored.map(|e| self.materialize(e));
            let (mut proposed, needs_shell_choice) =
                propose(c, existing.as_ref(), origin, &mut profiles);
            let approved = origin.map_or(&[][..], |o| o.approved_paths.as_slice());
            let target_unset = proposed.source == Source::File
                && c.attachment.is_none()
                && !Path::new(&proposed.path).is_absolute()
                && !(proposed.interpreter == Interpreter::Wsl && proposed.path.starts_with('/'))
                && origin.is_none_or(|o| {
                    o.target_unset || o.path != c.script.path || o.managed.is_some()
                });
            let issues = requirements(
                &mut proposed,
                c.attachment.is_some(),
                needs_shell_choice,
                target_unset,
                approved,
            );
            let mut local_hash = None;
            let mut attachment_changed = false;
            if let (Some(local), Some(file)) = (stored, &c.attachment) {
                let incoming = format!("{:x}", Sha256::digest(&file.bytes));
                if let Some(managed) = origin.and_then(|o| o.managed.as_ref()) {
                    attachment_changed = managed.digest != incoming
                        || !exchange::read_attachment(&managed.path(&self.directory))
                            .is_ok_and(|a| a.bytes == file.bytes);
                } else if file_location(&local.script)
                    .as_ref()
                    .is_some_and(|p| resolution::may_read_local(p))
                {
                    let src = self.export_item(&local.id, local.revision, true).ok();
                    attachment_changed = !src
                        .as_ref()
                        .and_then(|x| x.attachment.as_ref())
                        .is_some_and(|a| a.bytes == file.bytes);
                    local_hash = src.and_then(|s| {
                        fingerprint(&s.script, s.attachment.as_ref(), s.shell_unset).ok()
                    });
                } else {
                    attachment_changed = true;
                }
            }
            let kind = match stored {
                None => ImportKind::New,
                Some(_)
                    if !attachment_changed
                        && origin.and_then(|o| o.fingerprint.as_ref()) == Some(&digest) =>
                {
                    ImportKind::Identical
                }
                Some(entry) => {
                    let local_hash = local_hash.or_else(|| {
                        if c.attachment.is_some() {
                            return None;
                        }
                        self.export_item(&entry.id, entry.revision, false)
                            .ok()
                            .and_then(|s| fingerprint(&s.script, None, s.shell_unset).ok())
                    });
                    let equal = local_hash.as_ref() == Some(&digest);
                    if equal {
                        ImportKind::Identical
                    } else {
                        ImportKind::Conflict
                    }
                }
            };
            let can_adopt_attachment = c.attachment.is_some()
                && stored.is_some_and(|e| e.script.source == Source::File)
                && origin.is_none_or(|o| o.managed.is_none());
            rows.push(ImportRow {
                can_adopt_attachment,
                incoming: c.script.clone(),
                proposed,
                existing,
                kind,
                issues,
                needs_shell_choice,
                attachment_changed,
                target_unset,
                attachment: c.attachment.as_ref().map(|f| AttachmentInfo {
                    name: f.filename.clone(),
                    size: f.bytes.len(),
                    preview: file_preview(f),
                }),
            });
            fingerprints.push(digest);
        }
        Ok(ImportPlan {
            rows,
            candidates,
            fingerprints,
        })
    }

    pub fn apply_import(
        &mut self,
        plan: &ImportPlan,
        decisions: Vec<ImportDecision>,
    ) -> io::Result<ImportSummary> {
        if decisions.len() != plan.rows.len() {
            return Err(io::Error::other("导入选择与预览不一致，请重新预览。"));
        }
        let mut next = (*self.library).clone();
        let mut files = Vec::new();
        let mut summary = ImportSummary::default();
        for (((row, c), fingerprint), choice) in plan
            .rows
            .iter()
            .zip(&plan.candidates)
            .zip(&plan.fingerprints)
            .zip(decisions)
        {
            let op = choice.disposition;
            if op == ImportDisposition::Skip {
                summary.skipped += 1;
                continue;
            }
            if !matches!(
                (row.kind, op),
                (ImportKind::New, ImportDisposition::Add)
                    | (
                        ImportKind::Conflict,
                        ImportDisposition::Update | ImportDisposition::Copy
                    )
                    | (ImportKind::Identical, ImportDisposition::Copy)
            ) && !(row.kind == ImportKind::Identical
                && row.can_adopt_attachment
                && op == ImportDisposition::Update)
            {
                return Err(io::Error::other("本行导入操作不适用，请重新预览。"));
            }
            let current = c.source_id.as_ref().and_then(|id| self.source_entry(id));
            if current.map(|e| (&e.id, e.revision))
                != row.existing.as_ref().map(|e| (&e.id, e.revision))
            {
                return Err(io::Error::other("预览中的动作已修改或删除，请重新预览。"));
            }
            let (id, revision) = if op == ImportDisposition::Update {
                let local = current.ok_or_else(|| io::Error::other("更新目标已不存在。"))?;
                (
                    local.id.clone(),
                    local
                        .revision
                        .checked_add(1)
                        .ok_or_else(|| io::Error::other("版本号已用尽。"))?,
                )
            } else {
                if next.scripts.len() >= MAX_SCRIPT_ITEMS {
                    return Err(io::Error::other("本批导入将超过 1024 条动作上限。"));
                }
                (Uuid::new_v4().to_string(), 1)
            };
            let mut script = row.proposed.clone();
            let shell_unset = apply_repairs(&mut script, c, &choice, row.needs_shell_choice)?;
            if script.interpreter == Interpreter::Custom
                && script.source != Source::Program
                && let Some(profile) = script.profile.as_mut()
            {
                choose_profile(profile, &mut next.profiles);
            }
            let managed = if let Some(attachment) = &c.attachment {
                let (managed, slot) = ManagedFile::stage(&self.directory, attachment)?;
                script.path.clone_from(&managed.filename);
                files.push(slot);
                Some(managed)
            } else {
                None
            };
            validate_definition(&script, true)?;
            let mut approved_paths = current
                .and_then(|e| self.library.origins.get(&e.id))
                .map(|o| o.approved_paths.clone())
                .unwrap_or_default();
            for path in [
                &choice.target_path,
                &choice.working_directory,
                &choice.interpreter_path,
            ]
            .into_iter()
            .flatten()
            {
                if needs_explicit_probe(Path::new(path)) && !approved_paths.contains(path) {
                    approved_paths.push(path.clone());
                }
            }
            let target_unset = row.target_unset && choice.target_path.is_none();
            let pending = requirements(
                &mut script,
                managed.is_some(),
                shell_unset,
                target_unset,
                &approved_paths,
            );
            let entry = Entry {
                id: id.clone(),
                revision,
                script,
                pending,
            };
            if !entry.pending.is_empty() {
                summary.pending += 1;
            }
            if let Some(old) = next.scripts.iter_mut().find(|e| e.id == id) {
                *old = entry;
                summary.updated += 1;
            } else {
                next.scripts.push(entry);
                summary.added += 1;
            }
            let portable_id = if op == ImportDisposition::Copy {
                id.clone()
            } else {
                c.source_id.clone().unwrap_or_else(|| id.clone())
            };
            next.origins.insert(
                id.clone(),
                ImportOrigin {
                    portable_id,
                    fingerprint: Some(fingerprint.clone()),
                    name: c.script.name.clone(),
                    path: c.script.path.clone(),
                    working_directory: c.script.working_directory.clone(),
                    shell_unset,
                    target_unset,
                    approved_paths,
                    managed,
                },
            );
            summary.selected.get_or_insert(id);
        }
        if summary.added + summary.updated > 0 {
            self.commit(next)?;
            for file in files {
                let _ = file.keep();
            }
        }
        Ok(summary)
    }

    pub fn validate_export_destination(&self, path: &Path) -> io::Result<()> {
        let standard = std::fs::canonicalize(&self.directory)?;
        // Host stores the original standard/ and subsequent generations/<UUID>/standard/
        // below the same plugin-private tree. A moved portable installation resolves anew.
        let mut private = standard.as_path();
        if standard
            .file_name()
            .is_some_and(|v| v.eq_ignore_ascii_case("standard"))
            && let Some(data) = standard.parent()
        {
            let plugin_hash = |p: &Path| {
                p.file_name().and_then(|v| v.to_str()).is_some_and(|name| {
                    name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit())
                })
            };
            if plugin_hash(data) {
                private = data;
            }
            if data
                .file_name()
                .and_then(|v| v.to_str())
                .is_some_and(valid_id)
                && let Some(generations) = data.parent()
                && generations
                    .file_name()
                    .is_some_and(|v| v.eq_ignore_ascii_case("generations"))
                && let Some(root) = generations.parent()
                && plugin_hash(root)
            {
                private = root;
            }
        }
        let inside = |p: &Path| {
            p.ancestors()
                .any(|a| a.as_os_str().eq_ignore_ascii_case(private.as_os_str()))
        };
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| io::Error::other("请选择完整的导出目的地。"))?;
        let resolved_parent = std::fs::canonicalize(parent)?;
        let resolved_target = match std::fs::symlink_metadata(path) {
            Ok(_) => Some(std::fs::canonicalize(path)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        if inside(&resolved_parent) || resolved_target.as_deref().is_some_and(inside) {
            return Err(io::Error::other("请选择插件私有数据目录以外的导出位置。"));
        }
        Ok(())
    }

    pub fn export_item(
        &self,
        id: &str,
        revision: u64,
        include_file: bool,
    ) -> io::Result<ExportItem> {
        let e = self
            .library
            .scripts
            .iter()
            .find(|e| e.id == id && e.revision == revision)
            .ok_or_else(|| io::Error::other("导出目标已修改或删除，请重新选择。"))?;
        let origin = self.library.origins.get(id);
        let mut script = portable(&e.script);
        let mut attachment = None;
        if script.source == Source::File {
            if let Some(managed) = origin.and_then(|o| o.managed.as_ref()) {
                if include_file {
                    attachment = Some(exchange::read_attachment(&managed.path(&self.directory))?);
                }
                // The local data-generation path is private to this installation.
                let hint = &origin.unwrap().path;
                let portable_hint =
                    Path::new(hint).is_absolute() && !self.is_managed_path(Path::new(hint));
                if portable_hint {
                    script.path.clone_from(hint);
                } else {
                    script.path.clone_from(&managed.filename);
                }
            } else if include_file {
                let path = file_location(&script).ok_or_else(|| {
                    io::Error::other("无法直接读取发行版内的脚本。请重新定位到可读取的 Windows 文件，或仅导出路径引用。")
                })?;
                attachment = Some(exchange::read_attachment(&path)?);
            }
        }
        let source_id = origin.map_or(id, |o| o.portable_id.as_str()).to_owned();
        Ok(ExportItem {
            shell_unset: origin.is_some_and(|o| o.shell_unset),
            source_id,
            script,
            attachment,
        })
    }

    fn is_managed_path(&self, path: &Path) -> bool {
        path.starts_with(self.directory.join("managed-scripts"))
            || path.ancestors().any(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("asset-"))
                    && p.parent()
                        .and_then(|parent| parent.file_name())
                        .is_some_and(|name| name.eq_ignore_ascii_case("managed-scripts"))
            })
    }
}
