use crate::bridge::Status;
use lesportal_protocol::clipboard::ClipboardPrivacy;
use serde_json::json;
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

pub struct Preferences {
    pub paused: bool,
    pub auto_paste: bool,
    pub privacy: ClipboardPrivacy,
}

// Preserve stored exclusions from v2. New profiles and v1 profiles keep
// their original capture policy and the two basic preference fields.
fn basic_rules() -> ClipboardPrivacy {
    ClipboardPrivacy {
        password_managers: false,
        ..ClipboardPrivacy::default()
    }
}

impl Preferences {
    pub fn load(directory: &Path) -> io::Result<Self> {
        let bytes = match fs::read(directory.join("preferences.json")) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(Self {
                    paused: false,
                    auto_paste: true,
                    privacy: basic_rules(),
                });
            }
            Err(e) => return Err(e),
        };
        let mut value = lesportal_protocol::parse_json(&bytes)?;
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "设置文件不兼容或损坏");
        let privacy = match value["version"].as_u64() {
            Some(1) if value.get("privacy").is_none() => basic_rules(),
            Some(2) => {
                let privacy: ClipboardPrivacy =
                    serde_json::from_value(value["privacy"].take()).map_err(|_| invalid())?;
                privacy.validate().map_err(|_| invalid())?;
                privacy
            }
            _ => return Err(invalid()),
        };
        Ok(Self {
            privacy,
            paused: value["paused"].as_bool().ok_or_else(invalid)?,
            auto_paste: value["autoPaste"].as_bool().ok_or_else(invalid)?,
        })
    }

    pub fn save(&self, directory: &Path) -> io::Result<()> {
        let mut temp = tempfile::NamedTempFile::new_in(directory)?;
        let value = if self.privacy == basic_rules() {
            json!({ "version": 1, "paused": self.paused, "autoPaste": self.auto_paste })
        } else {
            json!({
                "version": 2, "paused": self.paused, "autoPaste": self.auto_paste,
                "privacy": self.privacy,
            })
        };
        serde_json::to_writer(&mut temp, &value)?;
        temp.as_file().sync_all()?;
        temp.persist(directory.join("preferences.json"))?;
        Ok(())
    }

    pub fn status(&self, authorized: bool, listening: bool) -> Status {
        Status {
            authorized,
            listening,
            paused: self.paused,
            auto_paste: self.auto_paste,
        }
    }
}
