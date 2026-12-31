use std::{
    fs,
    io::ErrorKind,
    sync::{
        Arc, Mutex, OnceLock,
        mpsc::{self, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileState {
    Available,
    Missing,
    Unknown,
}
#[derive(Debug, Clone)]
pub struct FileCheck {
    pub path: String,
    pub state: FileState,
}
struct Job {
    path: String,
    index: usize,
    deadline: Instant,
    reply: mpsc::Sender<(usize, FileState)>,
}

// A stalled SMB driver can retain a thread after the caller's deadline. A bounded pool prevents retries
// from accumulating an unlimited number of blocking OS calls. No disk probes run during list browsing.
fn workers() -> &'static SyncSender<Job> {
    static POOL: OnceLock<SyncSender<Job>> = OnceLock::new();
    POOL.get_or_init(|| {
        let (send, recv) = mpsc::sync_channel::<Job>(256);
        let recv = Arc::new(Mutex::new(recv));
        for _ in 0..4 {
            let inbox = recv.clone();
            let _ = thread::Builder::new()
                .name("clipboard-file-check".into())
                .spawn(move || {
                    loop {
                        let job = match inbox.lock() {
                            Ok(rx) => rx.recv(),
                            Err(_) => break,
                        };
                        let Ok(job) = job else { break };
                        let state = if Instant::now() >= job.deadline {
                            FileState::Unknown
                        } else {
                            inspect(&job.path)
                        };
                        let _ = job.reply.send((job.index, state));
                    }
                });
        }
        send
    })
}
fn inspect(path: &str) -> FileState {
    if !std::path::Path::new(path).is_absolute() {
        return FileState::Unknown;
    }
    match fs::metadata(path) {
        Ok(_) => FileState::Available,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            // A down share, disconnected mapped drive or ejected removable disk is not proof of deletion.
            // Only a live volume/share root permits interpreting FILE/PATH_NOT_FOUND as missing.
            let p = std::path::Path::new(path);
            if p.ancestors()
                .last()
                .is_some_and(|root| fs::metadata(root).is_ok())
            {
                FileState::Missing
            } else {
                FileState::Unknown
            }
        }
        Err(_) => FileState::Unknown,
    }
}
pub fn check_files(paths: Vec<String>) -> Vec<FileCheck> {
    let mut out = paths
        .into_iter()
        .map(|path| FileCheck {
            path,
            state: FileState::Unknown,
        })
        .collect::<Vec<_>>();
    let deadline = Instant::now() + Duration::from_millis(1500);
    let (reply, rx) = mpsc::channel();
    let mut pending = 0;
    for (index, check) in out.iter().enumerate() {
        if Instant::now() >= deadline {
            break;
        }
        if workers()
            .try_send(Job {
                path: check.path.clone(),
                index,
                deadline,
                reply: reply.clone(),
            })
            .is_ok()
        {
            pending += 1;
        }
    }
    drop(reply);
    for _ in 0..pending {
        let Ok((index, state)) =
            rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        else {
            break;
        };
        out[index].state = state;
    }
    out
}
