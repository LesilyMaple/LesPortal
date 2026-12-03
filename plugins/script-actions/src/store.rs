use crate::model::{Profile, Script};
use crate::ui::Entry;
use lesportal_protocol::{MAX_SCRIPT_ITEMS, ScriptCatalogItem};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fs::File, io, path::PathBuf};
use tempfile::NamedTempFile;
use uuid::Uuid;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Library {
    scripts: Vec<Entry>,
    profiles: Vec<Profile>,
}

pub struct Store {
    directory: PathBuf,
    library: Library,
}

impl Store {
    pub fn open(directory: PathBuf) -> io::Result<Self> {
        let library: Library = match File::open(directory.join("scripts-v1.json")) {
            Ok(file) => serde_json::from_reader(file)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Library::default(),
            Err(error) => return Err(error),
        };
        let mut ids = HashSet::new();
        if library.scripts.len() > MAX_SCRIPT_ITEMS
            || library.scripts.iter().any(|entry| {
                entry.revision == 0
                    || !Uuid::try_parse(&entry.id).is_ok_and(|id| id.to_string() == entry.id)
                    || !ids.insert(&entry.id)
                    || entry.script.validate().is_err()
            })
        {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "脚本库格式错误"));
        }
        Ok(Self { directory, library })
    }

    pub fn catalog(&self) -> Vec<ScriptCatalogItem> {
        self.library
            .scripts
            .iter()
            .map(|e| ScriptCatalogItem {
                script_id: e.id.clone(),
                revision: e.revision,
                name: e.script.name.clone(),
            })
            .collect()
    }

    pub fn entries(&self) -> Vec<Entry> {
        self.library.scripts.clone()
    }

    pub fn profiles(&self) -> Vec<Profile> {
        self.library.profiles.clone()
    }

    pub fn resolve(&self, id: &str, revision: u64) -> Option<&Script> {
        self.library
            .scripts
            .iter()
            .find(|e| e.id == id && e.revision == revision)
            .map(|e| &e.script)
    }

    fn commit(&mut self, library: Library) -> io::Result<()> {
        let mut file = NamedTempFile::new_in(&self.directory)?;
        serde_json::to_writer(file.as_file_mut(), &library)?;
        file.as_file().sync_all()?;
        file.persist(self.directory.join("scripts-v1.json"))?;
        self.library = library;
        Ok(())
    }

    pub fn save(
        &mut self,
        id: Option<String>,
        revision: u64,
        mut script: Script,
    ) -> io::Result<(String, u64)> {
        script.name = script.name.trim().to_owned();
        script.validate().map_err(io::Error::other)?;
        crate::runner::pin_interpreter(&mut script);
        let mut next = self.library.clone();
        if let Some(profile) = &script.profile {
            next.profiles.retain(|p| p.name != profile.name);
            next.profiles.push(profile.clone());
        }
        let saved = if let Some(id) = id {
            let entry = next
                .scripts
                .iter_mut()
                .find(|e| e.id == id && e.revision == revision)
                .ok_or_else(|| io::Error::other("动作已修改或删除，请重新选择动作。"))?;
            if entry.script == script {
                return Ok((id, revision));
            }
            entry.revision = revision
                .checked_add(1)
                .ok_or_else(|| io::Error::other("版本号已用尽。"))?;
            entry.script = script;
            (id, entry.revision)
        } else {
            if next.scripts.len() >= MAX_SCRIPT_ITEMS {
                return Err(io::Error::other(format!(
                    "最多可保存 {MAX_SCRIPT_ITEMS} 条脚本动作。"
                )));
            }
            let id = Uuid::new_v4().to_string();
            next.scripts.push(Entry {
                id: id.clone(),
                revision: 1,
                script,
            });
            (id, 1)
        };
        self.commit(next)?;
        Ok(saved)
    }

    pub fn delete(&mut self, id: &str, revision: u64) -> io::Result<()> {
        let mut next = self.library.clone();
        let index = next
            .scripts
            .iter()
            .position(|e| e.id == id && e.revision == revision)
            .ok_or_else(|| io::Error::other("动作已修改或删除，请重新选择动作。"))?;
        next.scripts.remove(index);
        self.commit(next)
    }
}
