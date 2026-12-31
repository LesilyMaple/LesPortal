//! One short exchange with the authenticated clipboard session, never a
//! persistent pause. No clipboard data or executable name crosses this channel.
use lesportal_protocol::Message;
use std::{
    sync::{Condvar, Mutex},
    thread::{self, Thread},
    time::{Duration, Instant},
};

struct Endpoint {
    generation: u64,
    supported: bool,
    worker: Thread,
}

struct Registry {
    recorder: Option<(u64, bool)>,
    peers: Vec<Endpoint>,
    counter: u64,
    active: Option<Exchange>,
}

struct Exchange {
    generation: Option<u64>,
    request_id: u64,
    phase: Phase,
}

enum Phase {
    Begin { source_pid: u32, baseline: u32 },
    Waiting,
    Ready,
    End { temporary: u32, restored: u32 },
}

static SESSIONS: Mutex<Registry> = Mutex::new(Registry {
    recorder: None,
    peers: Vec::new(),
    counter: 0,
    active: None,
});
static REPLY: Condvar = Condvar::new();

// The library checks the signed package's content hash, ID and version.
// A plugin name or a feature advertised by a client alone is insufficient.
pub(crate) fn observe(recorder: Option<(u64, bool)>) {
    SESSIONS.lock().unwrap().recorder = recorder;
}

pub(crate) struct Peer(u64);

impl Peer {
    pub(crate) fn register(generation: u64, supported: bool) -> Self {
        SESSIONS.lock().unwrap().peers.push(Endpoint {
            generation,
            supported,
            worker: thread::current(),
        });
        Self(generation)
    }

    // A session that arrived after begin must not start recording mid-copy.
    pub(crate) fn can_listen(&self) -> bool {
        SESSIONS
            .lock()
            .unwrap()
            .active
            .as_ref()
            .is_none_or(|active| active.generation == Some(self.0))
    }

    pub(crate) fn next(&self) -> Option<Message> {
        let mut sessions = SESSIONS.lock().unwrap();
        let official = sessions.recorder == Some((self.0, true));
        let active = sessions
            .active
            .as_mut()
            .filter(|a| a.generation == Some(self.0))?;
        let request_id = active.request_id;
        match active.phase {
            Phase::Begin {
                source_pid,
                baseline,
            } if official => {
                active.phase = Phase::Waiting;
                Some(Message::ClipboardSelectionBegin {
                    request_id,
                    source_pid,
                    baseline,
                })
            }
            Phase::End {
                temporary,
                restored,
            } => {
                sessions.active = None;
                Some(Message::ClipboardSelectionEnd {
                    request_id,
                    temporary,
                    restored,
                })
            }
            _ => None,
        }
    }

    pub(crate) fn ready(&self, request_id: u64) {
        let mut sessions = SESSIONS.lock().unwrap();
        if let Some(active) = &mut sessions.active
            && active.generation == Some(self.0)
            && active.request_id == request_id
            && matches!(active.phase, Phase::Waiting)
        {
            active.phase = Phase::Ready;
            REPLY.notify_one();
        }
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        let mut sessions = SESSIONS.lock().unwrap();
        sessions.peers.retain(|peer| peer.generation != self.0);
        if let Some(active) = &sessions.active
            && active.generation == Some(self.0)
            && !matches!(active.phase, Phase::Ready)
        {
            sessions.active = None;
            REPLY.notify_one();
        }
    }
}

pub(super) struct Guard {
    request_id: u64,
    temporary: u32,
    restored: u32,
}

pub(super) fn begin(source_pid: u32, baseline: u32, deadline: Instant) -> Option<Guard> {
    let until = deadline.min(Instant::now() + Duration::from_millis(70));
    let mut sessions = SESSIONS.lock().unwrap();
    if sessions.active.is_some() || source_pid == 0 || baseline == 0 || Instant::now() >= until {
        return None;
    }
    // During an upgrade, or with a running legacy/unverified recorder,
    // leave the clipboard alone. An absent recorder requires no IPC.
    let generation = match sessions.peers.as_slice() {
        [] if sessions.recorder.is_none() => None,
        [peer] if peer.supported && sessions.recorder == Some((peer.generation, true)) => {
            peer.worker.unpark();
            Some(peer.generation)
        }
        _ => return None,
    };
    sessions.counter += 1;
    let request_id = sessions.counter;
    let guard = Guard {
        request_id,
        temporary: 0,
        restored: 0,
    };
    sessions.active = Some(Exchange {
        generation,
        request_id,
        phase: if generation.is_some() {
            Phase::Begin {
                source_pid,
                baseline,
            }
        } else {
            Phase::Ready
        },
    });
    let Some(generation) = generation else {
        return Some(guard);
    };
    let (sessions, _) = REPLY
        .wait_timeout_while(
            sessions,
            until.saturating_duration_since(Instant::now()),
            |s| {
                s.active
                    .as_ref()
                    .is_some_and(|a| a.request_id == request_id && !matches!(a.phase, Phase::Ready))
            },
        )
        .unwrap();
    let ready = Instant::now() < until
        && sessions.recorder == Some((generation, true))
        && matches!(sessions.peers.as_slice(), [peer] if peer.generation == generation)
        && sessions
            .active
            .as_ref()
            .is_some_and(|a| a.request_id == request_id && matches!(a.phase, Phase::Ready));
    drop(sessions);
    // On timeout, dropping the guard cancels a queued Begin or pairs an
    // already dispatched one with End. No lock is held across pipe I/O.
    ready.then_some(guard)
}

impl Guard {
    pub(super) fn finish(mut self, temporary: u32, restored: u32) {
        self.temporary = temporary;
        self.restored = restored;
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let mut sessions = SESSIONS.lock().unwrap();
        let Some(active) = &sessions.active else {
            return;
        };
        if active.request_id != self.request_id {
            return;
        }
        if !matches!(active.phase, Phase::Begin { .. })
            && let Some(peer) = sessions
                .peers
                .iter()
                .find(|p| Some(p.generation) == active.generation)
        {
            peer.worker.unpark();
            sessions.active.as_mut().unwrap().phase = Phase::End {
                temporary: self.temporary,
                restored: self.restored,
            };
        } else {
            sessions.active = None;
        }
    }
}
