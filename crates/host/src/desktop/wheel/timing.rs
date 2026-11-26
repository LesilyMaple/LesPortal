use std::{
    ffi::OsStr,
    fs::File,
    io::{self, BufWriter, Write},
    path::PathBuf,
    ptr::null_mut,
    sync::{
        RwLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::HWND,
    System::SystemInformation::GetTickCount,
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        WindowsAndMessaging::{
            EVENT_SYSTEM_MENUPOPUPSTART, GetForegroundWindow, GetWindowThreadProcessId,
            WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
        },
    },
};

const OBSERVATION: Duration = Duration::from_secs(3);
static ENABLED: AtomicBool = AtomicBool::new(false);
static SEQUENCE: AtomicUsize = AtomicUsize::new(0);
static LAST_UP: AtomicU64 = AtomicU64::new(0);
static DROPPED: AtomicUsize = AtomicUsize::new(0);
static OUTPUT: RwLock<Option<mpsc::SyncSender<Record>>> = RwLock::new(None);

pub(super) struct Guard {
    hook: HWINEVENTHOOK,
    writer: Option<JoinHandle<()>>,
}

pub(super) fn start() -> Guard {
    let mut guard = Guard {
        hook: null_mut(),
        writer: None,
    };
    if std::env::var_os("LESPORTAL_RIGHT_CLICK_TRACE").as_deref() != Some(OsStr::new("1")) {
        return guard;
    }
    let Ok(mut output) = OUTPUT.write() else {
        return guard;
    };
    if output.is_some() {
        return guard;
    }
    let directory = std::env::var_os("TEMP")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let Ok(file) = File::create(directory.join("LesPortal-right-click.log")) else {
        return guard;
    };
    let origin = Instant::now();
    let (send, receive) = mpsc::sync_channel(1024);
    let hook = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_MENUPOPUPSTART,
            EVENT_SYSTEM_MENUPOPUPSTART,
            null_mut(),
            Some(menu_event),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };
    let listening = !hook.is_null();
    match thread::Builder::new()
        .name("lesportal-right-click-trace".into())
        .spawn(move || {
            let _ = write_log(file, origin, listening, receive);
        }) {
        Ok(writer) => {
            guard = Guard {
                hook,
                writer: Some(writer),
            };
            *output = Some(send);
            SEQUENCE.store(0, Ordering::Relaxed);
            LAST_UP.store(0, Ordering::Relaxed);
            DROPPED.store(0, Ordering::Relaxed);
            ENABLED.store(true, Ordering::Release);
        }
        Err(_) if listening => unsafe {
            let _ = UnhookWinEvent(hook);
        },
        Err(_) => {}
    }
    guard
}

impl Drop for Guard {
    fn drop(&mut self) {
        let Some(writer) = self.writer.take() else {
            return;
        };
        ENABLED.store(false, Ordering::Release);
        if !self.hook.is_null() {
            unsafe { UnhookWinEvent(self.hook) };
        }
        OUTPUT
            .write()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        let _ = writer.join();
    }
}

pub(super) fn new_click() -> usize {
    if ENABLED.load(Ordering::Acquire) {
        SEQUENCE.fetch_add(1, Ordering::Relaxed).wrapping_add(1)
    } else {
        0
    }
}

pub(super) fn target(id: usize, pid: u32) {
    emit(id, Event::Target(pid));
}

pub(super) fn mark(id: usize, stage: &'static str) {
    emit(id, Event::Stage(stage, None));
}

pub(super) fn mouse(id: usize, stage: &'static str, event_time: u32) {
    emit(id, Event::Stage(stage, Some(event_time)));
}

enum Event {
    Stage(&'static str, Option<u32>),
    Target(u32),
    Menu {
        event_tick: u32,
        pid: u32,
        foreground: bool,
    },
}

struct Record {
    at: Instant,
    tick: u32,
    id: usize,
    event: Event,
}

fn emit(id: usize, event: Event) {
    if !ENABLED.load(Ordering::Acquire) {
        return;
    }
    let at = Instant::now();
    let tick = unsafe { GetTickCount() };
    if matches!(event, Event::Stage("physical_up", _)) {
        // Use an extra bit to distinguish an actual tick of zero from an uninitialized session.
        LAST_UP.store((1u64 << 32) | u64::from(tick), Ordering::Relaxed);
    }
    send(Record {
        at,
        tick,
        id,
        event,
    });
}

fn send(record: Record) {
    let sent = OUTPUT.try_read().ok().is_some_and(|output| {
        output
            .as_ref()
            .is_some_and(|tx| tx.try_send(record).is_ok())
    });
    if !sent {
        DROPPED.fetch_add(1, Ordering::Relaxed);
    }
}

unsafe extern "system" fn menu_event(
    _: HWINEVENTHOOK,
    _: u32,
    hwnd: HWND,
    _: i32,
    _: i32,
    _: u32,
    event_tick: u32,
) {
    let at = Instant::now();
    let tick = unsafe { GetTickCount() };
    let last = LAST_UP.load(Ordering::Relaxed);
    if last == 0 || tick.wrapping_sub(last as u32) > OBSERVATION.as_millis() as u32 {
        return;
    }
    let mut pid = 0;
    if unsafe { GetWindowThreadProcessId(hwnd, &mut pid) } == 0 {
        return;
    }
    let mut foreground = 0;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut foreground) };
    send(Record {
        at,
        tick,
        id: 0,
        event: Event::Menu {
            event_tick,
            pid,
            foreground: pid == foreground,
        },
    });
}

struct Release {
    id: usize,
    event_tick: u32,
    deadline: Instant,
    pid: Option<u32>,
}

fn write_log(
    file: File,
    origin: Instant,
    listening: bool,
    records: mpsc::Receiver<Record>,
) -> io::Result<()> {
    let mut out = BufWriter::new(file);
    writeln!(
        out,
        "LesPortal right-click trace host_pid={}",
        std::process::id()
    )?;
    writeln!(
        out,
        "menu_listener={} window_ms=3000",
        if listening { "active" } else { "unavailable" }
    )?;
    writeln!(
        out,
        "at_ms 为本进程观察时间，event_tick_ms 为系统事件时间，age_ms 为观察时的事件年龄。菜单事件仅作为候选，系统可能漏报。"
    )?;
    out.flush()?;
    let mut target = None;
    let mut waiting: Option<Release> = None;
    loop {
        let received = if let Some(release) = &waiting {
            records.recv_timeout(release.deadline.saturating_duration_since(Instant::now()))
        } else {
            records
                .recv()
                .map_err(|_| mpsc::RecvTimeoutError::Disconnected)
        };
        let record = match received {
            Ok(record) => record,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(release) = waiting.take() {
                    writeln!(
                        out,
                        "click={} stage=no_menu_candidate_within_3000ms",
                        release.id
                    )?;
                    out.flush()?;
                }
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        let ms = record.at.saturating_duration_since(origin).as_secs_f64() * 1000.0;
        match record.event {
            Event::Target(pid) => target = Some((record.id, pid)),
            Event::Stage(stage, event_tick) => {
                write!(
                    out,
                    "at_ms={ms:.3} click={} stage={stage} observed_tick_ms={}",
                    record.id, record.tick
                )?;
                if let Some(source) = event_tick {
                    write!(
                        out,
                        " event_tick_ms={source} age_ms={}",
                        record.tick.wrapping_sub(source) as i32
                    )?;
                }
                writeln!(out)?;
                if stage == "physical_down" {
                    target = None;
                    if let Some(old) = waiting.take() {
                        writeln!(
                            out,
                            "click={} stage=observation_ended_by_next_click",
                            old.id
                        )?;
                    }
                }
                if listening && let ("physical_up", Some(source)) = (stage, event_tick) {
                    waiting = Some(Release {
                        id: record.id,
                        event_tick: source,
                        deadline: record.at + OBSERVATION,
                        pid: target
                            .filter(|(id, _)| *id == record.id)
                            .map(|(_, pid)| pid),
                    });
                }
            }
            Event::Menu {
                event_tick,
                pid,
                foreground,
            } => {
                let Some(release) = &waiting else { continue };
                let since_up = event_tick.wrapping_sub(release.event_tick);
                if since_up > OBSERVATION.as_millis() as u32
                    || !release.pid.map_or(foreground, |p| p == pid)
                {
                    continue;
                }
                writeln!(
                    out,
                    "at_ms={ms:.3} click={} stage=menu_popup_candidate match={} observed_tick_ms={} event_tick_ms={event_tick} age_ms={} since_physical_up_ms={since_up}",
                    release.id,
                    if release.pid.is_some() {
                        "target_process"
                    } else {
                        "foreground_and_time_only"
                    },
                    record.tick,
                    record.tick.wrapping_sub(event_tick) as i32
                )?;
                waiting = None;
            }
        }
        out.flush()?;
    }
    if let Some(release) = waiting {
        writeln!(out, "click={} stage=observation_ended_by_exit", release.id)?;
    }
    writeln!(
        out,
        "trace_end dropped_records={}",
        DROPPED.load(Ordering::Relaxed)
    )?;
    out.flush()
}
