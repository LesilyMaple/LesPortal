use std::{
    env,
    ffi::{OsStr, OsString},
    fs::OpenOptions,
    io,
    mem::size_of,
    os::windows::{
        ffi::OsStrExt,
        io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle},
        process::ExitStatusExt,
    },
    path::Path,
    process::ExitStatus,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{
        DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
        WAIT_TIMEOUT,
    },
    System::{JobObjects::*, Threading::*},
};

pub(super) const CLEANUP_EXIT_CODE: u32 = 1;

// Assign the process at creation. A Host crash between spawn and the first
// SQLite identity update must not leave a running writer in a data generation.
pub(super) struct Child {
    process: OwnedHandle,
    id: u32,
    _job: OwnedHandle,
}

impl AsHandle for Child {
    fn as_handle(&self) -> BorrowedHandle<'_> {
        self.process.as_handle()
    }
}

impl Child {
    pub(super) fn id(&self) -> u32 {
        self.id
    }

    pub(super) fn try_wait(&self) -> io::Result<Option<ExitStatus>> {
        let handle = self.process.as_raw_handle();
        match unsafe { WaitForSingleObject(handle, 0) } {
            WAIT_TIMEOUT => Ok(None),
            WAIT_OBJECT_0 => {
                let mut code = 0;
                check(unsafe { GetExitCodeProcess(handle, &mut code) })?;
                Ok(Some(ExitStatus::from_raw(code)))
            }
            _ => Err(io::Error::last_os_error()),
        }
    }

    pub(super) fn kill(&self) -> io::Result<()> {
        check(unsafe { TerminateProcess(self.process.as_raw_handle(), CLEANUP_EXIT_CODE) })
    }

    pub(super) fn spawn(exe: &Path, overrides: &[(&str, &OsStr)]) -> io::Result<Self> {
        let job = unsafe { CreateJobObjectW(null(), null()) };
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = unsafe { OwnedHandle::from_raw_handle(job) };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        // Only supervise the owned plugin process. User applications launched
        // by a plugin keep their own lifetime.
        limits.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
        check(unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of_val(&limits) as u32,
            )
        })?;
        let nul = OpenOptions::new().read(true).write(true).open("NUL")?;
        let stdin = inheritable(nul.as_raw_handle(), &nul)?;
        let stdout = inheritable(io::stdout().as_raw_handle(), &nul)?;
        let stderr = inheritable(io::stderr().as_raw_handle(), &nul)?;
        let handles = [
            stdin.as_raw_handle(),
            stdout.as_raw_handle(),
            stderr.as_raw_handle(),
        ];
        let jobs = [job.as_raw_handle()];
        let mut attrs = Attributes::new()?;
        attrs.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)?;
        attrs.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles)?;
        let mut info = STARTUPINFOEXW::default();
        info.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        info.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        [
            info.StartupInfo.hStdInput,
            info.StartupInfo.hStdOutput,
            info.StartupInfo.hStdError,
        ] = handles;
        info.lpAttributeList = attrs.ptr();
        let path = wide(exe.as_os_str());
        let mut quoted = OsString::from("\"");
        quoted.push(exe);
        quoted.push("\"");
        let mut args = wide(&quoted);
        let cwd = wide(
            exe.parent()
                .ok_or_else(|| io::Error::other("插件缺少受管目录"))?
                .as_os_str(),
        );
        let env = environment(overrides);
        let mut pi = PROCESS_INFORMATION::default();
        check(unsafe {
            CreateProcessW(
                path.as_ptr(),
                args.as_mut_ptr(),
                null(),
                null(),
                1,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW,
                env.as_ptr().cast(),
                cwd.as_ptr(),
                &info.StartupInfo,
                &mut pi,
            )
        })?;
        let process = unsafe { OwnedHandle::from_raw_handle(pi.hProcess) };
        drop(unsafe { OwnedHandle::from_raw_handle(pi.hThread) });
        Ok(Self {
            process,
            id: pi.dwProcessId,
            _job: job,
        })
    }
}

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn inheritable(handle: HANDLE, fallback: &std::fs::File) -> io::Result<OwnedHandle> {
    let raw = if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        fallback.as_raw_handle()
    } else {
        handle
    };
    let current = unsafe { GetCurrentProcess() };
    let mut copy = null_mut();
    check(unsafe {
        DuplicateHandle(
            current,
            raw,
            current,
            &mut copy,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        )
    })?;
    Ok(unsafe { OwnedHandle::from_raw_handle(copy) })
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain(Some(0)).collect()
}

fn environment(overrides: &[(&str, &OsStr)]) -> Vec<u16> {
    let mut fields: Vec<_> = env::vars_os()
        .filter(|(name, _)| {
            !name.eq_ignore_ascii_case(OsStr::new("LESPORTAL_PLUGIN_HISTORY_DIR"))
                && !overrides
                    .iter()
                    .any(|(key, _)| name.eq_ignore_ascii_case(OsStr::new(key)))
        })
        .collect();
    fields.extend(
        overrides
            .iter()
            .map(|(key, val)| (OsString::from(key), val.to_os_string())),
    );
    fields.sort_by_cached_key(|(name, _)| name.to_string_lossy().to_uppercase());
    let mut block = Vec::new();
    for (mut name, value) in fields {
        name.push("=");
        name.push(value);
        block.extend(name.encode_wide());
        block.push(0);
    }
    block.push(0);
    block
}

// Vec<usize> supplies pointer alignment and remains allocated until deletion.
struct Attributes(Vec<usize>);
impl Attributes {
    fn new() -> io::Result<Self> {
        let mut bytes = 0;
        unsafe { InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut bytes) };
        if bytes == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut words = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        check(unsafe {
            InitializeProcThreadAttributeList(words.as_mut_ptr().cast(), 2, 0, &mut bytes)
        })?;
        Ok(Self(words))
    }
    fn ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_mut_ptr().cast()
    }
    fn set(&mut self, key: u32, values: &[HANDLE]) -> io::Result<()> {
        check(unsafe {
            UpdateProcThreadAttribute(
                self.ptr(),
                0,
                key as usize,
                values.as_ptr().cast(),
                size_of_val(values),
                null_mut(),
                null(),
            )
        })
    }
}
impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.ptr()) };
    }
}
