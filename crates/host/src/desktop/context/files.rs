//! File choices are atomic. Resolve one view at invocation, then re-read
//! that exact view before handing any path to an authorized consumer.
use super::{
    CAPTURE_BUDGET, Focus, SelectionApi, SelectionAuthority, Stamp, Worker, items::ItemView,
};
use crate::desktop::foreground::Source;
use std::{
    path::Path,
    sync::{Arc, Weak, mpsc},
    time::{Duration, Instant},
};

#[derive(Clone)]
pub(in crate::desktop) struct Snapshot {
    origin: Origin,
    paths: Arc<[String]>,
}

impl std::fmt::Debug for Snapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileSelection")
            .field("count", &self.paths.len())
            .finish()
    }
}

#[derive(Clone)]
enum Origin {
    Shell(Focus),
    Items {
        root: usize,
        lease: Arc<()>,
        copied: bool,
    },
}

// Only a missing provider permits another provider to answer. A changed,
// partial, empty or oversized selection must not turn into a subset.
pub(in crate::desktop) enum FileRead {
    Unsupported,
    NoSelection,
    Selected(Vec<String>),
}

impl FileRead {
    fn paths(self) -> Option<Vec<String>> {
        match self {
            Self::Selected(paths) => Some(paths),
            _ => None,
        }
    }
}

impl Snapshot {
    pub(super) fn root(&self) -> usize {
        match &self.origin {
            Origin::Shell(focus) => focus.root,
            Origin::Items { root, .. } => *root,
        }
    }

    pub(super) fn paths(&self) -> &[String] {
        &self.paths
    }

    pub(super) fn copied(&self) -> bool {
        matches!(&self.origin, Origin::Items { copied: true, .. })
    }

    pub(super) fn verify(&self, source: &Source) -> Option<Vec<String>> {
        let valid = || {
            source.observable()
                && !source.cancelled()
                && source.origin_window().matches(self.root())
        };
        if !valid() {
            return None;
        }
        let deadline = Instant::now() + CAPTURE_BUDGET;
        let paths = match &self.origin {
            Origin::Shell(focus) => query(&SHELL, *focus, deadline)?.paths()?,
            Origin::Items { lease, copied, .. } => {
                match query(&LISTS, ListQuery::Verify(Arc::downgrade(lease)), deadline)? {
                    ListRead::Direct(paths) if !*copied => paths,
                    // The provider has no paths. Never repeat a copy to verify it.
                    ListRead::SameRows if *copied && valid() => return Some(self.paths.to_vec()),
                    _ => return None,
                }
            }
        };
        (valid() && paths.as_slice() == self.paths()).then_some(paths)
    }
}

pub(super) fn capture(
    shell: Option<Focus>,
    stamp: Option<Stamp>,
    deadline: Instant,
    authorize: SelectionAuthority,
) -> Option<Snapshot> {
    if let Some(focus) = shell {
        match query(&SHELL, focus, deadline)? {
            FileRead::Selected(paths) => {
                return Some(Snapshot {
                    origin: Origin::Shell(focus),
                    paths: paths.into(),
                });
            }
            FileRead::NoSelection => return None,
            FileRead::Unsupported => {}
        }
    }
    let stamp = stamp.filter(|s| s.current())?;
    let lease = Arc::new(());
    let (paths, copied) = match query(
        &LISTS,
        ListQuery::Pin(stamp, Arc::downgrade(&lease), authorize),
        deadline,
    )? {
        ListRead::Direct(paths) => (paths, false),
        ListRead::Copied(paths) => (paths, true),
        ListRead::SameRows => return None,
    };
    stamp.current().then(|| Snapshot {
        origin: Origin::Items {
            root: stamp.window,
            lease,
            copied,
        },
        paths: paths.into(),
    })
}

pub(super) const MAX_ITEMS: usize = 128;
pub(super) const MAX_BYTES: usize = 48 * 1024;

pub(in crate::desktop) fn collect_paths(
    count: usize,
    mut item: impl FnMut(usize) -> Option<String>,
) -> Option<Vec<String>> {
    if !(1..=MAX_ITEMS).contains(&count) {
        return None;
    }
    let mut paths = Vec::with_capacity(count);
    let mut bytes = 1;
    for i in 0..count {
        let path = item(i)?;
        if !Path::new(&path).is_absolute() || path.chars().any(char::is_control) {
            return None;
        }
        bytes += encoded_bytes(&path);
        if bytes > MAX_BYTES {
            return None;
        }
        paths.push(path);
    }
    Some(paths)
}

pub(in crate::desktop) fn encoded_bytes(path: &str) -> usize {
    // JSON string delimiters, separator and escape characters.
    path.len() + 3 + path.bytes().filter(|b| matches!(b, b'\\' | b'"')).count()
}

type Job<T, R = FileRead> = (T, Instant, mpsc::SyncSender<R>);

fn query<T: Send + 'static, R: Send + 'static>(
    worker: &'static Worker<Job<T, R>>,
    input: T,
    deadline: Instant,
) -> Option<R> {
    let (tx, rx) = mpsc::sync_channel(1);
    if Instant::now() >= deadline || worker.enqueue((input, deadline, tx)).is_err() {
        return None;
    }
    let paths = rx
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .ok()?;
    (Instant::now() < deadline).then_some(paths)
}

static SHELL: Worker<Job<Focus>> = Worker::new("lesportal-shell-selection", 1, |jobs| {
    for (focus, deadline, reply) in jobs {
        let _ = reply.try_send(focus.files(deadline));
    }
});

enum ListQuery {
    Pin(Stamp, Weak<()>, SelectionAuthority),
    Verify(Weak<()>),
}

pub(super) enum ListRead {
    Direct(Vec<String>),
    Copied(Vec<String>),
    SameRows,
}

type ListJob = Job<ListQuery, ListRead>;

// UIA elements never leave their MTA or get looked up by process name.
// Only live snapshots retain a reference to their original list provider.
static LISTS: Worker<ListJob> = Worker::new("lesportal-list-selection", 1, |jobs| {
    let mut session = None;
    let mut views: Vec<(Weak<()>, ItemView)> = Vec::new();
    loop {
        views.retain(|(key, _)| key.strong_count() != 0);
        let (query, deadline, reply) = if views.is_empty() {
            let Ok(job) = jobs.recv() else { break };
            job
        } else {
            match jobs.recv_timeout(Duration::from_secs(1)) {
                Ok(job) => job,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        };
        let result = (|| {
            let reader = SelectionApi::get(&mut session, deadline).ok()?;
            match query {
                ListQuery::Pin(stamp, lease, authorize) => {
                    let (view, result) = ItemView::capture(&reader, stamp, authorize)?;
                    if !stamp.current() || lease.strong_count() == 0 {
                        return None;
                    }
                    views.push((lease, view));
                    Some(result)
                }
                ListQuery::Verify(lease) => {
                    let (_, view) = views.iter().find(|(key, _)| key.ptr_eq(&lease))?;
                    view.verify(&reader)
                }
            }
        })();
        if let Some(result) = result {
            let _ = reply.try_send(result);
        }
    }
});
