use serde::{Deserialize, Serialize};
use std::{env, fs::File, io, path::PathBuf};
use tempfile::NamedTempFile;

const FILE_NAME: &str = "sources-v1.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sources {
    pub ai: bool,
    pub youdao: bool,
}

fn data_directory() -> io::Result<PathBuf> {
    env::var_os("LESPORTAL_PLUGIN_DATA_DIR")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("缺少翻译插件数据目录"))
}

pub fn load() -> io::Result<Option<Sources>> {
    let path = data_directory()?.join(FILE_NAME);
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    Ok(Some(serde_json::from_reader(file)?))
}

pub fn save(sources: Sources) -> io::Result<()> {
    let directory = data_directory()?;
    let mut temporary = NamedTempFile::new_in(&directory)?;
    serde_json::to_writer(temporary.as_file_mut(), &sources)?;
    temporary.as_file().sync_all()?;
    temporary.persist(directory.join(FILE_NAME))?;
    Ok(())
}
