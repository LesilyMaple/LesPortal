//! A separate file cursor lets Windows play the original audio while the
//! local decoder reads video. Only decoded frames advance the visible clock.
use super::{Action, Player, Progress, SECOND, Signal, external::Decoder, header::MovieInfo};
use lesportal_recording_tool::{Ffmpeg, FfmpegSettings};
use std::{
    fs::File,
    io::ErrorKind,
    os::windows::io::{AsRawHandle, FromRawHandle},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError},
    },
    time::{Duration, Instant},
};
use windows::{Foundation::TimeSpan, Media::Playback::MediaPlayer, core::Result};
use windows_sys::Win32::{
    Foundation::{GENERIC_READ, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{FILE_SHARE_READ, ReOpenFile},
};

const FRAME: Duration = Duration::from_nanos(1_000_000_000 / 24);
const IDLE: Duration = Duration::from_secs(60);
const STALL: Duration = Duration::from_secs(5);

pub(super) fn reopen(file: &File) -> Option<File> {
    // SAFETY: the caller owns this live, already validated local file. ReOpenFile
    // creates a new owned handle to that file, without resolving its name again.
    let handle = unsafe { ReOpenFile(file.as_raw_handle(), GENERIC_READ, FILE_SHARE_READ, 0) };
    (handle != INVALID_HANDLE_VALUE).then(|| unsafe { File::from_raw_handle(handle) })
}

struct Playback<'a> {
    state: Progress,
    audio: Option<&'a MediaPlayer>,
    decoder: Option<Decoder>,
    presented: bool,
    loading: bool,
    due: Instant,
    next: f64,
}

impl Drop for Playback<'_> {
    fn drop(&mut self) {
        // Silence playback before waiting for the decoder job to terminate.
        if let Some(engine) = self.audio {
            let _ = engine.SetIsMuted(true);
            let _ = engine.Pause();
        }
    }
}

impl Playback<'_> {
    fn audio(&mut self, operation: impl FnOnce(&MediaPlayer) -> Result<()>) {
        if let Some(engine) = self.audio
            && operation(engine).is_err()
        {
            let _ = engine.SetIsMuted(true);
            let _ = engine.Pause();
            self.audio = None;
            self.state.video_only = true;
            self.state.muted = true;
        }
    }

    fn sync(&mut self) {
        let position = self.state.position;
        let muted = self.state.muted;
        self.audio(|engine| {
            engine.PlaybackSession()?.SetPosition(TimeSpan {
                Duration: (position * SECOND).round() as i64,
            })?;
            engine.SetIsMuted(muted)?;
            engine.Play()
        });
    }

    fn restart(&mut self, at: f64) {
        self.audio(MediaPlayer::Pause);
        self.decoder = None;
        // Seeking to the exact end yields no frame. Leave enough for the
        // decoder's fps filter to produce a final sample.
        self.next = if self.state.seekable {
            at.clamp(0., (self.state.duration - 0.1).max(0.))
        } else {
            at.max(0.)
        };
        self.state.position = self.next;
        self.state.ended = false;
        self.loading = true;
        // Repeated J/L and slider releases share one decoder restart.
        self.due = Instant::now() + Duration::from_millis(70);
    }

    fn action(&mut self, action: Action) {
        match action {
            Action::Toggle => {
                self.state.playing = !self.state.playing;
                if self.state.ended {
                    self.restart(0.);
                } else if !self.state.playing {
                    self.audio(MediaPlayer::Pause);
                } else if !self.loading {
                    self.sync();
                    self.due = Instant::now() + FRAME;
                }
            }
            Action::Mute if self.audio.is_some() => {
                self.state.muted = !self.state.muted;
                let muted = self.state.muted;
                self.audio(|engine| engine.SetIsMuted(muted));
            }
            Action::Seek(at) if self.state.seekable && at.is_finite() => self.restart(at),
            Action::Skip(delta) if self.state.seekable => self.restart(self.state.position + delta),
            _ => {}
        }
    }

    fn frame(&mut self, image: &image::RgbaImage) {
        self.presented = true;
        self.state.position = self.next;
        self.next += FRAME.as_secs_f64();
        if self.state.size.0 == 0 {
            self.state.size = image.dimensions();
        }
        // A slow decoder or a suspended window must not leave audio running
        // ahead indefinitely. Anchor it again on the first frame after a stall.
        if self.loading || self.due.elapsed() > Duration::from_millis(250) {
            if self.state.playing {
                self.sync();
            }
            self.due = Instant::now();
        }
        self.loading = false;
        self.due += FRAME;
    }

    fn finish(&mut self) {
        self.audio(MediaPlayer::Pause);
        self.decoder = None;
        self.loading = false;
        self.state.playing = false;
        self.state.ended = true;
        if self.state.duration > 0. {
            self.state.position = self.state.duration;
        }
    }
}

pub(super) fn play(
    file: File,
    info: MovieInfo,
    player: Option<&Player>,
    rx: &Receiver<Signal>,
    stopped: &AtomicBool,
    publish: &mut impl FnMut(Progress, Option<image::RgbaImage>) -> bool,
) {
    let audio = player.map(|player| &player.engine).filter(|engine| {
        engine.Pause().is_ok()
            && engine
                .PlaybackSession()
                .and_then(|s| s.CanSeek())
                .unwrap_or(false)
    });
    let Some(directory) = std::env::var_os("LESPORTAL_PLUGIN_DATA_DIR") else {
        return;
    };
    let Ok(Some(settings)) = FfmpegSettings::read(&PathBuf::from(directory)) else {
        return;
    };
    // Refuse network mappings, reparse points and offline tool locations
    // before reading the executable. Verify the very same settings snapshot.
    let Some(_local) = super::super::local_file(settings.path(), false) else {
        return;
    };
    let Ok(tool) = Ffmpeg::verify(settings, stopped) else {
        return;
    };
    let mut playback = Playback {
        state: Progress {
            duration: info.duration,
            size: info.size,
            playing: true,
            muted: true,
            external: true,
            video_only: audio.is_none(),
            seekable: info.duration > 0.,
            ..Progress::default()
        },
        audio,
        decoder: None,
        presented: false,
        loading: true,
        due: Instant::now(),
        next: 0.,
    };

    let mut hardware = true;
    while !stopped.load(Ordering::Acquire) {
        let mut wait = IDLE;
        if playback.loading || playback.state.playing {
            wait = playback.due.saturating_duration_since(Instant::now());
            if wait.is_zero() {
                if playback.decoder.is_none() {
                    playback.decoder = Decoder::start(&tool, &file, playback.next, hardware).ok();
                    playback.due = Instant::now();
                }
                let result = match &mut playback.decoder {
                    Some(d) if playback.due.elapsed() < STALL => d.poll(),
                    _ => Err(ErrorKind::TimedOut.into()),
                };
                match result {
                    Ok(Some(frame)) => {
                        playback.frame(&frame);
                        if !publish(playback.state, Some(frame)) {
                            return;
                        }
                        wait = playback.due.saturating_duration_since(Instant::now());
                    }
                    Ok(None) => wait = Duration::from_millis(6),
                    // A seek into an audio-only tail can legitimately return
                    // no sample. Retain the last displayed image in that case.
                    Err(e) if e.kind() == ErrorKind::UnexpectedEof && playback.presented => {
                        playback.finish();
                        if !publish(playback.state, None) {
                            return;
                        }
                        wait = IDLE;
                    }
                    Err(_) if hardware => {
                        hardware = false;
                        playback.restart(playback.state.position);
                        continue;
                    }
                    Err(_) => return,
                }
            }
        }
        match rx.recv_timeout(wait) {
            Ok(Signal::Action(action)) => {
                playback.action(action);
                if !playback.loading && !publish(playback.state, None) {
                    return;
                }
            }
            Ok(Signal::Failed) => {
                if let Some(engine) = playback.audio.take() {
                    let _ = engine.SetIsMuted(true);
                    let _ = engine.Pause();
                }
                playback.state.video_only = true;
                playback.state.muted = true;
                if !playback.loading && !publish(playback.state, None) {
                    return;
                }
            }
            Ok(Signal::Stop) | Err(RecvTimeoutError::Disconnected) => return,
            // The Windows audio track can be shorter than the video.
            Ok(Signal::Opened | Signal::Ended) | Err(RecvTimeoutError::Timeout) => {}
        }
    }
}
