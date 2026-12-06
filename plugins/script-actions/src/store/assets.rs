use crate::exchange::Attachment;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Write},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};
use tempfile::{Builder, TempDir};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ManagedFile {
    pub(super) slot: String,
    pub(super) filename: String,
    pub(super) digest: String,
}

impl ManagedFile {
    pub(super) fn valid(&self) -> bool {
        self.slot.starts_with("asset-")
            && self
                .slot
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && crate::exchange::check_filename(&self.filename).is_ok()
            && self.digest.len() == 64
            && self.digest.bytes().all(|b| b.is_ascii_hexdigit())
    }
    pub(super) fn generated(&self) -> bool {
        self.valid()
            && self.slot.strip_prefix("asset-").is_some_and(|suffix| {
                suffix.len() == 18 && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
            })
    }

    pub(super) fn path(&self, dir: &Path) -> PathBuf {
        dir.join("managed-scripts")
            .join(&self.slot)
            .join(&self.filename)
    }

    pub(super) fn stage(dir: &Path, attachment: &Attachment) -> io::Result<(Self, TempDir)> {
        crate::exchange::check_filename(&attachment.filename)?;
        let root = dir.join("managed-scripts");
        match fs::create_dir(&root) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
        let metadata = fs::symlink_metadata(&root)?;
        if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::other("受管脚本目录无效。"));
        }
        let slot = Builder::new()
            .prefix("asset-")
            .rand_bytes(18)
            .tempdir_in(&root)?;
        let mut out = fs::File::create_new(slot.path().join(&attachment.filename))?;
        out.write_all(&attachment.bytes)?;
        out.sync_all()?;
        let managed = Self {
            slot: slot
                .path()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            filename: attachment.filename.clone(),
            digest: format!("{:x}", Sha256::digest(&attachment.bytes)),
        };
        Ok((managed, slot))
    }
}
