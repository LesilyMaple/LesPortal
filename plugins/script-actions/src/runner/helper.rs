use super::{
    AssetLeases, Result, RunError, RunResult, capture, io_error, leases::LeaseFile, prepare,
};
use crate::model::{Interpreter, Passing, RunMode, Script, Source};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    env,
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, Read, Write},
    os::windows::{
        ffi::OsStringExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::PathBuf,
    process::{Command, Stdio},
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::*,
    Storage::FileSystem::*,
    System::{Com::*, Console::*, Pipes::*, Threading::*},
    UI::{
        Shell::*,
        WindowsAndMessaging::{SW_HIDE, SW_SHOW, ShowWindow},
    },
};

const FLAG: &str = "--lesportal-script-worker";
const LIMIT: usize = 8 * 1024 * 1024;
const POLL: Duration = Duration::from_millis(25);

#[derive(Deserialize, Serialize)]
struct Request {
    script: Script,
    temp: PathBuf,
    home: PathBuf,
    leases: Vec<LeaseFile>,
}

fn encode<T: Serialize>(value: &T) -> io::Result<Vec<u8>> {
    let bytes = serde_json::to_vec(value)?;
    if bytes.len() > LIMIT {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "执行消息过长"));
    }
    Ok(bytes)
}

fn write_frame(file: &mut File, bytes: Vec<u8>) -> io::Result<()> {
    file.write_all(&(bytes.len() as u32).to_le_bytes())?;
    file.write_all(&bytes)
}

struct WorkerPipe {
    file: File,
    reply_started: bool,
}

impl WorkerPipe {
    fn reply(&mut self, outcome: Result<RunResult>) -> io::Result<()> {
        let bytes = encode(&outcome)?;
        // From the first attempted header write, the stream cannot accept
        // another frame, even if the first one was only partially delivered.
        self.reply_started = true;
        write_frame(&mut self.file, bytes)
    }
}

fn receive<T: DeserializeOwned>(file: &mut File) -> io::Result<T> {
    let mut size = [0; 4];
    file.read_exact(&mut size)?;
    let size = u32::from_le_bytes(size) as usize;
    if size > LIMIT {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "执行消息过长"));
    }
    let mut bytes = vec![0; size];
    file.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}
fn pipe_name(id: Uuid) -> String {
    format!(r"\\.\pipe\LesPortal.Script.{}", id.simple())
}

fn available(pipe: &File) -> io::Result<u32> {
    let mut bytes = 0;
    if unsafe {
        PeekNamedPipe(
            pipe.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            &mut bytes,
            null_mut(),
        )
    } == 0
    {
        Err(io::Error::last_os_error())
    } else {
        Ok(bytes)
    }
}

struct ComApartment(bool);
impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

fn launch(id: Uuid, elevated: bool, cancel: &AtomicBool) -> Result<OwnedHandle> {
    let exe = env::current_exe().map_err(io_error("WORKER_PATH"))?;
    let pid = std::process::id().to_string();
    if !elevated {
        let child = Command::new(exe)
            .args([FLAG, &pid, &id.to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(io_error("START_WORKER"))?;
        return Ok(child.into());
    }
    let com = unsafe {
        CoInitializeEx(
            null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    };
    if com < 0 && com != RPC_E_CHANGED_MODE {
        return Err(RunError {
            system_code: Some(com),
            ..RunError::message("ELEVATION_COM", "无法初始化系统提权对话框。")
        });
    }
    let _com = ComApartment(com >= 0);
    let file = capture::wide(exe.as_os_str());
    let verb = capture::wide(OsStr::new("runas"));
    let arguments = capture::wide(OsStr::new(&format!("{FLAG} {pid} {id}")));
    let mut info = SHELLEXECUTEINFOW::default();
    info.cbSize = size_of_val(&info) as u32;
    info.lpFile = file.as_ptr();
    info.lpVerb = verb.as_ptr();
    info.lpParameters = arguments.as_ptr();
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
    info.nShow = SW_HIDE;
    if cancel.load(Ordering::Acquire) {
        return Err(RunError::cancelled());
    }
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(ERROR_CANCELLED as i32) {
            return Err(RunError {
                system_code: err.raw_os_error(),
                ..RunError::cancelled()
            });
        }
        return Err(io_error("REQUEST_ELEVATION")(err));
    }
    if info.hProcess.is_null() {
        return Err(RunError::message(
            "START_WORKER",
            "未取得执行助手的进程句柄。",
        ));
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(info.hProcess) })
}

pub(super) fn dispatch(
    script: Script,
    temp: PathBuf,
    cancel: &AtomicBool,
    leases: &AssetLeases,
) -> Result<RunResult> {
    let id = Uuid::new_v4();
    let name = capture::wide(OsStr::new(&pipe_name(id)));
    let handle = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            65536,
            65536,
            0,
            null(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io_error("WORKER_PIPE")(io::Error::last_os_error()));
    }
    let mut pipe = unsafe { File::from_raw_handle(handle) };
    if cancel.load(Ordering::Acquire) {
        return Err(RunError::cancelled());
    }
    let process = launch(id, script.elevated, cancel)?;
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut peer = 0;
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(RunError::cancelled());
        }
        if unsafe { ConnectNamedPipe(handle, null_mut()) } == 0 {
            let e = io::Error::last_os_error();
            if !matches!(e.raw_os_error(), Some(v) if v==ERROR_PIPE_CONNECTED as i32 || v==ERROR_PIPE_LISTENING as i32)
            {
                return Err(io_error("CONNECT_WORKER")(e));
            }
        }
        if unsafe { GetNamedPipeClientProcessId(handle, &mut peer) } != 0 && peer != 0 {
            break;
        }
        if Instant::now() >= deadline
            || unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } == WAIT_OBJECT_0
        {
            return Err(RunError::message(
                "WORKER_HANDSHAKE",
                "执行助手未完成连接。",
            ));
        }
        thread::sleep(POLL);
    }
    if peer != unsafe { GetProcessId(process.as_raw_handle()) } {
        return Err(RunError::message("WORKER_IDENTITY", "执行助手身份不匹配。"));
    }
    if unsafe { SetNamedPipeHandleState(handle, &PIPE_WAIT, null(), null()) } == 0 {
        return Err(io_error("WORKER_PIPE_MODE")(io::Error::last_os_error()));
    }
    if cancel.load(Ordering::Acquire) {
        return Err(RunError::cancelled());
    }
    let request = encode(&Request {
        script,
        temp,
        home: prepare::home()?,
        leases: leases.handoff(),
    })
    .map_err(io_error("WORKER_SEND"))?;
    // The request can be large. Only commit the frame if it is still wanted.
    if cancel.load(Ordering::Acquire) {
        return Err(RunError::cancelled());
    }
    write_frame(&mut pipe, request).map_err(io_error("WORKER_SEND"))?;
    let mut notified = false;
    loop {
        if available(&pipe).map_err(io_error("WORKER_RESULT"))? != 0 {
            break;
        }
        if !notified && cancel.load(Ordering::Acquire) {
            // The worker owns the privileged process. Cooperative cancellation
            // doesn't require a lower-integrity process to terminate it.
            notified = true;
            if let Err(e) = pipe.write_all(&[1]) {
                // A short-lived worker can reply and close between the peek
                // and the cancel write. Its buffered result still takes priority.
                if matches!(available(&pipe), Ok(1..)) {
                    break;
                }
                return Err(io_error("WORKER_CANCEL")(e));
            }
        }
        thread::sleep(POLL);
    }
    receive(&mut pipe).map_err(io_error("WORKER_RESULT"))?
}

fn verify_parent(pipe: &File, pid: u32) -> io::Result<OwnedHandle> {
    let mut actual = 0;
    if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut actual) } == 0
        || actual != pid
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "调用进程不匹配",
        ));
    }
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    let process = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut buffer = vec![0u16; 32768];
    let mut len = buffer.len() as u32;
    if unsafe {
        QueryFullProcessImageNameW(process.as_raw_handle(), 0, buffer.as_mut_ptr(), &mut len)
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let parent = PathBuf::from(std::ffi::OsString::from_wide(&buffer[..len as usize]));
    if fs::canonicalize(parent)? != fs::canonicalize(env::current_exe()?)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "调用进程与执行助手不属于同一程序",
        ));
    }
    Ok(process)
}

fn console_file(name: &str, write: bool) -> io::Result<File> {
    OpenOptions::new().read(!write).write(write).open(name)
}
fn console_line(line: &str) {
    if let Ok(output) = console_file("CONOUT$", true) {
        let chars: Vec<_> = line.encode_utf16().collect();
        let mut written = 0;
        unsafe {
            WriteConsoleW(
                output.as_raw_handle(),
                chars.as_ptr(),
                chars.len() as u32,
                &mut written,
                null(),
            );
        }
    }
}

fn execute(request: Request, pipe: &mut WorkerPipe, parent: OwnedHandle) -> Result<()> {
    // After the request frame the only incoming byte means cancel. Check at
    // the launch boundary itself, including loss of the parent connection.
    let cancelled = || !matches!(available(&pipe.file), Ok(0));
    if cancelled() {
        return Err(RunError::cancelled());
    }
    let leases =
        AssetLeases::accept(&request.leases, &parent).map_err(io_error("ACQUIRE_SCRIPT_ASSETS"))?;
    drop(parent);
    let s = request.script;
    let materialize = s.source == Source::Inline
        && !matches!(
            s.interpreter,
            Interpreter::WindowsPowerShell | Interpreter::PowerShell7
        )
        && !(s.interpreter == Interpreter::Custom
            && s.profile
                .as_ref()
                .is_some_and(|p| p.passing == Passing::Text));
    let protected = (s.elevated && materialize)
        .then(super::elevated_temp::ElevatedTemp::new)
        .transpose()?;
    let temp = protected.as_ref().map(|t| &t.path).unwrap_or(&request.temp);
    let spec = prepare::prepare(prepare::validate_process(&s)?, temp, &request.home)?;
    if cancelled() {
        return Err(RunError::cancelled());
    }
    if s.mode == RunMode::Silent {
        let outcome = capture::run(&spec, cancelled, &leases);
        return pipe.reply(outcome).map_err(io_error("WORKER_REPLY"));
    }
    let terminal = s.mode == RunMode::Terminal;
    if terminal {
        if unsafe { AllocConsole() } == 0 {
            return Err(io_error("ALLOCATE_CONSOLE")(io::Error::last_os_error()));
        }
        unsafe {
            SetConsoleTitleW(capture::wide(OsStr::new(&s.name)).as_ptr());
            let window = GetConsoleWindow();
            if !window.is_null() {
                ShowWindow(window, SW_SHOW);
            }
        }
    }
    let input = if terminal { "CONIN$" } else { "NUL" };
    let output = if terminal { "CONOUT$" } else { "NUL" };
    let stdio = [
        console_file(input, false).map_err(io_error("INPUT_HANDLE"))?,
        console_file(output, true).map_err(io_error("OUTPUT_HANDLE"))?,
        console_file(output, true).map_err(io_error("OUTPUT_HANDLE"))?,
    ];
    if cancelled() {
        return Err(RunError::cancelled());
    }
    let target: OwnedHandle = if leases.is_empty() {
        let mut cmd = spec.command();
        if !terminal {
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let [input, out, err] = stdio;
        cmd.stdin(input).stdout(out).stderr(err);
        if cancelled() {
            return Err(RunError::cancelled());
        }
        cmd.spawn().map_err(io_error("START_PROCESS"))?.into()
    } else {
        capture::spawn_with_assets(&spec, &stdio, cancelled, &leases, terminal)?
    };
    // The actual target process exists now. Terminal sessions and launched
    // applications continue after the original invocation, or the Host, exits.
    let reply = pipe
        .reply(Ok(RunResult::default()))
        .map_err(io_error("WORKER_REPLY"));
    if terminal || spec.temp.is_some() || !leases.is_empty() {
        if unsafe { WaitForSingleObject(target.as_raw_handle(), INFINITE) } != WAIT_OBJECT_0 {
            return Err(io_error("WAIT_PROCESS")(io::Error::last_os_error()));
        }
    }
    drop((leases, spec, protected));
    if terminal {
        let mut code = 0;
        if unsafe { GetExitCodeProcess(target.as_raw_handle(), &mut code) } == 0 {
            return Err(io_error("EXIT_CODE")(io::Error::last_os_error()));
        }
        if code == 0 {
            console_line("\r\n按 Enter 关闭此窗口。\r\n");
        } else {
            console_line(&format!(
                "\r\n退出码 {}。按 Enter 关闭此窗口。\r\n",
                code as i32
            ));
        }
        if let Ok(input) = console_file("CONIN$", false) {
            let _ = io::BufReader::new(input).read_until(b'\n', &mut vec![]);
        }
    }
    reply
}

fn worker(pid: u32, id: Uuid) -> io::Result<()> {
    // Explicit anonymous impersonation level: the lower-integrity pipe
    // server must never be able to impersonate an elevated client token.
    let mut pipe = OpenOptions::new()
        .read(true)
        .write(true)
        .security_qos_flags(SECURITY_ANONYMOUS)
        .open(pipe_name(id))?;
    let parent = verify_parent(&pipe, pid)?;
    let request: Request = receive(&mut pipe)?;
    let mut pipe = WorkerPipe {
        file: pipe,
        reply_started: false,
    };
    if let Err(error) = execute(request, &mut pipe, parent) {
        if pipe.reply_started {
            // A terminal can outlive its launch receipt. Its subsequent
            // cleanup failure is local to this worker.
            return Err(io::Error::other(error.step));
        }
        pipe.reply(Err(error))?;
    }
    Ok(())
}

pub fn helper_entry() -> Option<i32> {
    let mut args = env::args_os().skip(1);
    if args.next()?.as_os_str() != OsStr::new(FLAG) {
        return None;
    }
    let code = (|| {
        let pid = args.next()?.to_str()?.parse::<u32>().ok()?;
        let id = Uuid::parse_str(args.next()?.to_str()?).ok()?;
        if args.next().is_some() {
            return None;
        }
        worker(pid, id).ok()?;
        Some(0)
    })()
    .unwrap_or(1);
    Some(code)
}
