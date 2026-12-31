use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs::File,
    io::{self, Read},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
};
use tempfile::NamedTempFile;
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_DELETE, FILE_SHARE_READ, GetFileInformationByHandle,
};

const LEGACY_FILE_NAME: &str = "sources-v1.json";
const PUBLIC_FILE_NAME: &str = "sources-public-v1.json";
const READING_FILE_NAME: &str = "reading-v1.json";
const MAX_BYTES: u64 = 1024;
// Retained for older callers that check whether legacy preferences are writable.
pub const PRIVATE_SUPPORTED: bool = false;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadingPalette {
    #[default]
    SoftDark,
    StandardDark,
    SoftLight,
}

/// Reading settings are independent of the set of network destinations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ReadingPreferences {
    pub palette: ReadingPalette,
    pub focus: bool,
}

impl Default for ReadingPreferences {
    fn default() -> Self {
        Self {
            palette: ReadingPalette::default(),
            focus: true,
        }
    }
}

impl ReadingPreferences {
    pub fn load(directory: &Path) -> io::Result<Self> {
        Ok(read_preferences(directory, READING_FILE_NAME)?.unwrap_or_default())
    }

    pub fn save(self, directory: &Path) -> io::Result<()> {
        save_preferences(directory, READING_FILE_NAME, &self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Ai,
    Uapi,
    IndexTranslate,
    Qq,
    MyMemory,
}

impl Source {
    pub const DIRECTIONAL: [Self; 5] = [
        Self::Ai,
        Self::Uapi,
        Self::IndexTranslate,
        Self::Qq,
        Self::MyMemory,
    ];
    pub const ALL: [Self; 5] = Self::DIRECTIONAL;

    pub fn all(public: bool) -> &'static [Self] {
        if public { &Self::ALL } else { &[] }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sources {
    pub ai: bool,
    pub uapi: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub index_translate: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub qq: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub my_memory: bool,
}

// Only the two original shared providers may be carried over from the
// legacy file. New destinations require an explicit choice in this edition.
#[derive(Deserialize)]
struct PreviousSources {
    ai: bool,
    #[serde(default)]
    uapi: bool,
}

impl Sources {
    pub const NONE: Self = Self {
        ai: false,
        uapi: false,
        index_translate: false,
        qq: false,
        my_memory: false,
    };

    pub fn enabled(self, source: Source) -> bool {
        match source {
            Source::Ai => self.ai,
            Source::Uapi => self.uapi,
            Source::IndexTranslate => self.index_translate,
            Source::Qq => self.qq,
            Source::MyMemory => self.my_memory,
        }
    }

    pub fn set(&mut self, source: Source, enabled: bool) {
        match source {
            Source::Ai => self.ai = enabled,
            Source::Uapi => self.uapi = enabled,
            Source::IndexTranslate => self.index_translate = enabled,
            Source::Qq => self.qq = enabled,
            Source::MyMemory => self.my_memory = enabled,
        }
    }

    pub fn load(directory: &Path) -> io::Result<Self> {
        if let Some(saved) = read_preferences(directory, PUBLIC_FILE_NAME)? {
            return Ok(saved);
        }
        let Some(previous) = read_preferences::<PreviousSources>(directory, LEGACY_FILE_NAME)?
        else {
            return Ok(Self::NONE);
        };
        Ok(Self {
            ai: previous.ai,
            uapi: previous.uapi,
            ..Self::NONE
        })
    }

    pub fn load_for(directory: &Path, public: bool) -> io::Result<Self> {
        if !public {
            return Err(io::Error::other("请使用公开版翻译插件"));
        }
        Self::load(directory)
    }

    pub fn save(self, directory: &Path) -> io::Result<()> {
        save_preferences(directory, PUBLIC_FILE_NAME, &self)
    }

    pub fn save_for(self, directory: &Path, public: bool) -> io::Result<()> {
        if !public {
            return Err(io::Error::other("请使用公开版翻译插件"));
        }
        self.save(directory)
    }
}

fn read_preferences<T: DeserializeOwned>(directory: &Path, name: &str) -> io::Result<Option<T>> {
    // The Host pins the active generation's standard data directory during access.
    let file = match File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(directory.join(name))
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let meta = file.metadata()?;
    let invalid = |reason: &str| {
        let kind = if name == READING_FILE_NAME {
            "翻译阅读"
        } else {
            "翻译来源"
        };
        io::Error::new(io::ErrorKind::InvalidData, format!("{kind}配置{reason}"))
    };
    if !meta.is_file()
        || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || info.nNumberOfLinks != 1
        || meta.len() > MAX_BYTES
    {
        return Err(invalid("文件无效"));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(invalid("文件过大"));
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| invalid("格式无效"))
}

fn save_preferences(directory: &Path, name: &str, value: &impl Serialize) -> io::Result<()> {
    let mut temporary = NamedTempFile::new_in(directory)?;
    serde_json::to_writer(temporary.as_file_mut(), value)?;
    temporary.as_file().sync_all()?;
    temporary.persist(directory.join(name))?;
    Ok(())
}
