use super::{
    AssetLeases, Result, RunError, RunResult, io_error,
    prepare::{Spec, internal},
};
use std::{
    collections::BTreeMap,
    env,
    ffi::OsStr,
    fs::File,
    io::{self, Read},
    mem::{size_of, zeroed},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, Ordering},
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_BROKEN_PIPE, HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_FAILED,
        WAIT_OBJECT_0,
    },
    Globalization::{GetOEMCP, MultiByteToWideChar},
    System::{JobObjects::*, Pipes::PeekNamedPipe, Threading::*},
};

const LIMIT: usize = 64 * 1024;

pub(super) fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain([0]).collect()
}

// CreateProcess takes one command line. Preserve each argument using the
// Windows CRT rules, including a trailing backslash before a closing quote.
pub(super) fn quote(s: &OsStr) -> Vec<u16> {
    if !s.is_empty() && !s.encode_wide().any(|c| matches!(c, 9 | 32 | 34)) {
        return s.encode_wide().collect();
    }
    let mut out = vec![34];
    let mut slashes = 0;
    for c in s.encode_wide() {
        if c == 92 {
            slashes += 1;
            continue;
        }
        if c == 34 {
            out.extend(std::iter::repeat_n(92, 2 * slashes + 1));
        } else {
            out.extend(std::iter::repeat_n(92, slashes));
        }
        out.push(c);
        slashes = 0;
    }
    out.extend(std::iter::repeat_n(92, 2 * slashes));
    out.push(34);
    out
}

fn command_line(spec: &Spec) -> Result<Vec<u16>> {
    let mut line = quote(spec.exe.as_os_str());
    for a in &spec.args {
        line.push(32);
        line.extend(quote(a));
    }
    if let Some(tail) = &spec.cmd_tail {
        line.push(32);
        line.extend(tail.encode_utf16());
    }
    line.push(0);
    if line.len() > 32767 {
        return Err(RunError::message(
            "COMMAND_LENGTH",
            "命令超过 Windows 参数长度，请改用脚本文件传入正文。",
        ));
    }
    Ok(line)
}

fn environment(spec: &Spec) -> Vec<u16> {
    let mut values = BTreeMap::new();
    for (k, v) in env::vars_os()
        .filter(|(k, _)| !internal(k))
        .chain(spec.vars.iter().cloned())
    {
        values.insert(k.to_string_lossy().to_uppercase(), (k, v));
    }
    let mut block = vec![];
    for (_, (k, v)) in values {
        block.extend(k.encode_wide());
        block.push(61);
        block.extend(v.encode_wide());
        block.push(0);
    }
    block.push(0);
    block
}

fn win(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

struct Attributes(Vec<usize>);
impl Attributes {
    fn new(handles: &[HANDLE], jobs: &[HANDLE]) -> io::Result<Self> {
        let mut bytes = 0;
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut bytes);
        }
        let mut values = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let list = values.as_mut_ptr().cast();
        win(unsafe { InitializeProcThreadAttributeList(list, 2, 0, &mut bytes) })?;
        let attrs = Self(values);
        win(unsafe {
            UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr().cast(),
                std::mem::size_of_val(handles),
                null_mut(),
                null(),
            )
        })?;
        win(unsafe {
            UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
                jobs.as_ptr().cast(),
                std::mem::size_of_val(jobs),
                null_mut(),
                null(),
            )
        })?;
        Ok(attrs)
    }
}
impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe {
            DeleteProcThreadAttributeList(self.0.as_mut_ptr().cast());
        }
    }
}

struct Pipe {
    reader: io::PipeReader,
    bytes: Vec<u8>,
    clipped: bool,
}
impl Pipe {
    fn new() -> io::Result<(Self, io::PipeWriter)> {
        let (reader, writer) = io::pipe()?;
        Ok((
            Self {
                reader,
                bytes: vec![],
                clipped: false,
            },
            writer,
        ))
    }
    fn available(&self) -> io::Result<u32> {
        let mut n = 0;
        if unsafe {
            PeekNamedPipe(
                self.reader.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut n,
                null_mut(),
            )
        } == 0
        {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) {
                return Ok(0);
            }
            return Err(e);
        }
        Ok(n)
    }
    fn pump(&mut self) -> io::Result<bool> {
        // Only drain what was buffered at the start. A descendant may keep the
        // write handle open after the actual script exits.
        let mut available = self.available()? as usize;
        let had_output = available != 0;
        let mut buffer = [0; 8192];
        while available > 0 {
            let want = available.min(buffer.len());
            let n = self.reader.read(&mut buffer[..want])?;
            if n == 0 {
                break;
            }
            let keep = n.min(LIMIT - self.bytes.len());
            self.bytes.extend_from_slice(&buffer[..keep]);
            self.clipped |= keep < n;
            available -= n;
        }
        Ok(had_output)
    }
}

fn decode(bytes: &[u8], clipped: bool) -> String {
    for (bom, le) in [(&[0xff, 0xfe][..], true), (&[0xfe, 0xff][..], false)] {
        if let Some(b) = bytes.strip_prefix(bom) {
            let u = b
                .chunks_exact(2)
                .map(|v| {
                    if le {
                        u16::from_le_bytes([v[0], v[1]])
                    } else {
                        u16::from_be_bytes([v[0], v[1]])
                    }
                })
                .collect::<Vec<_>>();
            return String::from_utf16_lossy(&u);
        }
    }
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(utf) => return utf.to_owned(),
        Err(e) if clipped && e.error_len().is_none() => {
            return String::from_utf8_lossy(&bytes[..e.valid_up_to()]).into_owned();
        }
        _ => {}
    }
    let mut units = vec![0u16; bytes.len()];
    let n = unsafe {
        MultiByteToWideChar(
            GetOEMCP(),
            0,
            bytes.as_ptr(),
            bytes.len() as i32,
            units.as_mut_ptr(),
            units.len() as i32,
        )
    };
    if n > 0 {
        String::from_utf16_lossy(&units[..n as usize])
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

fn job_limits(job: &OwnedHandle, flags: u32) -> io::Result<()> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = flags;
    win(unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of_val(&limits) as u32,
        )
    })
}

fn spawn_in_job(
    spec: &Spec,
    handles: [HANDLE; 3],
    cancel: &AtomicBool,
    leases: &AssetLeases,
    flags: u32,
    job_flags: u32,
) -> Result<(OwnedHandle, OwnedHandle)> {
    for h in handles {
        win(unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) })
            .map_err(io_error("STDIO_HANDLES"))?;
    }
    let raw = unsafe { CreateJobObjectW(null(), null()) };
    if raw.is_null() {
        return Err(io_error("CREATE_JOB")(io::Error::last_os_error()));
    }
    let job = unsafe { OwnedHandle::from_raw_handle(raw) };
    job_limits(&job, job_flags | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)
        .map_err(io_error("CONFIGURE_JOB"))?;
    let jobs = [job.as_raw_handle()];
    let mut attrs = Attributes::new(&handles, &jobs).map_err(io_error("PROCESS_ATTRIBUTES"))?;
    let mut si: STARTUPINFOEXW = unsafe { zeroed() };
    si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    [
        si.StartupInfo.hStdInput,
        si.StartupInfo.hStdOutput,
        si.StartupInfo.hStdError,
    ] = handles;
    si.lpAttributeList = attrs.0.as_mut_ptr().cast();
    let mut pi = PROCESS_INFORMATION::default();
    let mut line = command_line(spec)?;
    let args = environment(spec);
    if cancel.load(Ordering::Acquire) {
        return Err(RunError::cancelled());
    }
    win(unsafe {
        CreateProcessW(
            wide(spec.exe.as_os_str()).as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            1,
            flags
                | EXTENDED_STARTUPINFO_PRESENT
                | CREATE_UNICODE_ENVIRONMENT
                | if leases.is_empty() {
                    0
                } else {
                    CREATE_SUSPENDED
                },
            args.as_ptr().cast(),
            wide(spec.cwd.as_os_str()).as_ptr(),
            &si.StartupInfo,
            &mut pi,
        )
    })
    .map_err(io_error("START_PROCESS"))?;
    let process = unsafe { OwnedHandle::from_raw_handle(pi.hProcess) };
    let thread = unsafe { OwnedHandle::from_raw_handle(pi.hThread) };
    if !leases.is_empty() {
        // Job assignment was atomic with process creation. Closing this job
        // also cleans up a partially initialized suspended target on failure.
        leases
            .keep_in(&process)
            .map_err(io_error("PASS_SCRIPT_ASSETS"))?;
        if cancel.load(Ordering::Acquire) {
            return Err(RunError::cancelled());
        }
        if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
            return Err(io_error("RESUME_PROCESS")(io::Error::last_os_error()));
        }
    }
    Ok((process, job))
}

pub(super) fn spawn_with_assets(
    spec: &Spec,
    stdio: &[File; 3],
    cancel: &AtomicBool,
    leases: &AssetLeases,
    terminal: bool,
) -> Result<OwnedHandle> {
    let flags = if terminal { 0 } else { CREATE_NO_WINDOW };
    let (target, guard) = spawn_in_job(
        spec,
        stdio.each_ref().map(AsRawHandle::as_raw_handle),
        cancel,
        leases,
        flags,
        JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
    )?;
    job_limits(&guard, JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK).map_err(io_error("RELEASE_JOB"))?;
    Ok(target)
}

pub(super) fn run(spec: &Spec, cancel: &AtomicBool, leases: &AssetLeases) -> Result<RunResult> {
    let (mut out, ow) = Pipe::new().map_err(io_error("OUTPUT_PIPE"))?;
    let (mut err, ew) = Pipe::new().map_err(io_error("OUTPUT_PIPE"))?;
    let input = File::open("NUL").map_err(io_error("INPUT_HANDLE"))?;
    let handles = [
        input.as_raw_handle(),
        ow.as_raw_handle(),
        ew.as_raw_handle(),
    ];
    let (process, job) = spawn_in_job(spec, handles, cancel, leases, CREATE_NO_WINDOW, 0)?;
    drop((ow, ew, input));
    let mut wait_ms = 0;
    loop {
        let status = unsafe { WaitForSingleObject(process.as_raw_handle(), wait_ms) };
        if status == WAIT_FAILED {
            return Err(io_error("WAIT_PROCESS")(io::Error::last_os_error()));
        }
        let stdout_ready = out.pump().map_err(io_error("READ_STDOUT"))?;
        let stderr_ready = err.pump().map_err(io_error("READ_STDERR"))?;
        wait_ms = if stdout_ready || stderr_ready { 0 } else { 8 };
        if status == WAIT_OBJECT_0 {
            break;
        }
        if cancel.load(Ordering::Acquire) {
            win(unsafe { TerminateJobObject(job.as_raw_handle(), 1223) })
                .map_err(io_error("CANCEL_PROCESS"))?;
            return Err(RunError::cancelled());
        }
    }
    // Scripts frequently start a GUI application and exit. Their successful
    // completion hands the application over to the desktop.
    job_limits(&job, 0).map_err(io_error("RELEASE_JOB"))?;
    let mut code = 0;
    win(unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) })
        .map_err(io_error("EXIT_CODE"))?;
    Ok(RunResult {
        exit_code: Some(code as i32),
        stdout: decode(&out.bytes, out.clipped),
        stderr: decode(&err.bytes, err.clipped),
        truncated: out.clipped || err.clipped,
    })
}
