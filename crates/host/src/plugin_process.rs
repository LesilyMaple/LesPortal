use std::fmt;
use std::io::{self, Write};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{self, Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

const POLL_INTERVAL: Duration = Duration::from_millis(100);
// M0 示例读取到 EOF 即退出。宽限期仅用于这个开发入口。
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

pub(crate) fn host_log(message: fmt::Arguments<'_>) {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let _ = writeln!(
        io::stdout().lock(),
        "time_unix_ms={} role=host host_pid={} {message}",
        time.as_millis(),
        process::id()
    );
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PluginState {
    Idle,
    Starting,
    Running(u32),
    Exited { pid: u32, status: ExitStatus },
    Failed(String),
}

impl PluginState {
    pub(crate) fn is_active(&self) -> bool {
        matches!(self, Self::Starting | Self::Running(_))
    }
}

enum Request {
    Start(PathBuf),
    Shutdown,
}

#[derive(Clone)]
pub(crate) struct PluginControl {
    requests: Sender<Request>,
    state: Arc<Mutex<PluginState>>,
}

impl PluginControl {
    pub(crate) fn state(&self) -> PluginState {
        self.state.lock().unwrap().clone()
    }

    pub(crate) fn start(&self, path: &Path) -> io::Result<()> {
        let mut state = self.state.lock().unwrap();
        if state.is_active() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "示例进程正在启动或运行",
            ));
        }
        *state = PluginState::Starting;
        if self.requests.send(Request::Start(path.to_owned())).is_err() {
            let message = "插件主管已退出";
            *state = PluginState::Failed(message.to_owned());
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, message));
        }
        Ok(())
    }
}

pub(crate) struct PluginSupervisor {
    control: PluginControl,
    worker: Option<JoinHandle<io::Result<()>>>,
}

impl PluginSupervisor {
    pub(crate) fn new() -> io::Result<Self> {
        let (requests, receiver) = mpsc::channel();
        let state = Arc::new(Mutex::new(PluginState::Idle));
        let worker_state = Arc::clone(&state);
        let worker = thread::Builder::new()
            .name("plugin-supervisor".into())
            .spawn(move || supervise(receiver, &worker_state))?;
        Ok(Self {
            control: PluginControl { requests, state },
            worker: Some(worker),
        })
    }

    pub(crate) fn control(&self) -> PluginControl {
        self.control.clone()
    }

    pub(crate) fn shutdown(mut self) -> io::Result<()> {
        self.finish()
    }

    fn finish(&mut self) -> io::Result<()> {
        let Some(worker) = self.worker.take() else {
            return Ok(());
        };
        let _ = self.control.requests.send(Request::Shutdown);
        worker
            .join()
            .map_err(|_| io::Error::other("插件主管线程异常退出"))?
    }
}

impl Drop for PluginSupervisor {
    fn drop(&mut self) {
        if let Err(error) = self.finish() {
            host_log(format_args!("event=supervisor_shutdown_failed error={error}"));
        }
    }
}

fn supervise(receiver: Receiver<Request>, state: &Mutex<PluginState>) -> io::Result<()> {
    let mut running: Option<Child> = None;
    let mut reported_wait_error = false;
    loop {
        let request = if let Some(child) = running.as_mut() {
            match child.try_wait() {
                Ok(Some(status)) => {
                    record_exit(state, child.id(), status);
                    running = None;
                    continue;
                }
                Err(error) if !reported_wait_error => {
                    host_log(format_args!(
                        "event=plugin_wait_failed plugin_pid={} error={error}",
                        child.id()
                    ));
                    reported_wait_error = true;
                }
                _ => {}
            }
            match receiver.recv_timeout(POLL_INTERVAL) {
                Ok(request) => Some(request),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => None,
            }
        } else {
            receiver.recv().ok()
        };

        match request {
            Some(Request::Start(path)) => match spawn_example(&path) {
                Ok(child) => {
                    let pid = child.id();
                    running = Some(child);
                    reported_wait_error = false;
                    host_log(format_args!(
                        "event=plugin_started plugin_pid={pid} path={path:?}"
                    ));
                    *state.lock().unwrap() = PluginState::Running(pid);
                }
                Err(error) => {
                    host_log(format_args!(
                        "event=plugin_start_failed path={path:?} error={error}"
                    ));
                    *state.lock().unwrap() = PluginState::Failed(error.to_string());
                }
            },
            Some(Request::Shutdown) | None => {
                if let Some(mut child) = running {
                    let status = stop_child(&mut child)?;
                    record_exit(state, child.id(), status);
                }
                return Ok(());
            }
        }
    }
}

fn spawn_example(path: &Path) -> io::Result<Child> {
    let executable = path.canonicalize()?;
    let extension = executable.extension().and_then(|value| value.to_str());
    if !extension.is_some_and(|extension| extension.eq_ignore_ascii_case("exe")) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "请选择本地示例 .exe 文件",
        ));
    }
    let mut command = Command::new(executable);
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    command.stdin(Stdio::piped()).spawn()
}

fn record_exit(state: &Mutex<PluginState>, pid: u32, status: ExitStatus) {
    host_log(format_args!("event=plugin_exited plugin_pid={pid} status={status}"));
    *state.lock().unwrap() = PluginState::Exited { pid, status };
}

fn stop_child(child: &mut Child) -> io::Result<ExitStatus> {
    let pid = child.id();
    host_log(format_args!("event=plugin_stop_requested plugin_pid={pid}"));
    drop(child.stdin.take());
    let deadline = Instant::now() + SHUTDOWN_GRACE;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(POLL_INTERVAL),
            Ok(None) => break,
            Err(error) => {
                host_log(format_args!("event=plugin_wait_failed plugin_pid={pid} error={error}"));
                break;
            }
        }
    }
    host_log(format_args!("event=plugin_force_stop_requested plugin_pid={pid}"));
    if let Err(error) = child.kill() {
        // 最后一次轮询和强停请求之间，进程也可能已自行退出。
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        return Err(error);
    }
    child.wait()
}
