use std::{
    ffi::OsStr,
    fs::File,
    io::{self, PipeReader, PipeWriter, Read, Write},
    marker::PhantomData,
    os::windows::{
        ffi::OsStrExt,
        io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle},
    },
    process::Command,
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, Ordering},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Storage::FileSystem::{FILE_GENERIC_READ, FILE_TYPE_DISK, GetFileType},
    System::{JobObjects::*, Threading::*},
};

pub struct Child {
    process: OwnedHandle,
    job: OwnedHandle,
    pub stdin: Option<PipeWriter>,
    output: JoinHandle<io::Result<Vec<u8>>>,
    errors: JoinHandle<io::Result<Vec<u8>>>,
}

fn last_error(operation: &str) -> io::Error {
    let error = io::Error::last_os_error();
    io::Error::new(error.kind(), format!("{operation} · {error}"))
}

fn check(operation: &str, ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(last_error(operation))
    } else {
        Ok(())
    }
}

// Windows keeps pointers to the supplied values until DeleteProcThreadAttributeList.
// Borrow both the arrays and the live handles they describe for that entire time.
struct Attributes<'a> {
    storage: Vec<usize>,
    values: PhantomData<&'a [BorrowedHandle<'a>]>,
}
impl<'a> Attributes<'a> {
    fn new() -> io::Result<Self> {
        let mut size = 0;
        unsafe { InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut size) };
        if size == 0 {
            return Err(last_error("InitializeProcThreadAttributeList"));
        }
        let mut buf = vec![0usize; size.div_ceil(size_of::<usize>())];
        check("InitializeProcThreadAttributeList", unsafe {
            InitializeProcThreadAttributeList(buf.as_mut_ptr().cast(), 2, 0, &mut size)
        })?;
        Ok(Self {
            storage: buf,
            values: PhantomData,
        })
    }
    fn ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.storage.as_mut_ptr().cast()
    }
    fn set(&mut self, key: u32, vals: &'a [BorrowedHandle<'a>]) -> io::Result<()> {
        // BorrowedHandle has the same layout as HANDLE.
        check("UpdateProcThreadAttribute", unsafe {
            UpdateProcThreadAttribute(
                self.ptr(),
                0,
                key as usize,
                vals.as_ptr().cast(),
                size_of_val(vals),
                null_mut(),
                null(),
            )
        })
    }
}
impl Drop for Attributes<'_> {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.ptr()) }
    }
}

// Quote a single argv element for the Windows CRT, including trailing backslashes.
fn quote(out: &mut Vec<u16>, text: &OsStr) -> io::Result<()> {
    out.push(34);
    let mut slashes = 0;
    for ch in text.encode_wide() {
        match ch {
            0 => return Err(io::Error::other("进程参数包含 NUL")),
            92 => slashes += 1,
            _ => {
                let n = if ch == 34 { slashes * 2 + 1 } else { slashes };
                out.extend(std::iter::repeat_n(92, n));
                slashes = 0;
                out.push(ch);
            }
        }
    }
    out.extend(std::iter::repeat_n(92, slashes * 2));
    out.push(34);
    Ok(())
}

fn inheritable(raw: HANDLE, access: Option<u32>) -> io::Result<OwnedHandle> {
    let current = unsafe { GetCurrentProcess() };
    let mut dup = null_mut();
    let flags = if access.is_some() {
        0
    } else {
        DUPLICATE_SAME_ACCESS
    };
    check("DuplicateHandle", unsafe {
        DuplicateHandle(
            current,
            raw,
            current,
            &mut dup,
            access.unwrap_or(0),
            1,
            flags,
        )
    })?;
    Ok(unsafe { OwnedHandle::from_raw_handle(dup) })
}

// Supply a sorted, double-NUL-terminated Unicode block. In particular, never
// forward FFREPORT, plugin session variables, credentials or the parent's PATH.
fn decoder_environment() -> io::Result<Vec<u16>> {
    let root = std::env::var_os("SystemRoot")
        .filter(|path| !path.is_empty())
        .ok_or_else(|| io::Error::other("缺少 Windows 系统目录"))?;
    let mut block = Vec::new();
    for key in ["SystemRoot=", "WINDIR="] {
        block.extend(key.encode_utf16());
        block.extend(root.encode_wide());
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

fn collect(mut stream: impl Read + Send + 'static, max: usize) -> JoinHandle<io::Result<Vec<u8>>> {
    thread::spawn(move || {
        let mut data = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let n = stream.read(&mut chunk)?;
            if n == 0 {
                return Ok(data);
            }
            data.extend_from_slice(&chunk[..n.min(max.saturating_sub(data.len()))]);
        }
    })
}

impl Child {
    // Atomically attach each executable to its own kill-on-close job. Only
    // the three duplicated standard handles are inherited.
    pub fn spawn(cmd: &Command, output_limit: usize) -> io::Result<Self> {
        Self::spawn_with_output(cmd, move |stream| collect(stream, output_limit))
    }
    pub fn spawn_with_output(
        cmd: &Command,
        output_reader: impl FnOnce(PipeReader) -> JoinHandle<io::Result<Vec<u8>>>,
    ) -> io::Result<Self> {
        Self::spawn_inner(cmd, None, output_reader)
    }

    /// Give the decoder a seekable, read-only stdin without passing a media path.
    /// The duplicate shares the supplied file cursor. The caller must dedicate
    /// that cursor to the child until it exits. No stdin writer is returned.
    pub fn spawn_with_file(
        cmd: &Command,
        input: &File,
        output_reader: impl FnOnce(PipeReader) -> JoinHandle<io::Result<Vec<u8>>>,
    ) -> io::Result<Self> {
        // SAFETY: the borrowed file owns the handle for this entire call.
        if unsafe { GetFileType(input.as_raw_handle()) } != FILE_TYPE_DISK
            || !input.metadata()?.is_file()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "媒体输入必须是普通文件",
            ));
        }
        Self::spawn_inner(cmd, Some(input), output_reader)
    }

    fn spawn_inner(
        cmd: &Command,
        file: Option<&File>,
        output_reader: impl FnOnce(PipeReader) -> JoinHandle<io::Result<Vec<u8>>>,
    ) -> io::Result<Self> {
        let path: Vec<u16> = cmd.get_program().encode_wide().chain(Some(0)).collect();
        let mut args = Vec::new();
        quote(&mut args, cmd.get_program())?;
        for arg in cmd.get_args() {
            args.push(32);
            quote(&mut args, arg)?;
        }
        args.push(0);
        let job = unsafe { CreateJobObjectW(null(), null()) };
        if job.is_null() {
            return Err(last_error("CreateJobObjectW"));
        }
        let job = unsafe { OwnedHandle::from_raw_handle(job) };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        check("SetInformationJobObject", unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of_val(&limits) as u32,
            )
        })?;
        let (input, stdin, environment) = if let Some(file) = file {
            let environment = decoder_environment()?;
            let input = inheritable(file.as_raw_handle(), Some(FILE_GENERIC_READ))?;
            (input, None, Some(environment))
        } else {
            let (input, stdin) = io::pipe()?;
            (inheritable(input.as_raw_handle(), None)?, Some(stdin), None)
        };
        let (stdout, output) = io::pipe()?;
        let (stderr, errors) = io::pipe()?;
        let inherited = [
            input,
            inheritable(output.as_raw_handle(), None)?,
            inheritable(errors.as_raw_handle(), None)?,
        ];
        let jobs = [job.as_handle()];
        let handles = inherited.each_ref().map(|h| h.as_handle());
        let mut attrs = Attributes::new()?;
        attrs.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)?;
        attrs.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles)?;
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of_val(&startup) as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        [
            startup.StartupInfo.hStdInput,
            startup.StartupInfo.hStdOutput,
            startup.StartupInfo.hStdError,
        ] = handles.map(|h| h.as_raw_handle());
        startup.lpAttributeList = attrs.ptr();
        let mut info = PROCESS_INFORMATION::default();
        // Set cwd to the selected binary's verified asset directory to avoid searching a user document directory.
        let cwd = std::path::Path::new(cmd.get_program())
            .parent()
            .ok_or_else(|| io::Error::other("缺少工具目录"))?;
        let cwd: Vec<u16> = cwd.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW;
        let env = match &environment {
            Some(block) => {
                flags |= CREATE_UNICODE_ENVIRONMENT;
                block.as_ptr().cast()
            }
            None => null(),
        };
        check("CreateProcessW", unsafe {
            CreateProcessW(
                path.as_ptr(),
                args.as_mut_ptr(),
                null(),
                null(),
                1,
                flags,
                env,
                cwd.as_ptr(),
                &startup.StartupInfo,
                &mut info,
            )
        })?;
        drop(attrs);
        let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
        drop(unsafe { OwnedHandle::from_raw_handle(info.hThread) });
        Ok(Self {
            process,
            job,
            stdin,
            output: output_reader(stdout),
            errors: collect(stderr, 8192),
        })
    }
    pub fn done(&self, wait: Duration) -> io::Result<bool> {
        match unsafe {
            WaitForSingleObject(
                self.process.as_raw_handle(),
                wait.as_millis().min(u128::from(u32::MAX - 1)) as u32,
            )
        } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(last_error("WaitForSingleObject")),
        }
    }
    /// Keep both handles until Windows signals that the child's file handles are closed.
    pub fn stop_and_wait(&self, wait: Duration) -> io::Result<()> {
        if self.done(Duration::ZERO)? {
            return Ok(());
        }
        if let Err(e) = check("TerminateJobObject", unsafe {
            TerminateJobObject(self.job.as_raw_handle(), 1)
        }) {
            // The decoder may have finished between the poll and the stop request.
            if !self.done(Duration::ZERO)? {
                return Err(e);
            }
        }
        if self.done(wait)? {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(WAIT_TIMEOUT as i32))
        }
    }

    pub fn join_stopped_readers(self) {
        drop(self.job);
        // A deliberately interrupted frame may end halfway through its payload.
        let _ = self.output.join();
        let _ = self.errors.join();
    }

    pub fn finish(mut self, wait: Duration) -> Result<Vec<u8>, String> {
        self.stdin.take();
        let timed_out = !self.done(wait).map_err(|e| e.to_string())?;
        if timed_out {
            drop(self.job);
            unsafe { WaitForSingleObject(self.process.as_raw_handle(), 5000) };
        }
        let mut code = 0;
        check("GetExitCodeProcess", unsafe {
            GetExitCodeProcess(self.process.as_raw_handle(), &mut code)
        })
        .map_err(|e| e.to_string())?;
        let collect = |h: JoinHandle<io::Result<Vec<u8>>>| {
            h.join()
                .map_err(|_| "媒体管道中断".to_string())?
                .map_err(|e| e.to_string())
        };
        let out = collect(self.output)?;
        let err = collect(self.errors)?;
        if timed_out {
            return Err("媒体任务超时，进程已收尾".into());
        }
        if code != 0 {
            return Err(format!(
                "媒体工具退出 {code} · {}",
                String::from_utf8_lossy(&err).trim()
            ));
        }
        Ok(out)
    }
}

pub fn run(
    cmd: &Command,
    parts: &[&[u8]],
    limit: usize,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    run_cancellable(cmd, parts, limit, timeout, None)
}

pub fn run_cancellable(
    cmd: &Command,
    parts: &[&[u8]],
    limit: usize,
    timeout: Duration,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<u8>, String> {
    if cancel.is_some_and(|v| v.load(Ordering::Acquire)) {
        return Err("识别已取消".into());
    }
    let mut child = Child::spawn(cmd, limit).map_err(|e| e.to_string())?;
    let mut stdin = child.stdin.take().expect("piped input");
    thread::scope(|s| {
        let input = s.spawn(move || -> io::Result<()> {
            for part in parts {
                stdin.write_all(part)?;
            }
            Ok(())
        });
        let output = if let Some(cancel) = cancel {
            let deadline = Instant::now() + timeout;
            loop {
                if cancel.load(Ordering::Acquire) {
                    drop(child);
                    return Err("识别已取消".into());
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero()
                    || child
                        .done(remaining.min(Duration::from_millis(50)))
                        .map_err(|e| e.to_string())?
                {
                    break;
                }
            }
            child.finish(Duration::ZERO)?
        } else {
            child.finish(timeout)?
        };
        input
            .join()
            .map_err(|_| "写入媒体输入失败".to_owned())?
            .map_err(|e| e.to_string())?;
        Ok(output)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_child_joins_its_job_and_exchanges_pipe_data() {
        let system_root = std::env::var_os("SystemRoot").expect("Windows system root");
        let exe = std::path::Path::new(&system_root).join(r"System32\sort.exe");
        let mut child = Child::spawn(&Command::new(exe), 1024).unwrap();
        let mut assigned = 0;
        check("IsProcessInJob", unsafe {
            IsProcessInJob(
                child.process.as_raw_handle(),
                child.job.as_raw_handle(),
                &mut assigned,
            )
        })
        .unwrap();
        assert_ne!(assigned, 0);
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(b"2\r\n1\r\n")
            .unwrap();
        let output = child.finish(Duration::from_secs(5)).unwrap();
        let output = String::from_utf8(output).unwrap();
        assert_eq!(output.lines().collect::<Vec<_>>(), ["1", "2"]);
    }
}
