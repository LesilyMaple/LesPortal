use std::io;
use std::path::PathBuf;

/// The development distribution gives its copy of the Host a distinct entry point.
/// Both executables can live beside one another without sharing installed plugins.
pub(crate) struct Portable {
    pub directory: PathBuf,
    pub debug: bool,
}

impl Portable {
    pub fn current() -> io::Result<Self> {
        let exe = std::env::current_exe()?;
        let debug = exe
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("lesportal-debug.exe"));
        let directory = exe
            .parent()
            .ok_or_else(|| io::Error::other("找不到便携目录"))?
            .to_owned();
        Ok(Self { directory, debug })
    }

    pub fn profile(&self) -> PathBuf {
        if self.debug {
            self.directory.join("profile")
        } else {
            self.directory.clone()
        }
    }

    pub fn appearance_file() -> io::Result<PathBuf> {
        Ok(Self::current()?
            .profile()
            .join("data/platform/appearance.json"))
    }
}
