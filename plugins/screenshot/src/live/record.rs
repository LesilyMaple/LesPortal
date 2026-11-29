use crate::{editor::Run, geometry::Area, media};
use gpui_kit::{
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
    },
    prelude::*,
    *,
};
use std::{
    cell::RefCell,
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
    Confirm,
    Countdown,
    Starting,
    Recording,
    Paused,
    Busy,
    Error,
}
pub(super) enum Command {
    Start,
    Pause,
    Resume,
    Stop,
    Keep,
    Save(PathBuf),
    Discard,
}
pub(super) enum Event {
    State(Phase, String),
    Ready(PathBuf, PathBuf, Duration),
    Error(String, Option<PathBuf>),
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
}
thread_local! {static ACTIVE:RefCell<Weak<Session>>=const{RefCell::new(Weak::new())};}
impl Session {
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

pub(super) fn time(t: Duration) -> String {
    let s = t.as_secs();
    format!("{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}

fn worker(
    area: Area,
    clipped: bool,
    cmd: mpsc::Receiver<Command>,
    events: &async_channel::Sender<Event>,
    cancelled: &AtomicBool,
    gate: &Mutex<()>,
) -> Result<(), String> {
    let send = |event| events.send_blocking(event).is_ok();
    if clipped && !matches!(cmd.recv(), Ok(Command::Start)) {
        send(Event::Closed);
        return Ok(());
    }
    for second in (1..=3).rev() {
        if !send(Event::State(
            Phase::Countdown,
            format!("{second} 秒后开始录制 · {} × {} px", area.w, area.h),
        )) {
            return Ok(());
        }
        match cmd.recv_timeout(Duration::from_secs(1)) {
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            _ => {
                send(Event::Closed);
                return Ok(());
            }
        }
    }
    if !send(Event::State(
        Phase::Starting,
        "正在准备 H.264 编码器…".into(),
    )) {
        return Ok(());
    }
    let root = PathBuf::from(
        std::env::var_os("LESPORTAL_PLUGIN_DATA_DIR").ok_or("Host 没有提供插件数据目录")?,
    )
    .join("recordings");
    std::fs::create_dir_all(&root).map_err(|_| "无法创建录屏恢复目录")?;
    let selected = media::recording_region(area.x, area.y, area.w as u32, area.h as u32)?;
    let mut rec = media::Recording::start_cancellable(selected, &root, cancelled)?;
    let directory = rec.directory().to_owned();
    let mut phase = Phase::Recording;
    let mut exported = false;
    let mut last = None;
    loop {
        if matches!(phase, Phase::Recording | Phase::Paused)
            && last.is_none_or(|t: Instant| t.elapsed() >= Duration::from_millis(250))
        {
            if phase == Phase::Recording
                && let Err(e) = rec.check_running()
            {
                phase = Phase::Error;
                if !send(Event::Error(e, Some(directory.clone()))) {
                    return Ok(());
                }
                continue;
            }
            let title = if phase == Phase::Paused {
                "已暂停"
            } else {
                "正在录制"
            };
            if !send(Event::State(
                phase,
                format!("{title} · {}", time(rec.elapsed())),
            )) {
                let _ = rec.pause();
                return Ok(());
            }
            last = Some(Instant::now());
        }
        let command = match cmd.recv_timeout(Duration::from_millis(100)) {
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
        };
        let command = if cancelled.load(Ordering::Acquire) {
            Command::Keep
        } else {
            command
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
            Command::Stop if matches!(phase, Phase::Recording | Phase::Paused | Phase::Error) => {
                rec.finish(cancelled).map(|path| {
                    phase = Phase::Busy;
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
            Command::Save(path) if !exported => match rec.save(&path, cancelled, gate) {
                Ok(()) => {
                    exported = true;
                    if rec.discard().is_ok() {
                        send(Event::Saved);
                        return Ok(());
                    }
                    // The target exists. Only offer recovery-folder and close
                    // actions even if some source files could not be removed.
                    send(Event::SavedWithRecovery);
                    Ok(())
                }
                Err(e) => Err(e),
            },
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
                    Err(e) => Err(e),
                }
            }
            _ => Ok(()),
        };
        if let Err(e) = result {
            if cancelled.load(Ordering::Acquire) {
                send(Event::Closed);
                return Ok(());
            }
            phase = Phase::Error;
            if !send(Event::Error(e, Some(directory.clone()))) {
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
    directory: Option<PathBuf>,
    focus: FocusHandle,
    bounds: BarBounds,
    current_bounds: Area,
}

#[derive(Clone, Copy)]
struct BarBounds {
    compact: Area,
    confirm: Area,
    error: Area,
}
impl BarBounds {
    fn for_phase(self, phase: Phase) -> Area {
        match phase {
            Phase::Confirm => self.confirm,
            Phase::Error => self.error,
            _ => self.compact,
        }
    }
}
impl Controls {
    fn fit(&mut self, phase: Phase, window: &Window) -> Result<(), String> {
        let hwnd = crate::native::hwnd(window);
        let mut bounds = self.bounds.for_phase(phase);
        // An encoder failure can leave a recoverable segment open. On systems
        // without capture exclusion keep its recovery controls outside the frame.
        if phase == Phase::Error
            && bounds.intersect(self.area).is_some()
            && !super::excluded_from_capture(hwnd)
        {
            bounds = self.bounds.compact;
        }
        if bounds != self.current_bounds {
            crate::native::popup(hwnd, bounds, false)?;
            self.current_bounds = bounds;
        }
        Ok(())
    }

    fn send(&mut self, cmd: Command, window: &Window, cx: &mut Context<Self>) {
        if let Err(error) = self.fit(Phase::Busy, window) {
            self.session.stop();
            self.run.finish(Err(error), cx);
            return;
        }
        let sent = if matches!(cmd, Command::Keep) {
            self.session.stop()
        } else {
            self.session.commands.send(cmd).is_ok()
        };
        if !sent {
            if self.phase == Phase::Error && self.directory.is_none() {
                self.run.finish(Err(self.notice.clone()), cx);
            } else {
                self.run.finish(Ok(None), cx);
            }
            return;
        }
        self.phase = Phase::Busy;
        self.notice = "正在处理…".into();
        cx.notify();
    }
}
impl Render for Controls {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let detailed = matches!(self.phase, Phase::Confirm | Phase::Error);
        let mut row = div()
            .flex()
            .items_center()
            .flex_none()
            .gap_1()
            .when(detailed, |r| r.flex_wrap());
        let commands: &[(&str, fn() -> Command)] = match self.phase {
            Phase::Confirm => &[
                ("开始倒计时", || Command::Start),
                ("取消", || Command::Keep),
            ],
            Phase::Countdown | Phase::Starting => &[("取消", || Command::Keep)],
            Phase::Recording => &[
                ("暂停", || Command::Pause),
                ("停止并预览", || Command::Stop),
            ],
            Phase::Paused => &[
                ("继续", || Command::Resume),
                ("停止并预览", || Command::Stop),
            ],
            Phase::Error if self.directory.is_some() => &[
                ("重试合并", || Command::Stop),
                ("关闭并保留分段", || Command::Keep),
            ],
            Phase::Error => &[("关闭", || Command::Keep)],
            Phase::Busy => &[],
        };
        for &(label, command) in commands {
            let mut button = Button::new(label).small().label(label);
            if label == "停止并预览" || label == "开始倒计时" {
                button = button.primary();
            }
            row = row
                .child(button.on_click(cx.listener(move |v, _, w, cx| v.send(command(), w, cx))));
        }
        if let Some(directory) = self.directory.clone() {
            row = row.child(
                Button::new("rec-folder")
                    .small()
                    .label("打开恢复目录")
                    .on_click(move |_, _, cx| cx.reveal_path(&directory)),
            );
        }
        let notice = div().min_w_0().text_sm().child(self.notice.clone());
        let panel = div()
            .size_full()
            .flex()
            .px_2()
            .py_1()
            .gap_2()
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .text_color(cx.theme().popover_foreground)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|v, e: &KeyDownEvent, w, cx| {
                if e.keystroke.key == "escape" {
                    let cmd = if matches!(v.phase, Phase::Recording | Phase::Paused) {
                        Command::Stop
                    } else {
                        Command::Keep
                    };
                    v.send(cmd, w, cx);
                }
            }));
        if detailed && self.current_bounds == self.bounds.compact {
            panel.child(lesportal_ui::ScrollContainer::vertical(
                div()
                    .id("record-status-compact-detail")
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(notice)
                    .child(row),
            ))
        } else if detailed {
            panel
                .flex_col()
                .child(lesportal_ui::ScrollContainer::vertical(
                    div()
                        .id("record-status-detail")
                        .min_h_0()
                        .flex_1()
                        .child(notice),
                ))
                .child(row)
        } else {
            panel
                .items_center()
                .justify_between()
                .child(notice)
                .child(row)
        }
    }
}
pub(super) fn open(
    surface: &super::Surface<'_>,
    clipped: bool,
    run: Rc<Run>,
    cx: &mut App,
) -> Result<(), String> {
    let area = surface.region;
    let bounds = BarBounds {
        compact: surface.bounds(352., 40.),
        confirm: surface.bounds(408., 88.),
        error: surface.bounds(436., 132.),
    };
    let (phase, notice) = if clipped {
        (
            Phase::Confirm,
            format!(
                "按单屏偶数尺寸裁切后，实际录制 {} × {} px。",
                area.w, area.h
            ),
        )
    } else {
        (
            Phase::Countdown,
            format!("3 秒后开始录制 · {} × {} px", area.w, area.h),
        )
    };
    let bar = bounds.for_phase(phase);
    let (tx, rx) = mpsc::channel();
    let (events, updates) = async_channel::unbounded();
    let cancelled = run.ticket.cancelled.clone();
    let commit_gate = run.ticket.commit_gate.clone();
    let session = Rc::new(Session {
        id: run.ticket.id.clone(),
        commands: tx,
        cancelled: cancelled.clone(),
        commit_gate: commit_gate.clone(),
        events: events.clone(),
    });
    ACTIVE.with(|state| *state.borrow_mut() = Rc::downgrade(&session));
    let ready = surface.popup(bar, bounds.compact, &run, cx, |w, cx| {
        let close = session.clone();
        let r = run.clone();
        w.on_window_should_close(cx, move |_, cx| {
            if !close.stop() {
                r.finish(Ok(None), cx);
            }
            false
        });
        let focus = cx.focus_handle();
        w.focus(&focus, cx);
        cx.new(|cx| {
            cx.spawn_in(w, async move |view, cx| {
                while let Ok(event) = updates.recv().await {
                    let leave = matches!(&event, Event::Closed | Event::Ready(..) | Event::Saved);
                    let update = cx.update(|w, app| {
                        view.update(app, |v: &mut Controls, cx| {
                            if v.run.ended.get() {
                                return;
                            }
                            match event {
                                Event::State(s, text) => {
                                    if let Err(error) = v.fit(s, w) {
                                        v.session.stop();
                                        v.run.finish(Err(error), cx);
                                        return;
                                    }
                                    v.phase = s;
                                    v.notice = text;
                                }
                                Event::Error(e, dir) => {
                                    if let Err(error) = v.fit(Phase::Error, w) {
                                        v.session.stop();
                                        v.run.finish(Err(error), cx);
                                        return;
                                    }
                                    v.notice = e;
                                    v.directory = dir;
                                    v.phase = Phase::Error;
                                }
                                Event::Ready(path, dir, dur) => {
                                    if v.run.ticket.cancelled.load(Ordering::Acquire) {
                                        v.session.stop();
                                        v.run.finish(Ok(None), cx);
                                        return;
                                    }
                                    v.run.clear(cx);
                                    if let Err(e) = super::player::open(
                                        path,
                                        dir,
                                        dur,
                                        v.area,
                                        v.session.clone(),
                                        updates.clone(),
                                        v.run.clone(),
                                        cx,
                                    ) {
                                        v.run.finish(Err(e), cx);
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
                focus,
                directory: None,
            }
        })
    })?;
    std::thread::Builder::new()
        .name("screenshot-recording".into())
        .spawn(move || {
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
            if let Err(e) = worker(area, clipped, rx, &events, &cancelled, &commit_gate) {
                let event = if cancelled.load(Ordering::Acquire) {
                    Event::Closed
                } else {
                    Event::Error(e, None)
                };
                let _ = events.send_blocking(event);
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}
