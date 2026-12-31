mod assets;
mod collection;
#[cfg(all(windows, test))]
mod collection_tests;
mod icons;
pub mod imports;
mod references;

use crate::model::{Profile, Script, Source};
use crate::ui::Entry;
use assets::ManagedFile;
use lesportal_protocol::{MAX_SCRIPT_ITEMS, ScriptCatalogItem};
use lesportal_ui::{IconHistory, ScriptIconChange, ScriptIconSnapshot};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs::File,
    io,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tempfile::NamedTempFile;
use uuid::Uuid;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ImportOrigin {
    portable_id: String,
    fingerprint: Option<String>,
    name: String,
    path: String,
    working_directory: String,
    #[serde(default)]
    shell_unset: bool,
    #[serde(default)]
    target_unset: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    approved_paths: Vec<String>,
    #[serde(default)]
    managed: Option<ManagedFile>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Library {
    scripts: Vec<Entry>,
    profiles: Vec<Profile>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    origins: BTreeMap<String, ImportOrigin>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    retired: BTreeMap<String, ManagedFile>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    icon_changes: BTreeMap<String, ScriptIconChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    icon_history: Option<IconHistory>,
}

#[derive(Clone)]
pub struct Store {
    directory: PathBuf,
    // The Host may pass a path below a user-selected junction. Pin its initial physical location.
    collection_root: Option<PathBuf>,
    library: Arc<Library>,
    // Only the Host persists committed icons. Workers see the snapshot they started with.
    pub icons: Arc<ScriptIconSnapshot>,
    // Acknowledged edits are retired in memory even if replacing the file
    // fails. The next successful library write also persists that cleanup.
    pub needs_icon_cleanup: bool,
    references: Arc<references::References>,
    // Content mismatches are reconsidered after a user edit, never on a lock-retry timer.
    preserved: Arc<HashSet<String>>,
    // Read workers plan on snapshots. Only the latest writer may replace the library.
    generation: u64,
    current: Arc<Mutex<u64>>,
}

fn valid_id(s: &str) -> bool {
    Uuid::try_parse(s).is_ok_and(|id| id.to_string() == s)
}

impl Store {
    pub fn open(directory: PathBuf) -> io::Result<Self> {
        let library: Library = match File::open(directory.join("scripts-v1.json")) {
            Ok(file) => serde_json::from_reader(file)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Library::default(),
            Err(error) => return Err(error),
        };
        let mut ids = HashSet::new();
        let mut origins = HashSet::new();
        if library.scripts.len() > MAX_SCRIPT_ITEMS {
            return Err(io::Error::other("脚本库超过动作数量上限。"));
        }
        for entry in &library.scripts {
            let origin = library.origins.get(&entry.id);
            let portable = origin.map_or(&entry.id, |o| &o.portable_id);
            if entry.revision == 0
                || !valid_id(&entry.id)
                || !ids.insert(&entry.id)
                || !valid_id(portable)
                || !origins.insert(portable)
                || (entry.script.source == Source::Shortcut
                    && (!entry.pending.is_empty()
                        || origin.is_some_and(|o| o.shell_unset || o.target_unset)))
                || origin
                    .and_then(|o| o.managed.as_ref())
                    .is_some_and(|m| !m.valid() || entry.script.source == Source::Shortcut)
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "脚本库身份或文件引用无效。",
                ));
            }
            imports::validate_definition(
                &entry.script,
                origin.is_some() && !entry.pending.is_empty(),
            )?;
        }
        if library.origins.keys().any(|id| !ids.contains(id)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "脚本来源与动作目录不一致。",
            ));
        }
        if library.icon_changes.keys().any(|id| !ids.contains(id)) {
            return Err(io::Error::other("待同步图标与动作目录不一致。"));
        }
        if library
            .retired
            .iter()
            .any(|(slot, f)| !f.generated() || slot != &f.slot)
        {
            return Err(io::Error::other("脚本库的旧副本登记无效。"));
        }
        let references = Arc::new(references::References::new(&library));
        let collection_root = collection::physical_root(&directory)
            .inspect_err(|e| {
                crate::diagnostics::record(None, "ASSET_GC_ROOT_OPEN", e.raw_os_error(), None, None)
            })
            .ok();
        Ok(Self {
            directory,
            collection_root,
            references,
            preserved: Arc::default(),
            library: Arc::new(library),
            icons: Arc::default(),
            needs_icon_cleanup: false,
            generation: 0,
            current: Arc::default(),
        })
    }

    pub fn catalog(&self) -> Vec<ScriptCatalogItem> {
        self.library
            .scripts
            .iter()
            .map(|e| ScriptCatalogItem {
                script_id: e.id.clone(),
                revision: e.revision,
                name: e.script.name.clone(),
                source_icon: Some(e.script.source.icon().into()),
                chord: e.script.chord,
            })
            .collect()
    }

    fn materialize(&self, entry: &Entry) -> Entry {
        let mut out = entry.clone();
        if let Some(file) = self
            .library
            .origins
            .get(&entry.id)
            .and_then(|o| o.managed.as_ref())
        {
            out.script.path = file.path(&self.directory).to_string_lossy().into_owned();
        }
        out
    }

    pub fn entries(&self) -> Vec<Entry> {
        self.library
            .scripts
            .iter()
            .map(|entry| self.materialize(entry))
            .collect()
    }

    pub fn profiles(&self) -> Vec<Profile> {
        self.library.profiles.clone()
    }

    pub fn for_execution(&self, id: &str, revision: u64) -> Result<Option<Script>, String> {
        let Some(entry) = self
            .library
            .scripts
            .iter()
            .find(|e| e.id == id && e.revision == revision)
        else {
            return Ok(None);
        };
        if !entry.pending.is_empty() {
            return Err("此动作待配置，请在脚本管理窗口中补全本机运行环境或路径。".into());
        }
        Ok(Some(self.materialize(entry).script))
    }

    fn commit(&mut self, mut library: Library) -> io::Result<()> {
        if let Some(history) = &mut library.icon_history {
            history.normalize();
        }
        icons::check_transfer_size(&library)?;
        // A provenance record is committed in the same replacement that removes its last owner.
        // Historical directories without an index record can never enter this collection.
        let live: HashSet<_> = library
            .origins
            .values()
            .filter_map(|o| o.managed.as_ref().map(|f| &f.slot))
            .collect();
        for old in self
            .library
            .origins
            .values()
            .filter_map(|o| o.managed.as_ref())
        {
            if old.generated() && !live.contains(&old.slot) {
                library
                    .retired
                    .entry(old.slot.clone())
                    .or_insert_with(|| old.clone());
            }
        }
        let lock = Arc::clone(&self.current);
        let mut current = lock
            .lock()
            .map_err(|_| io::Error::other("脚本库写入状态异常。"))?;
        self.publish(library, &mut current)?;
        self.preserved = Arc::default();
        Ok(())
    }

    fn publish(&mut self, library: Library, current: &mut u64) -> io::Result<()> {
        if *current != self.generation {
            return Err(io::Error::other("脚本库已修改，请重新打开预览。"));
        }
        let generation = self
            .generation
            .checked_add(1)
            .ok_or_else(|| io::Error::other("脚本库版本号已用尽。"))?;
        let mut file = NamedTempFile::new_in(&self.directory)?;
        serde_json::to_writer(file.as_file_mut(), &library)?;
        file.as_file().sync_all()?;
        file.persist(self.directory.join("scripts-v1.json"))?;
        self.needs_icon_cleanup = false;
        self.references = Arc::new(references::References::new(&library));
        self.library = Arc::new(library);
        self.generation = generation;
        *current = generation;
        Ok(())
    }

    pub fn save_configured(
        &mut self,
        id: Option<String>,
        revision: u64,
        mut script: Script,
        shell_confirmed: bool,
        assigned_id: Option<Uuid>,
        icon: Option<ScriptIconChange>,
        history: Option<IconHistory>,
    ) -> io::Result<(String, u64)> {
        script.name = script.name.trim().to_owned();
        let mut next = (*self.library).clone();
        let (saved_id, rev) = if let Some(id) = id {
            let entry = next
                .scripts
                .iter_mut()
                .find(|e| e.id == id && e.revision == revision)
                .ok_or_else(|| io::Error::other("动作已修改或删除，请重新选择动作。"))?;
            if (icon.is_some() || history.is_some())
                && !shell_confirmed
                && self.materialize(entry).script == script
            {
                self.stage_icon(&mut next, &id, icon)?;
                if history.is_some() {
                    next.icon_history = history;
                }
                self.commit(next)?;
                return Ok((id, revision));
            }
            let mut pending = Vec::new();
            if let Some(origin) = next.origins.get_mut(&id) {
                if script.interpreter == crate::model::Interpreter::Custom
                    && let Some(profile) = script.profile.as_mut()
                {
                    imports::choose_profile(profile, &mut next.profiles);
                }
                if script.source == Source::Shortcut {
                    origin.approved_paths.clear();
                    origin.path.clear();
                    origin.working_directory.clear();
                }
                if entry.script.path != script.path || script.source != crate::model::Source::File {
                    origin.target_unset = false;
                }
                for (old, new) in [
                    (&entry.script.path, &script.path),
                    (&entry.script.working_directory, &script.working_directory),
                    (
                        &entry.script.interpreter_path.clone().unwrap_or_default(),
                        &script.interpreter_path.clone().unwrap_or_default(),
                    ),
                ] {
                    if old != new
                        && imports::needs_explicit_probe(std::path::Path::new(new))
                        && !origin.approved_paths.contains(new)
                    {
                        origin.approved_paths.push(new.clone());
                    }
                }
                if (shell_confirmed
                    && matches!(
                        script.interpreter,
                        crate::model::Interpreter::GitBash | crate::model::Interpreter::Wsl
                    ))
                    || script.source != crate::model::Source::File
                {
                    origin.shell_unset = false;
                }
                if let Some(managed) = &origin.managed {
                    if script.source == crate::model::Source::File
                        && PathBuf::from(&script.path) == managed.path(&self.directory)
                    {
                        script.path.clone_from(&managed.filename);
                    } else {
                        origin.managed = None;
                    }
                }
                // Names, local paths, chosen executables and working folders are local bindings.
                // A changed command, its arguments or its privilege level must still conflict.
                if script.source != entry.script.source
                    || script.chord != entry.script.chord
                    || script.body != entry.script.body
                    || script.arguments != entry.script.arguments
                    || script.elevated != entry.script.elevated
                    || script.mode != entry.script.mode
                    || (entry.pending.is_empty() && script.interpreter != entry.script.interpreter)
                    || (entry.pending.is_empty()
                        && script
                            .profile
                            .as_ref()
                            .map(|p| (&p.arguments, &p.passing, &p.extension))
                            != entry
                                .script
                                .profile
                                .as_ref()
                                .map(|p| (&p.arguments, &p.passing, &p.extension)))
                {
                    origin.fingerprint = None;
                }
                imports::validate_definition(&script, true)?;
                pending = imports::requirements(
                    &mut script,
                    origin.managed.is_some(),
                    origin.shell_unset,
                    origin.target_unset,
                    &origin.approved_paths,
                );
            } else {
                script.validate().map_err(io::Error::other)?;
                crate::runner::pin_interpreter(&mut script);
            }
            if entry.script == script && entry.pending == pending {
                if icon.is_some() || history.is_some() {
                    self.stage_icon(&mut next, &id, icon)?;
                    if history.is_some() {
                        next.icon_history = history;
                    }
                    self.commit(next)?;
                }
                return Ok((id, revision));
            }
            entry.revision = revision
                .checked_add(1)
                .ok_or_else(|| io::Error::other("版本号已用尽。"))?;
            entry.script = script.clone();
            entry.pending = pending;
            (id, entry.revision)
        } else {
            script.validate().map_err(io::Error::other)?;
            crate::runner::pin_interpreter(&mut script);
            if next.scripts.len() >= MAX_SCRIPT_ITEMS {
                return Err(io::Error::other(format!(
                    "最多可保存 {MAX_SCRIPT_ITEMS} 条脚本动作。"
                )));
            }
            let id = assigned_id.unwrap_or_else(Uuid::new_v4).to_string();
            if next.scripts.iter().any(|e| e.id == id) {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "新动作标识已占用，请重新保存。",
                ));
            }
            next.scripts.push(Entry {
                id: id.clone(),
                revision: 1,
                script: script.clone(),
                pending: vec![],
            });
            (id, 1)
        };
        if let Some(profile) = &script.profile {
            next.profiles.retain(|p| p.name != profile.name);
            next.profiles.push(profile.clone());
        }
        self.stage_icon(&mut next, &saved_id, icon)?;
        if history.is_some() {
            next.icon_history = history;
        }
        self.commit(next)?;
        Ok((saved_id, rev))
    }

    pub fn delete(&mut self, id: &str, revision: u64) -> io::Result<()> {
        let mut next = (*self.library).clone();
        let index = next
            .scripts
            .iter()
            .position(|e| e.id == id && e.revision == revision)
            .ok_or_else(|| io::Error::other("动作已修改或删除，请重新选择动作。"))?;
        next.scripts.remove(index);
        next.origins.remove(id);
        next.icon_changes.remove(id);
        self.commit(next)
    }
}
