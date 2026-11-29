mod countdown;
mod toolbar;
use crate::{editor::Run, geometry::Area, ipc::Ticket, media};
use gpui_kit::*;
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::{Rc, Weak},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    Preparing,
    Countdown,
    Starting,
    Recording,
    Pausing,
    Paused,
    Resuming,
    Finalizing,
    Closing,
    Error,
}
impl Phase {
    fn shows_clock(self) -> bool {
        matches!(
            self,
            Self::Recording | Self::Pausing | Self::Paused | Self::Resuming
        )
    }
    fn paused_border(self) -> bool {
        matches!(self, Self::Pausing | Self::Paused | Self::Resuming)
    }
}

pub(super) const RECORDING_COLOR: u32 = 0xe53935;
const PAUSED_COLOR: u32 = 0xf9a825;
pub(super) enum Command {
    Pause,
    Resume,
    Stop,
    Keep,
    Save(PathBuf),
    Discard,
}
pub(super) enum Failure {
    Start,
    Capture,
    Finalize,
}
impl Failure {
    fn labels(&self) -> (&'static str, &'static str) {
        match self {
            Self::Start => ("录屏准备失败", "RECORDING_START_FAILED"),
            Self::Capture => ("录屏采集失败", "RECORDING_CAPTURE_FAILED"),
            Self::Finalize => ("录屏收尾失败", "RECORDING_FINALIZE_FAILED"),
        }
    }
}
pub(super) enum Event {
    Countdown(Option<u8>, mpsc::Sender<()>),
    Clock(Phase, Duration),
    Finalizing,
    Ready(PathBuf, PathBuf, Duration),
    Failed(Failure, String, Option<PathBuf>),
    PreviewError(String),
    SavedWithRecovery,
    Saved,
    Closed,
}

pub(super) struct Session {
    id: String,
    pub(super) commands: mpsc::Sender<Command>,
    cancelled: Arc<AtomicBool>,
    commit_gate: Arc<Mutex<()>>,
    events: async_channel::Sender<Event>,
    failure: Cell<Option<&'static str>>,
}
thread_local! {static ACTIVE:RefCell<Weak<Session>>=const{RefCell::new(Weak::new())};}
impl Session {
    // Only a local dismissal acknowledges the error shown in this window.
    // Host cancellation still interrupts the session through stop().
    fn close_controls(&self, run: &Run, cx: &mut App) {
        if let Some(stage) = self.failure.get()
            && !self.cancelled.load(Ordering::Acquire)
        {
            run.finish(Err(stage.to_owned()), cx);
        } else if !self.stop() {
            run.finish(Ok(None), cx);
        }
    }
    pub(super) fn stop(&self) -> bool {
        let _commit = self.commit_gate.lock().unwrap_or_else(|e| e.into_inner());
        self.cancelled.store(true, Ordering::Release);
        // If the actor already exited, its terminal event is ahead of this
        // fallback in the UI queue. A successful rename must still report Saved.
        self.commands.send(Command::Keep).is_ok() || self.events.try_send(Event::Closed).is_ok()
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn cancel(id: &str) -> bool {
    ACTIVE.with(|state| {
        state
            .borrow()
            .upgrade()
            .is_some_and(|s| s.id == id && s.stop())
    })
}

// The click-through countdown never takes keyboard focus from the recorded app.
fn countdown_second(commands: &mpsc::Receiver<Command>, ticket: &Ticket) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE};
    let end = Instant::now() + Duration::from_secs(1);
    loop {
        if ticket.cancelled.load(Ordering::Acquire) {
            return false;
        }
        if unsafe { GetAsyncKeyState(i32::from(VK_ESCAPE)) } < 0 {
            ticket.cancel();
            return false;
        }
        let remaining = end.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return true;
        }
        if !matches!(
            commands.recv_timeout(remaining.min(Duration::from_millis(25))),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            return false;
        }
    }
}

fn worker(
    area: Area,
    cmd: mpsc::Receiver<Command>,
    events: &async_channel::Sender<Event>,
    ticket: &Ticket,
) -> Result<(), String> {
    let cancelled = ticket.cancelled.as_ref();
    let gate = &ticket.commit_gate;
    let send = |event| events.send_blocking(event).is_ok();
    ticket.diagnostic("info", "RECORDING_STARTING");
    let root = PathBuf::from(
        std::env::var_os("LESPORTAL_PLUGIN_DATA_DIR").ok_or("Host 没有提供插件数据目录")?,
    )
    .join("recordings");
    let selected = media::recording_region(area.x, area.y, area.w as u32, area.h as u32)?;
    let prepared = media::Recording::prepare(selected, cancelled)?;
    // Wait for the compositor before timing each digit and before opening the first segment.
    for second in [Some(3), Some(2), Some(1), None] {
        let (shown, ack) = mpsc::channel();
        if !send(Event::Countdown(second, shown)) {
            return Ok(());
        }
        while !cancelled.load(Ordering::Acquire) {
            match ack.recv_timeout(Duration::from_millis(100)) {
                Ok(()) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
        if cancelled.load(Ordering::Acquire)
            || (second.is_some() && !countdown_second(&cmd, ticket))
        {
            send(Event::Closed);
            return Ok(());
        }
    }
    let mut rec = media::Recording::start(prepared, &root, cancelled)?;
    ticket.diagnostic("info", "RECORDING_STARTED");
    let directory = rec.recovery_directory();
    let mut phase = Phase::Recording;
    let mut exported = false;
    let mut last = None;
    loop {
        let mut ended = false;
        if matches!(phase, Phase::Recording | Phase::Paused)
            && last.is_none_or(|t: Instant| t.elapsed() >= Duration::from_millis(250))
        {
            if phase == Phase::Recording
                && let Err(e) = rec.check_running()
            {
                if !rec.has_segments() {
                    send(Event::Failed(Failure::Capture, e, Some(directory)));
                    return Ok(());
                }
                // A driver can exit after writing usable clusters. Try the same
                // validated remux as an explicit Stop before declaring failure.
                ticket.diagnostic("warn", "RECORDING_CAPTURE_ENDED");
                ended = true;
            }
            if !send(Event::Clock(phase, rec.elapsed())) {
                let _ = rec.pause();
                return Ok(());
            }
            last = Some(Instant::now());
        }
        let command = if ended {
            Command::Stop
        } else {
            match cmd.recv_timeout(Duration::from_millis(100)) {
                Ok(c) => c,
                Err(mpsc::RecvTimeoutError::Timeout) if cancelled.load(Ordering::Acquire) => {
                    Command::Keep
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    if phase == Phase::Recording {
                        let _ = rec.pause();
                    }
                    return Ok(());
                }
            }
        };
        let command = if cancelled.load(Ordering::Acquire) {
            Command::Keep
        } else {
            command
        };
        let failure_stage = match &command {
            Command::Save(_) | Command::Discard => None,
            Command::Stop => Some(Failure::Finalize),
            _ => Some(Failure::Capture),
        };
        let result = match command {
            Command::Pause if phase == Phase::Recording => {
                rec.pause().map(|_| phase = Phase::Paused)
            }
            Command::Resume if phase == Phase::Paused => {
                let _commit = gate.lock().unwrap_or_else(|e| e.into_inner());
                if cancelled.load(Ordering::Acquire) {
                    send(Event::Closed);
                    return Ok(());
                }
                rec.resume().map(|_| phase = Phase::Recording)
            }
            Command::Stop if matches!(phase, Phase::Recording | Phase::Paused) => {
                if ended {
                    send(Event::Finalizing);
                }
                ticket.diagnostic("info", "RECORDING_FINALIZING");
                rec.finish(cancelled).map(|path| {
                    phase = Phase::Finalizing;
                    ticket.diagnostic("info", "RECORDING_MP4_READY");
                    send(Event::Ready(path, directory.clone(), rec.elapsed()));
                })
            }
            Command::Keep => {
                if phase == Phase::Recording {
                    let _ = rec.pause();
                }
                send(if exported {
                    Event::Saved
                } else {
                    Event::Closed
                });
                return Ok(());
            }
            Command::Save(path) if !exported => {
                ticket.diagnostic("info", "MP4_EXPORT_STARTED");
                if let Err(e) = rec.save(&path, ticket) {
                    Err(e)
                } else {
                    exported = true;
                    ticket.diagnostic("info", "MP4_EXPORT_SAVED");
                    match rec.discard() {
                        Ok(()) => {
                            send(Event::Saved);
                            return Ok(());
                        }
                        Err(e) => {
                            // Saving succeeded even if some recovery files remain.
                            ticket.error("MP4_CLEANUP_FAILED", &e);
                            send(Event::SavedWithRecovery);
                            Ok(())
                        }
                    }
                }
            }
            Command::Discard if !exported => {
                // Confirm discard and cancellation in the same order as save.
                // Once accepted, cleanup owns only this recording's known files.
                {
                    let _commit = gate.lock().unwrap_or_else(|e| e.into_inner());
                    if cancelled.load(Ordering::Acquire) {
                        send(Event::Closed);
                        return Ok(());
                    }
                }
                match rec.discard() {
                    Ok(()) => {
                        send(Event::Closed);
                        return Ok(());
                    }
                    Err(e) => {
                        if !cancelled.load(Ordering::Acquire) {
                            ticket.error("MP4_CLEANUP_FAILED", &e);
                        }
                        Err(e)
                    }
                }
            }
            _ => Ok(()),
        };
        if let Err(e) = result {
            if cancelled.load(Ordering::Acquire) {
                send(Event::Closed);
                return Ok(());
            }
            if let Some(stage) = failure_stage {
                send(Event::Failed(stage, e, Some(directory)));
                return Ok(());
            }
            if !send(Event::PreviewError(e)) {
                return Ok(());
            }
        }
        last = None;
    }
}
struct Controls {
    run: Rc<Run>,
    area: Area,
    session: Rc<Session>,
    phase: Phase,
    notice: String,
    clock: String,
    directory: Option<PathBuf>,
    focus: FocusHandle,
    bounds: BarBounds,
    current_bounds: Area,
    countdown: Option<countdown::Countdown>,
    hints: Rc<RefCell<toolbar::ToolbarHints>>,
}

struct BarBounds {
    surface: super::Surface<'static>,
    compact: Area,
    hidden: Area,
    error: Area,
    digit_width: f32,
    colon_width: f32,
}
impl BarBounds {
    fn new(surface: &super::Surface<'_>, cx: &App) -> Self {
        let metrics = cx.text_system();
        let font = metrics.resolve_font(&font("Consolas").bold());
        Self {
            compact: surface.bounds(352., 40.),
            hidden: surface.bounds(1., 1.),
            error: surface.bounds(436., 132.),
            digit_width: f32::from(metrics.layout_width(font, px(14.), '0')),
            colon_width: f32::from(metrics.layout_width(font, px(14.), ':')),
            surface: surface.owned(),
        }
    }
    fn clock_width(&self, clock: &str) -> f32 {
        let colons = clock.bytes().filter(|ch| *ch == b':').count();
        let text =
            self.digit_width * (clock.len() - colons) as f32 + self.colon_width * colons as f32;
        // 10 + dot(10) + 8 + time + 14 + pause(32) + 6 + stop(32) + 10.
        122. + text.ceil()
    }
    fn for_phase(&self, phase: Phase, clock: &str) -> Area {
        match phase {
            Phase::Countdown | Phase::Starting | Phase::Finalizing | Phase::Closing => self.hidden,
            Phase::Error => self.error,
            phase if phase.shows_clock() => self.surface.bounds(self.clock_width(clock), 38.),
            _ => self.compact,
        }
    }
}
impl Controls {
    fn fit(&mut self, phase: Phase, window: &Window, cx: &mut Context<Self>) {
        let hwnd = crate::native::hwnd(window);
        let mut bounds = self.bounds.for_phase(phase, &self.clock);
        // An encoder failure can leave a recoverable segment open. On systems
        // without capture exclusion keep its recovery controls outside the frame.
        if (phase == Phase::Error || phase.shows_clock())
            && bounds.intersect(self.area).is_some()
            && !super::excluded_from_capture(hwnd)
        {
            bounds = self.bounds.compact;
            if phase.shows_clock() {
                let scale = super::scale(bounds);
                bounds.w = bounds
                    .w
                    .min((self.bounds.clock_width(&self.clock) * scale).ceil() as i32);
                bounds.h = bounds.h.min((38. * scale).round() as i32);
            }
        }
        if bounds == self.current_bounds {
            return;
        }
        self.current_bounds = bounds;
        let handle = window.window_handle();
        let run = self.run.clone();
        cx.spawn(async move |view, cx| {
            if !matches!(
                view.read_with(cx, |v, _| v.current_bounds == bounds),
                Ok(true)
            ) || !cx.update(|cx| super::bar_active(&run, handle, cx))
            {
                return;
            }
            if let Err(e) = super::place_bar(hwnd, bounds) {
                let _ = view.update(cx, |v, cx| {
                    v.session.stop();
                    v.run.finish(Err(e), cx);
                });
                return;
            }
            let _ = handle.update(cx, |_, w, cx| w.bounds_changed(cx));
        })
        .detach();
    }

    fn apply_phase(&mut self, next: Phase, window: &Window, cx: &mut Context<Self>) {
        self.fit(next, window, cx);
        if matches!(next, Phase::Error | Phase::Finalizing) {
            self.countdown.take();
            super::frame::hide(crate::native::hwnd(window));
        } else if next != Phase::Finalizing && self.phase.paused_border() != next.paused_border() {
            let color = if next.paused_border() {
                PAUSED_COLOR
            } else {
                RECORDING_COLOR
            };
            super::frame::set_color(crate::native::hwnd(window), rgb(color).into());
        }
        self.phase = next;
    }

    fn send(&mut self, cmd: Command, window: &Window, cx: &mut Context<Self>) {
        let next = match (&cmd, self.phase) {
            (Command::Pause, Phase::Recording) => Phase::Pausing,
            (Command::Resume, Phase::Paused) => Phase::Resuming,
            (
                Command::Stop,
                Phase::Recording | Phase::Pausing | Phase::Paused | Phase::Resuming,
            ) => Phase::Finalizing,
            (
                Command::Keep,
                Phase::Preparing | Phase::Countdown | Phase::Starting | Phase::Error,
            ) => Phase::Closing,
            _ => return,
        };
        if self.phase == Phase::Error && matches!(cmd, Command::Keep) {
            self.session.close_controls(&self.run, cx);
            return;
        }
        if next != Phase::Closing {
            self.apply_phase(next, window, cx);
        }
        let sent = if matches!(cmd, Command::Keep) {
            self.session.stop()
        } else {
            self.session.commands.send(cmd).is_ok()
        };
        if !sent {
            self.run.finish(Ok(None), cx);
            return;
        }
        self.phase = next;
        cx.notify();
    }
}
pub(super) fn open(surface: &super::Surface<'_>, run: Rc<Run>, cx: &mut App) -> Result<(), String> {
    let area = surface.region;
    let bounds = BarBounds::new(surface, cx);
    let phase = Phase::Preparing;
    let notice = String::from("正在准备录屏编码器…");
    let clock = String::from("00:00");
    let bar = bounds.for_phase(phase, &clock);
    let (tx, rx) = mpsc::channel();
    let (events, updates) = async_channel::unbounded();
    let ticket = run.ticket.clone();
    let session = Rc::new(Session {
        id: run.ticket.id.clone(),
        commands: tx,
        cancelled: ticket.cancelled.clone(),
        commit_gate: ticket.commit_gate.clone(),
        events: events.clone(),
        failure: Cell::new(None),
    });
    ACTIVE.with(|state| *state.borrow_mut() = Rc::downgrade(&session));
    let ready = surface.popup(
        bar,
        bounds.for_phase(Phase::Recording, &clock),
        &run,
        cx,
        |w, cx| {
            let close = session.clone();
            let r = run.clone();
            w.on_window_should_close(cx, move |_, cx| {
                close.close_controls(&r, cx);
                false
            });
            let focus = cx.focus_handle();
            w.focus(&focus, cx);
            cx.new(|cx| {
                cx.spawn_in(w, async move |view, cx| {
                    while let Ok(event) = updates.recv().await {
                        let mut leave = matches!(&event, Event::Closed | Event::Saved);
                        let update = cx.update(|w, app| {
                            view.update(app, |v: &mut Controls, cx| {
                                if v.run.ended.get() {
                                    return;
                                }
                                match event {
                                    Event::Countdown(second, shown) => {
                                        if v.phase == Phase::Closing
                                            || v.run.ticket.cancelled.load(Ordering::Acquire)
                                        {
                                            v.run.finish(Ok(None), cx);
                                            return;
                                        }
                                        let hwnd = crate::native::hwnd(w);
                                        let display = &v.bounds.surface;
                                        let result = if let Some(second) = second {
                                            (|| -> Result<(), String> {
                                                if v.countdown.is_none() {
                                                    let scale = super::scale(display.monitor);
                                                    super::frame::show(
                                                        hwnd,
                                                        v.area,
                                                        &display.monitors,
                                                        rgb(RECORDING_COLOR).into(),
                                                        (2. * scale).round().max(1.) as i32,
                                                    )?;
                                                    v.countdown = Some(countdown::Countdown::new(
                                                        hwnd, v.area, scale,
                                                    )?);
                                                }
                                                v.countdown.as_ref().unwrap().show(second)
                                            })()
                                        } else {
                                            v.countdown.take();
                                            Ok(())
                                        };
                                        if let Err(e) = result {
                                            let (stage, code) = Failure::Start.labels();
                                            v.run.ticket.error(code, &e);
                                            v.session.failure.set(Some(stage));
                                            v.apply_phase(Phase::Error, w, cx);
                                            v.notice = format!("{stage} · {e}");
                                        } else {
                                            v.apply_phase(
                                                if second.is_some() {
                                                    Phase::Countdown
                                                } else {
                                                    Phase::Starting
                                                },
                                                w,
                                                cx,
                                            );
                                            crate::native::flush();
                                            let _ = shown.send(());
                                        }
                                    }
                                    Event::Finalizing => {
                                        if v.phase != Phase::Closing {
                                            v.apply_phase(Phase::Finalizing, w, cx);
                                        }
                                    }
                                    Event::Clock(s, elapsed) => {
                                        // A pulse sent just before a click must not re-enable its button.
                                        match (v.phase, s) {
                                            (Phase::Pausing, Phase::Recording)
                                            | (Phase::Resuming, Phase::Paused)
                                            | (Phase::Finalizing | Phase::Closing, _) => return,
                                            _ => {}
                                        }
                                        let seconds = elapsed.as_secs();
                                        let clock = if seconds < 3600 {
                                            format!("{:02}:{:02}", seconds / 60, seconds % 60)
                                        } else {
                                            format!(
                                                "{}:{:02}:{:02}",
                                                seconds / 3600,
                                                seconds / 60 % 60,
                                                seconds % 60
                                            )
                                        };
                                        let width_changed = v.clock.len() != clock.len();
                                        v.clock = clock;
                                        if v.phase != s || width_changed {
                                            v.apply_phase(s, w, cx);
                                        }
                                    }
                                    Event::Failed(failure, e, dir) => {
                                        if v.run.ticket.cancelled.load(Ordering::Acquire) {
                                            v.run.finish(Ok(None), cx);
                                            return;
                                        }
                                        let (stage, code) = failure.labels();
                                        v.run.ticket.error(code, &e);
                                        v.session.failure.set(Some(stage));
                                        v.apply_phase(Phase::Error, w, cx);
                                        v.notice = format!("{stage} · {e}");
                                        v.directory = dir;
                                    }
                                    Event::PreviewError(_) => {}
                                    Event::Ready(path, dir, dur) => {
                                        if v.run.ticket.cancelled.load(Ordering::Acquire) {
                                            v.session.stop();
                                            v.run.finish(Ok(None), cx);
                                            return;
                                        }
                                        if let Err(e) = super::player::open(
                                            path,
                                            dir.clone(),
                                            dur,
                                            v.area,
                                            v.session.clone(),
                                            updates.clone(),
                                            v.run.clone(),
                                            cx,
                                        ) {
                                            v.run.ticket.error("RECORDING_PREVIEW_FAILED", &e);
                                            v.session.failure.set(Some("录屏预览失败"));
                                            v.apply_phase(Phase::Error, w, cx);
                                            v.notice =
                                                format!("已生成录屏 MP4，无法打开预览 · {e}");
                                            v.directory = Some(dir);
                                        } else {
                                            leave = true;
                                        }
                                    }
                                    Event::Saved | Event::SavedWithRecovery => {
                                        v.run.complete("saved", v.area, cx)
                                    }
                                    Event::Closed => v.run.finish(Ok(None), cx),
                                }
                                cx.notify();
                            })
                        });
                        if leave || !matches!(update, Ok(Ok(()))) {
                            break;
                        }
                    }
                })
                .detach();
                Controls {
                    run: run.clone(),
                    area,
                    session,
                    phase,
                    notice,
                    bounds,
                    current_bounds: bar,
                    countdown: None,
                    hints: Default::default(),
                    clock,
                    focus,
                    directory: None,
                }
            })
        },
    )?;
    std::thread::Builder::new()
        .name("screenshot-recording".into())
        .spawn(move || {
            let cancelled = ticket.cancelled.as_ref();
            loop {
                match ready.recv_timeout(Duration::from_millis(100)) {
                    Ok(()) if !cancelled.load(Ordering::Acquire) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) if !cancelled.load(Ordering::Acquire) => {
                        continue;
                    }
                    _ => {
                        let _ = events.send_blocking(Event::Closed);
                        return;
                    }
                }
            }
            if let Err(e) = worker(area, rx, &events, &ticket) {
                let event = if cancelled.load(Ordering::Acquire) {
                    Event::Closed
                } else {
                    Event::Failed(Failure::Start, e, None)
                };
                let _ = events.send_blocking(event);
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}
