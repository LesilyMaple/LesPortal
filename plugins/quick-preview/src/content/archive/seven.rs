//! Decode 7z header streams only. The metadata reader accepts an existing
//! seekable handle and never needs a path, password or extraction directory.
use super::{Listing, MAX_ENTRIES, Result};
use sevenz_rust2::{Archive, EncoderMethod, Error, Password};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    time::{Duration, Instant},
};

const LIMIT: &str = "archive-limit";
const INVALID: &str = "archive";

struct Input<'a> {
    file: &'a mut File,
    left: usize,
    started: Instant,
}

impl Input<'_> {
    fn check(&self) -> io::Result<()> {
        if self.started.elapsed() > Duration::from_secs(2) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    }
}

impl Read for Input<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.check()?;
        if self.left == 0 && !buffer.is_empty() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let count = buffer.len().min(self.left).min(65536);
        let n = self.file.read(&mut buffer[..count])?;
        self.left -= n;
        Ok(n)
    }
}

impl Seek for Input<'_> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.check()?;
        self.file.seek(position)
    }
}

pub(super) fn read(file: &mut File, len: u64, list: &mut Listing) -> Result<()> {
    let mut start = [0_u8; 32];
    file.read_exact(&mut start).map_err(|_| INVALID)?;
    // Don't invoke recovery scanning for an unfinished archive. In particular,
    // a first volume with a missing next header is not an empty directory.
    if !start.starts_with(b"7z\xbc\xaf\x27\x1c") || start[8..].iter().all(|&b| b == 0) {
        return Err(INVALID);
    }
    let offset = u64::from_le_bytes(start[12..20].try_into().unwrap());
    let size = u64::from_le_bytes(start[20..28].try_into().unwrap());
    if offset.checked_add(size).is_none_or(|end| end > len - 32) {
        return Err(INVALID);
    }
    let mut input = Input {
        file,
        left: 16 << 20,
        started: Instant::now(),
    };
    // The library accounts header allocations and decoder dictionaries
    // independently, in KiB. Bound actual I/O and displayed entries as well.
    let archive = Archive::read_with_memory_limit(&mut input, &Password::empty(), 16 * 1024)
        .map_err(|e| match e {
            Error::PasswordRequired | Error::MaybeBadPassword(_) => "archive-encrypted",
            Error::UnsupportedCompressionMethod(name)
                if name == EncoderMethod::AES256_SHA256.name() =>
            {
                "archive-encrypted"
            }
            Error::MaxMemLimited { .. } | Error::EntryLimitExceeded { .. } => LIMIT,
            _ if input.left == 0 || input.check().is_err() => LIMIT,
            _ => INVALID,
        })?;
    if archive.files.len() > MAX_ENTRIES {
        return Err(LIMIT);
    }
    for (index, entry) in archive.files.iter().enumerate() {
        input.check().map_err(|_| LIMIT)?;
        list.push(
            &entry.name,
            entry.is_directory,
            Some(entry.size),
            archive.is_file_encrypted(index),
        )?;
    }
    Ok(())
}
