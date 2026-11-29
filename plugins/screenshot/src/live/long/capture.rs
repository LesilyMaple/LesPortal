use crate::{
    geometry::Area,
    live::scroll::{Observer, Progress, Stitcher},
    native,
};
use image::RgbaImage;
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

pub(super) enum Command {
    Finish,
    Cancel,
}

fn stop_requested(commands: &mpsc::Receiver<Command>) -> Option<Command> {
    match commands.try_recv() {
        Ok(command) => Some(command),
        Err(mpsc::TryRecvError::Disconnected) => Some(Command::Cancel),
        Err(mpsc::TryRecvError::Empty) => None,
    }
}
pub(super) enum Event {
    Started,
    Status(String),
    StitchError(String),
    SampleError(String),
    Image(RgbaImage),
    Error(String),
}

const INTERVAL: Duration = Duration::from_millis(30);
const MAX_TICKS: u8 = 66;

struct Settle {
    previous: Option<RgbaImage>,
    same: u8,
    ticks: u8,
    next: Instant,
}
impl Settle {
    fn new() -> Self {
        Self {
            previous: None,
            same: 0,
            ticks: 0,
            next: Instant::now() + INTERVAL,
        }
    }
}

pub(super) fn run(
    area: Area,
    first: RgbaImage,
    commands: mpsc::Receiver<Command>,
    events: &async_channel::Sender<Event>,
) -> Result<(), String> {
    let mut stitch = Stitcher::new(first)?;
    let observer = Observer::start(area)?;
    if events.send_blocking(Event::Started).is_err() {
        return Ok(());
    }
    let mut settle: Option<Settle> = None;
    let mut duplicates = 0u8;
    let mut last_stitch_error = None;
    let mut last_sample_error = None;
    let stop = loop {
        let wait = settle.as_ref().map_or(INTERVAL, |s| {
            s.next.saturating_duration_since(Instant::now())
        });
        let wake = observer.wheels.recv_timeout(wait);
        if let Some(command) = stop_requested(&commands) {
            break command;
        }
        let baseline = match wake {
            Ok(()) => {
                settle = Some(Settle::new());
                true
            }
            Err(mpsc::RecvTimeoutError::Timeout) => false,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("长截图滚轮监听已退出".into()),
        };
        let Some(watch) = &mut settle else {
            continue;
        };
        if !baseline {
            watch.ticks += 1;
            watch.next = Instant::now() + INTERVAL;
        }
        let frame = match native::capture(area) {
            Ok(frame) => frame,
            Err(e) => {
                watch.previous = None;
                watch.same = 0;
                if last_sample_error.as_ref() != Some(&e) {
                    last_sample_error = Some(e.clone());
                    if events.send_blocking(Event::SampleError(e)).is_err() {
                        return Ok(());
                    }
                }
                if watch.ticks >= MAX_TICKS {
                    settle = None;
                }
                continue;
            }
        };
        if !baseline && watch.previous.as_ref() == Some(&frame) {
            watch.same += 1;
        } else {
            watch.same = 0;
        }
        if watch.same < 2 && watch.ticks < MAX_TICKS {
            watch.previous = Some(frame);
            continue;
        }
        // On timeout use this wheel sequence's latest sample, never a stale
        // frame retained from a previous scroll or a failed capture.
        settle = None;
        last_sample_error = None;
        if let Some(command) = stop_requested(&commands) {
            break command;
        }
        let progress = stitch.prepare(&frame);
        // Matching can outlast a click on a large desktop. Finish returns the
        // current snapshot until we commit the newly aligned rows.
        if let Some(command) = stop_requested(&commands) {
            break command;
        }
        let event = match progress {
            Ok(Progress::Extend(join)) => {
                stitch.append(frame, join);
                duplicates = 0;
                last_stitch_error = None;
                Event::Status(format!("已捕获 {}px", stitch.height()))
            }
            Ok(Progress::Duplicate) => {
                duplicates = duplicates.saturating_add(1);
                let hint = if duplicates >= 3 {
                    " · 可能已到底部，点完成结束"
                } else {
                    ""
                };
                Event::Status(format!("已捕获 {}px{hint}", stitch.height()))
            }
            Ok(Progress::Gap) => {
                duplicates = 0;
                Event::Status("内容跳跃过大，请往回滚一点再继续".into())
            }
            Err(e) if last_stitch_error.as_ref() != Some(&e) => {
                last_stitch_error = Some(e.clone());
                Event::StitchError(e)
            }
            Err(e) => Event::Status(e),
        };
        if events.send_blocking(event).is_err() {
            return Ok(());
        }
    };
    if matches!(stop, Command::Finish) {
        let _ = events.send_blocking(Event::Image(stitch.finish()?));
    }
    Ok(())
}
