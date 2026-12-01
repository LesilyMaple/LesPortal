use crate::bridge::Status;
use serde_json::{Value, json};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

pub fn history_dir() -> io::Result<PathBuf> {
    env::var_os("LESPORTAL_PLUGIN_HISTORY_DIR")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("缺少便携历史目录"))
}

#[derive(Clone, Copy)]
pub struct Preferences {
    pub paused: bool,
    pub auto_paste: bool,
}

impl Preferences {
    pub fn load(directory: &Path) -> io::Result<Self> {
        let bytes = match fs::read(directory.join("preferences.json")) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(Self {
                    paused: false,
                    auto_paste: true,
                });
            }
            Err(e) => return Err(e),
        };
        let value: Value = serde_json::from_slice(&bytes)?;
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "设置文件不兼容或损坏");
        if value["version"].as_u64() != Some(1) {
            return Err(invalid());
        }
        Ok(Self {
            paused: value["paused"].as_bool().ok_or_else(invalid)?,
            auto_paste: value["autoPaste"].as_bool().ok_or_else(invalid)?,
        })
    }

    pub fn save(&self, directory: &Path) -> io::Result<()> {
        let mut temp = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer(
            &mut temp,
            &json!({
                "version": 1, "paused": self.paused, "autoPaste": self.auto_paste,
            }),
        )?;
        temp.as_file().sync_all()?;
        temp.persist(directory.join("preferences.json"))?;
        Ok(())
    }

    pub fn status(self, authorized: bool, listening: bool) -> Status {
        Status {
            authorized,
            listening,
            paused: self.paused,
            auto_paste: self.auto_paste,
        }
    }
}
