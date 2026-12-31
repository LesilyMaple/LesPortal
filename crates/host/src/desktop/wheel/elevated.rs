//! The normal process owns all policy, drawing and actions. The other process
//! reports one locally observed gesture at a time. The reply to a press only
//! sets the drag threshold and injection filter. There is no input command.
mod helper;
mod transport;

use super::*;
use std::{io, process::ExitCode};

const READY: u32 = 1;
const PRESS: u32 = 2;
const MOVE: u32 = 3;
const SCROLL: u32 = 4;
const RELEASE: u32 = 5;
const CANCEL: u32 = 6;
const REPLAY_ERROR: u32 = 7;
const INJECTED_PRESS: u32 = 8;
const ACCEPT: [u8; 8] = *b"LPWH0002";
const PRESS_LIMIT: Duration = Duration::from_millis(50);

// A fixed-size frame; HWND values are represented by their significant low
// 32 bits. No pointers, arbitrary actions, filenames or keyboard data cross IPC.
#[derive(Clone, Copy)]
struct Event {
    kind: u32,
    point: Point,
    time: u32,
    data: [u32; 4],
}

impl Event {
    fn new(kind: u32, point: Point, time: u32) -> Self {
        Self {
            kind,
            point,
            time,
            data: [0; 4],
        }
    }
    fn surface(target: &target::Target) -> [u32; 4] {
        let r = target.receiver();
        [r.root as u32, r.root_pid, r.child as u32, r.child_pid]
    }
    fn encode(self) -> [u8; 32] {
        let mut buf = [0; 32];
        let words = [
            self.kind,
            self.point.0 as u32,
            self.point.1 as u32,
            self.time,
        ];
        for (chunk, word) in buf
            .chunks_exact_mut(4)
            .zip(words.into_iter().chain(self.data))
        {
            chunk.copy_from_slice(&word.to_le_bytes());
        }
        buf
    }
    fn decode(bytes: [u8; 32]) -> Self {
        let chunks: &[[u8; 4]; 8] = bytes.as_chunks::<4>().0.try_into().unwrap();
        let words = chunks.map(u32::from_le_bytes);
        Self {
            kind: words[0],
            point: Point(words[1] as i32, words[2] as i32),
            time: words[3],
            data: words[4..].try_into().unwrap(),
        }
    }
}

pub(crate) fn wheel_helper() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != "--wheel-helper" {
        return None;
    }
    // Never fall back to normal Host startup, even for malformed arguments.
    let result = match (args.next(), args.next(), args.next()) {
        (Some(pid), Some(id), None) => pid
            .to_str()
            .and_then(|p| p.parse::<u32>().ok())
            .zip(id.to_str())
            .is_some_and(|(pid, id)| helper::run(pid, id).is_ok()),
        _ => false,
    };
    Some(if result {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

// Keep the fixed eight-byte reply. Zero declines the press. No live setting
// updates or helper restarts are needed between gestures.
#[derive(Clone, Copy)]
struct Admission {
    threshold: Point,
    skip_injected: bool,
}

impl Admission {
    fn valid(threshold: Point) -> bool {
        (1..=1280).contains(&threshold.0) && (1..=1280).contains(&threshold.1)
    }

    fn encode(self) -> [u8; 8] {
        let Point(x, y) = self.threshold;
        let [a, b] = (x as u16).to_le_bytes();
        let [c, d] = (y as u16).to_le_bytes();
        [a, b, c, d, u8::from(self.skip_injected), 0, 0, 0]
    }

    fn decode(bytes: [u8; 8]) -> io::Result<Option<Self>> {
        match bytes {
            [0, 0, 0, 0, 0, 0, 0, 0] => Ok(None),
            [a, b, c, d, skip @ 0..=1, 0, 0, 0] => {
                let x = i32::from(u16::from_le_bytes([a, b]));
                let y = i32::from(u16::from_le_bytes([c, d]));
                let threshold = Point(x, y);
                if !Self::valid(threshold) {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                Ok(Some(Self {
                    threshold,
                    skip_injected: skip != 0,
                }))
            }
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }
}

struct Report {
    event: Event,
    answer: Option<mpsc::SyncSender<Option<Admission>>>,
}

pub(super) struct Host {
    stop: Arc<AtomicBool>,
    reports: mpsc::Receiver<Report>,
    pub(super) starting: bool,
}

impl Drop for Host {
    fn drop(&mut self) {
        // ShellExecuteEx may be waiting on the secure desktop. Never join
        // that thread from a window procedure or from an input hook.
        self.stop.store(true, Ordering::Release);
    }
}

fn serve(stop: &AtomicBool, reports: mpsc::SyncSender<Report>, thread: u32) -> io::Result<()> {
    let server = transport::Server::launch(stop)?;
    let hello = Event::decode(server.next(stop)?);
    if hello.kind != READY || stop.load(Ordering::Acquire) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    server.reply(stop, ACCEPT)?;
    // Publish the successful handshake through the same per-launch channel as
    // input. A late wake from a retired helper cannot release a newer launch.
    let mut event = hello;
    loop {
        let (answer, rx) = if matches!(event.kind, PRESS | INJECTED_PRESS) {
            let (tx, rx) = mpsc::sync_channel(1);
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        reports
            .try_send(Report { event, answer })
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        if unsafe { PostThreadMessageW(thread, HELPER_EVENT, 0, 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if let Some(rx) = rx {
            let bytes = rx
                .recv_timeout(PRESS_LIMIT)
                .ok()
                .flatten()
                .map_or([0; 8], Admission::encode);
            server.reply(stop, bytes)?;
        }
        event = Event::decode(server.next(stop)?);
        if event.kind == READY {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
}

fn failed(notices: &Notices, error: io::Error) {
    crate::platform_log::record("wheel_helper_unavailable", None, error.raw_os_error());
    let _ = notices.try_send(WheelNotice::system(
        super::WheelFailure::Elevated,
        zh!("desktop.elevatedWheelFailed"),
    ));
}

impl DriverState {
    pub(super) fn configure_helper(&mut self) {
        let enabled = self
            .latest
            .lock()
            .ok()
            .is_some_and(|s| s.as_ref().is_some_and(|i| i.enabled && i.elevated));
        if !enabled {
            if self.helper.take().is_some_and(|h| h.starting) {
                post(PREWARM, 0);
            }
            self.cancel_assisted();
            return;
        }
        if self.helper.is_some() || self.integrity >= 0x3000 {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, reports) = mpsc::sync_channel(256);
        let thread = unsafe { GetCurrentThreadId() };
        let notices = self.notices.clone();
        let shutdown = self.stopping.clone();
        let stopped = stop.clone();
        let launch = std::thread::Builder::new()
            .name("lesportal-wheel-link".into())
            .spawn(move || {
                let result = serve(&stopped, tx, thread);
                if !stopped.load(Ordering::Acquire) && !shutdown.load(Ordering::Acquire) {
                    unsafe { PostThreadMessageW(thread, HELPER_EVENT, 0, 0) };
                    if let Err(error) = result {
                        failed(&notices, error);
                    }
                }
            });
        match launch {
            Ok(_) => {
                self.helper = Some(Host {
                    stop,
                    reports,
                    starting: true,
                });
            }
            Err(e) => failed(&self.notices, e),
        }
    }

    fn cancel_assisted(&mut self) {
        if let Some(mut gesture) = self.session.take_if(|g| g.target.assisted) {
            gesture.cancel("helper_cancelled");
            self.render.send(Request::Hide(gesture.id));
        }
    }

    fn admit_press(&mut self, e: Event) -> Option<Admission> {
        if unsafe { GetTickCount() }.wrapping_sub(e.time) > PRESS_LIMIT.as_millis() as u32 {
            return None;
        }
        let target = target::Target::assisted_at(e.point).ok()?;
        if Event::surface(&target) != e.data
            || !self.begin_gesture(
                replay::Endpoint::capture(e.point),
                0,
                Some(target),
                e.kind == INJECTED_PRESS,
            )
        {
            return None;
        }
        let gesture = self.session.as_ref()?;
        if !Admission::valid(gesture.threshold) {
            self.cancel_assisted();
            return None;
        }
        Some(Admission {
            threshold: gesture.threshold,
            skip_injected: gesture.inputs.skip_injected,
        })
    }

    pub(super) fn helper_event(&mut self) {
        let Some(helper) = &mut self.helper else {
            return;
        };
        let report = match helper.reports.try_recv() {
            Ok(report) => report,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                if helper.starting {
                    post(PREWARM, 0);
                }
                self.helper = None;
                self.cancel_assisted();
                return;
            }
        };
        let e = report.event;
        if e.kind == READY {
            helper.starting = false;
            post(PREWARM, 0);
            return;
        }
        if let Some(reply) = report.answer {
            if reply.try_send(self.admit_press(e)).is_err() {
                self.cancel_assisted();
            }
            return;
        }
        if e.kind == REPLAY_ERROR {
            crate::platform_log::record("wheel_helper_replay", None, Some(e.data[0] as i32));
            let _ = self.notices.try_send(WheelNotice::system(
                super::WheelFailure::Replay,
                zh!("wheel.runtime.replay"),
            ));
            return;
        }
        self.cancel_blacklisted();
        let Some(g) = self.session.as_mut().filter(|g| g.target.assisted) else {
            return;
        };
        if super::super::interaction::busy() || unsafe { GetForegroundWindow() } != g.target.hwnd()
        {
            self.cancel_assisted();
            return;
        }
        match e.kind {
            MOVE => self.motion(e.point, e.time),
            SCROLL => {
                if let Phase::Visible { since, .. } = g.phase
                    && after(e.time, since)
                {
                    g.switch(e.data[0] as i32, e.point, &self.render);
                }
            }
            RELEASE => {
                // The authenticated helper protocol does not carry an UP injection flag.
                self.release_gesture(replay::Endpoint::capture(e.point), e.time, 0, None);
            }
            _ => self.cancel_assisted(),
        }
    }
}
