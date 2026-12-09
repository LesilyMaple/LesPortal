use lesportal_ui::zh;
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle,
};

pub(crate) const LIMIT: u64 = 1024 * 1024;

pub(crate) struct PanelFailure {
    pub request_id: u64,
    pub entry: &'static str,
    pub stage: &'static str,
    pub status: &'static str,
    pub reused: bool,
    pub elapsed: Duration,
    pub system_code: Option<u32>,
}

impl PanelFailure {
    pub(crate) fn write(&self, platform: &Path) -> io::Result<()> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let mut line = format!(
            "time_unix_ms={stamp} host_pid={} request_id={} entry={} reused={} stage={} status={} elapsed_ms={}",
            std::process::id(),
            self.request_id,
            self.entry,
            self.reused,
            self.stage,
            self.status,
            self.elapsed.as_millis()
        );
        if let Some(code) = self.system_code {
            line.push_str(&format!(" system_code={code}"));
        }
        line.push('\n');
        append(
            platform,
            "panel-activation.log",
            "panel-activation.log.1",
            b"LesPortal panel activation diagnostics v1\n",
            &line,
        )
    }
}

// Keep both managed directories and their root from being replaced during the write.
// Catalog creates them. A read-only or uninitialized installation cannot create them here.
fn pin_directory(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other(zh!("wheel.runtime.replayLogUnsafe")));
    }
    Ok(file)
}

fn open_log(path: &Path, header: &[u8]) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    let (mut file, created) = match options.open(path) {
        Ok(existing) => (existing, false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            (options.create_new(true).open(path)?, true)
        }
        Err(e) => return Err(e),
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if !file.metadata()?.is_file()
        || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || info.nNumberOfLinks != 1
        || u64::from(info.nFileSizeLow) > LIMIT
        || info.nFileSizeHigh != 0
    {
        return Err(io::Error::other(zh!("wheel.runtime.replayLogUnsafe")));
    }
    if created {
        file.write_all(header)?;
    } else {
        let mut signature = vec![0; header.len()];
        file.read_exact(&mut signature)?;
        if signature != header {
            return Err(io::Error::other(zh!("wheel.runtime.replayLogUnsafe")));
        }
    }
    Ok(file)
}

pub(crate) fn append(
    platform: &Path,
    name: &str,
    backup_name: &str,
    header: &[u8],
    line: &str,
) -> io::Result<()> {
    let data = platform
        .parent()
        .ok_or_else(|| io::Error::other(zh!("wheel.runtime.replayLogUnsafe")))?;
    let root = data
        .parent()
        .ok_or_else(|| io::Error::other(zh!("wheel.runtime.replayLogUnsafe")))?;
    let _guards = [
        pin_directory(root)?,
        pin_directory(data)?,
        pin_directory(platform)?,
    ];
    let path = platform.join(name);
    let mut file = open_log(&path, header)?;
    if file.seek(SeekFrom::End(0))? + line.len() as u64 > LIMIT {
        // Hold both verified files against writers and replacement throughout rotation.
        // Flush the backup before retiring the same bytes from the active log.
        let mut backup = open_log(&platform.join(backup_name), header)?;
        file.rewind()?;
        backup.rewind()?;
        let copied = io::copy(&mut file, &mut backup)?;
        backup.set_len(copied)?;
        backup.sync_data()?;
        file.set_len(header.len() as u64)?;
        file.seek(SeekFrom::End(0))?;
    }
    file.write_all(line.as_bytes())
}
