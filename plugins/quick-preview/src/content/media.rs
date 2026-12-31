//! One local media source per preview. The window never waits for a codec,
//! owns a COM object, or receives a path from the playback engine.
mod external;
mod fallback;
mod header;
mod stream;
mod video;

use std::{
    fs::File,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    time::{Duration, Instant},
};
use windows::{
    Foundation::{TimeSpan, TypedEventHandler},
    Media::{
        Core::MediaSource,
        Playback::{IMediaPlaybackSource, MediaPlaybackSession, MediaPlayer},
    },
    Storage::Streams::IRandomAccessStream,
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    core::{HSTRING, Result},
};

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Mp3,
    Wav,
    Mp4,
    Mov,
}

impl Kind {
    pub fn video(self) -> bool {
        matches!(self, Self::Mp4 | Self::Mov)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Mp3 => "MP3",
            Self::Wav => "WAV",
            Self::Mp4 => "MP4",
            Self::Mov => "MOV",
        }
    }

    fn mime(self) -> &'static str {
        match self {
            Self::Mp3 => "audio/mpeg",
            Self::Wav => "audio/wav",
            Self::Mp4 | Self::Mov => "video/mp4",
        }
    }
}

pub(crate) struct MediaFile {
    file: File,
    info: header::MovieInfo,
    pub kind: Kind,
}

pub(crate) enum Action {
    Toggle,
    Mute,
    Seek(f64),
    Skip(f64),
}

enum Signal {
    Action(Action),
    Opened,
    Ended,
    Failed,
    Stop,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Progress {
    pub position: f64,
    pub duration: f64,
    pub playing: bool,
    pub muted: bool,
    pub ended: bool,
    pub seekable: bool,
    pub external: bool,
    pub video_only: bool,
    pub size: (u32, u32),
}

pub(crate) struct Update<T> {
    pub progress: Progress,
    pub frame: Option<T>,
}

pub(crate) struct Control {
    tx: Sender<Signal>,
    stopped: Arc<AtomicBool>,
}

impl Control {
    pub fn send(&self, action: Action) {
        let _ = self.tx.send(Signal::Action(action));
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        let _ = self.tx.send(Signal::Stop);
    }
}

impl MediaFile {
    pub(super) fn new(mut file: File, len: u64, kind: Kind) -> super::Result<Self> {
        let info = header::check(&mut file, len, kind).ok_or("media")?;
        Ok(Self { file, kind, info })
    }

    pub fn start<T: Send + 'static>(
        self,
        prepare: fn(image::RgbaImage) -> T,
    ) -> (Control, async_channel::Receiver<Update<T>>) {
        let (tx, rx) = mpsc::channel();
        // Backpressure caps retained textures. Dropping the receiving task
        // unblocks a producer even when a window disappears mid-frame.
        let (updates, output) = async_channel::bounded(1);
        let stopped = Arc::new(AtomicBool::new(false));
        let control = Control {
            tx: tx.clone(),
            stopped: stopped.clone(),
        };
        // All failures close the channel. The UI handles that as an error
        // only for a still-current selection, without logging media details.
        let _ = std::thread::Builder::new()
            .name("quick-preview-media".into())
            .spawn(move || {
                static ACTIVE: Mutex<()> = Mutex::new(());
                let _guard = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
                if stopped.load(Ordering::Acquire) {
                    return;
                }
                let _ = play(self, tx, rx, &stopped, |progress, frame| {
                    updates
                        .send_blocking(Update {
                            progress,
                            frame: frame.map(prepare),
                        })
                        .is_ok()
                });
            });
        (control, output)
    }
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: balanced on the same thread after all WinRT objects.
        unsafe { RoUninitialize() }
    }
}

// Callbacks retain only the signal channel or an atomic flag. No callback
// holds a reference back to the player or touches a window.
struct Player {
    engine: MediaPlayer,
    stream: IRandomAccessStream,
    source: MediaSource,
    opened: Option<i64>,
    ended: Option<i64>,
    failed: Option<i64>,
    available: Option<i64>,
    dirty: Arc<AtomicBool>,
}

impl Player {
    fn new(input: MediaFile, tx: Sender<Signal>) -> Result<Self> {
        let stream = stream::open(input.file)?;
        let source = MediaSource::CreateFromStream(&stream, &HSTRING::from(input.kind.mime()))?;
        let engine = MediaPlayer::new()?;
        let dirty = Arc::new(AtomicBool::new(false));
        let mut owner = Self {
            engine,
            stream,
            source,
            opened: None,
            ended: None,
            failed: None,
            available: None,
            dirty: dirty.clone(),
        };
        let engine = &owner.engine;
        engine.SetAutoPlay(false)?;
        engine.SetIsMuted(true)?;
        engine.CommandManager()?.SetIsEnabled(false)?;
        let opened = tx.clone();
        owner.opened = Some(engine.MediaOpened(&TypedEventHandler::new(move |_, _| {
            let _ = opened.send(Signal::Opened);
            Ok(())
        }))?);
        let ended = tx.clone();
        owner.ended = Some(engine.MediaEnded(&TypedEventHandler::new(move |_, _| {
            let _ = ended.send(Signal::Ended);
            Ok(())
        }))?);
        owner.failed = Some(engine.MediaFailed(&TypedEventHandler::new(move |_, _| {
            let _ = tx.send(Signal::Failed);
            Ok(())
        }))?);
        if input.kind.video() {
            engine.SetIsVideoFrameServerEnabled(true)?;
            owner.available = Some(engine.VideoFrameAvailable(&TypedEventHandler::new(
                move |_, _| {
                    dirty.store(true, Ordering::Release);
                    Ok(())
                },
            ))?);
        }
        engine.SetSource(&owner.source)?;
        Ok(owner)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let p = &self.engine;
        let _ = p.SetIsMuted(true);
        let _ = p.Pause();
        if let Some(token) = self.available {
            let _ = p.RemoveVideoFrameAvailable(token);
        }
        if let Some(token) = self.opened {
            let _ = p.RemoveMediaOpened(token);
        }
        if let Some(token) = self.ended {
            let _ = p.RemoveMediaEnded(token);
        }
        if let Some(token) = self.failed {
            let _ = p.RemoveMediaFailed(token);
        }
        let _ = p.SetSource(None::<&IMediaPlaybackSource>);
        let _ = p.Close();
        let _ = self.source.Close();
        let _ = self.stream.Close();
    }
}

const SECOND: f64 = 10_000_000.;
const FRAME_INTERVAL: Duration = Duration::from_millis(33);
const CLOCK_INTERVAL: Duration = Duration::from_millis(150);

impl Progress {
    fn seek(&mut self, session: &MediaPlaybackSession, seconds: f64) -> Result<()> {
        if self.seekable && seconds.is_finite() {
            let target = seconds.clamp(0., self.duration);
            session.SetPosition(TimeSpan {
                Duration: (target * SECOND).round() as i64,
            })?;
            self.position = target;
            self.ended = false;
        }
        Ok(())
    }

    fn action(
        &mut self,
        action: Action,
        engine: &MediaPlayer,
        session: &MediaPlaybackSession,
    ) -> Result<()> {
        match action {
            Action::Toggle if self.playing => {
                engine.Pause()?;
                self.playing = false;
            }
            Action::Toggle => {
                if self.ended {
                    self.seek(session, 0.)?;
                }
                engine.Play()?;
                self.playing = true;
                self.ended = false;
            }
            Action::Mute => {
                engine.SetIsMuted(!self.muted)?;
                self.muted = !self.muted;
            }
            Action::Seek(at) => self.seek(session, at)?,
            Action::Skip(delta) => self.seek(session, self.position + delta)?,
        }
        Ok(())
    }
}

fn play(
    input: MediaFile,
    tx: Sender<Signal>,
    rx: Receiver<Signal>,
    stopped: &AtomicBool,
    mut publish: impl FnMut(Progress, Option<image::RgbaImage>) -> bool,
) -> Result<()> {
    // SAFETY: a dedicated decoder thread owns the MTA and every media object.
    unsafe { RoInitialize(RO_INIT_MULTITHREADED) }?;
    let _apartment = Apartment;
    let movie = input.kind.video();
    let info = input.info;
    let backup = movie.then(|| fallback::reopen(&input.file)).flatten();
    let player = Player::new(input, tx).ok().filter(|_| {
        let timeout = if movie { 4 } else { 15 };
        matches!(
            rx.recv_timeout(Duration::from_secs(timeout)),
            Ok(Signal::Opened)
        )
    });
    if stopped.load(Ordering::Acquire) {
        return Ok(());
    }
    // MediaOpened can mean only the audio track is supported. Do not
    // publish a running video clock until the first image is ready.
    let first = if movie {
        player
            .as_ref()
            .and_then(|p| first_frame(p, info.av1, stopped).ok().flatten())
    } else {
        None
    };
    if movie && first.is_none() {
        if let Some(file) = backup
            && !stopped.load(Ordering::Acquire)
        {
            fallback::play(file, info, player.as_ref(), &rx, stopped, &mut publish);
        }
        return Ok(());
    }
    drop(backup);
    let Some(player) = player else { return Ok(()) };
    let engine = &player.engine;
    let session = engine.PlaybackSession()?;
    let mut state = Progress {
        duration: session.NaturalDuration()?.Duration as f64 / SECOND,
        muted: movie,
        ..Progress::default()
    };
    state.seekable = state.duration > 0. && session.CanSeek()?;
    let mut video = if let Some((decoder, size, frame)) = first {
        state.size = size;
        state.playing = true;
        if !publish(state, Some(frame)) {
            return Ok(());
        }
        Some(decoder)
    } else {
        // Audio starts only on the first explicit playback command.
        engine.SetIsMuted(false)?;
        None
    };
    let mut changed = true;
    let mut next_clock = Instant::now();
    while !stopped.load(Ordering::Acquire) {
        let mut frame = None;
        if let Some(decoder) = &mut video
            && player.dirty.swap(false, Ordering::AcqRel)
        {
            let (width, height) = (session.NaturalVideoWidth()?, session.NaturalVideoHeight()?);
            if width > 0 && height > 0 {
                state.size = (width, height);
                frame = Some(decoder.frame(engine, width, height)?);
            }
        }
        let now = Instant::now();
        if now >= next_clock && state.playing {
            state.position = session.Position()?.Duration as f64 / SECOND;
            next_clock = now + CLOCK_INTERVAL;
            changed = true;
        }
        if (changed || frame.is_some()) && !publish(state, frame) {
            break;
        }
        changed = false;
        let wait = if movie {
            FRAME_INTERVAL
        } else if state.playing {
            CLOCK_INTERVAL
        } else {
            Duration::from_secs(60)
        };
        match rx.recv_timeout(wait) {
            Ok(Signal::Action(action)) => {
                state.action(action, engine, &session)?;
                changed = true;
            }
            Ok(Signal::Ended) => {
                state.playing = false;
                state.ended = true;
                state.position = state.duration;
                changed = true;
            }
            Ok(Signal::Opened) | Err(RecvTimeoutError::Timeout) => {}
            _ => break,
        }
    }
    Ok(())
}

type FirstFrame = (video::Video, (u32, u32), image::RgbaImage);

fn first_frame(player: &Player, av1: bool, stopped: &AtomicBool) -> Result<Option<FirstFrame>> {
    let engine = &player.engine;
    let session = engine.PlaybackSession()?;
    let mut decoder = video::Video::new()?;
    engine.Play()?;
    let start = Instant::now();
    while !stopped.load(Ordering::Acquire) {
        let size = (session.NaturalVideoWidth()?, session.NaturalVideoHeight()?);
        if size.0 > 0 && size.1 > 0 && player.dirty.swap(false, Ordering::AcqRel) {
            let frame = decoder.frame(engine, size.0, size.1)?;
            return Ok(Some((decoder, size, frame)));
        }
        let missing_av1 = av1 && (size.0 == 0 || size.1 == 0);
        if start.elapsed() >= Duration::from_millis(if missing_av1 { 250 } else { 1200 }) {
            break;
        }
        // Leave MediaFailed/MediaEnded queued for the selected playback loop.
        // Window close also sets stopped, checked on every frame interval.
        std::thread::sleep(FRAME_INTERVAL);
    }
    Ok(None)
}
