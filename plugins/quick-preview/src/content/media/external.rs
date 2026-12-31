//! Optional local video-only decoder. The playback worker owns the clock and
//! the independently reopened file. No input path is passed to the child.
use image::RgbaImage;
use lesportal_recording_tool::{Ffmpeg, process::Child};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, ErrorKind, Read, Seek},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::Duration,
};

const FILTER: &str = "fps=24,scale=w='min(1280,iw)':h='min(1280,ih)':\
    force_original_aspect_ratio=decrease:reset_sar=1:flags=bilinear";

pub(super) struct Decoder {
    frames: Option<Receiver<io::Result<RgbaImage>>>,
    child: Option<Child>,
}

impl Decoder {
    pub(super) fn start(
        tool: &Ffmpeg,
        mut file: &File,
        seconds: f64,
        hardware: bool,
    ) -> io::Result<Self> {
        if !seconds.is_finite() || seconds < 0. {
            return Err(ErrorKind::InvalidInput.into());
        }
        // DuplicateHandle shares the seek pointer. The previous child has
        // already been reaped before the worker restarts at a new position.
        file.rewind()?;
        let mut cmd = tool.command();
        cmd.args(["-nostdin", "-filter_threads", "2"]);
        if hardware {
            cmd.args(["-hwaccel", "d3d11va"]);
        }
        cmd.args(["-threads:v", "2", "-protocol_whitelist", "fd", "-f", "mov"])
            .args(["-enable_drefs", "0", "-use_absolute_path", "0", "-ss"])
            .arg(format!("{seconds:.6}"))
            .args(["-i", "fd:", "-map", "0:V:0", "-an", "-sn", "-dn"])
            .args(["-vf", FILTER, "-c:v", "pam", "-threads:v", "1"])
            .args(["-pix_fmt", "rgba", "-fps_mode", "passthrough"])
            .args(["-f", "image2pipe", "pipe:1"]);

        // At most one queued frame plus one being read or waiting to send.
        let (tx, frames) = mpsc::sync_channel(1);
        let child = Child::spawn_with_file(&cmd, file, move |stdout| {
            thread::spawn(move || {
                let mut reader = BufReader::new(stdout);
                loop {
                    match read_frame(&mut reader) {
                        Ok(Some(frame)) => {
                            if tx.send(Ok(frame)).is_err() {
                                break;
                            }
                        }
                        Ok(None) => break,
                        Err(error) => {
                            let _ = tx.send(Err(error));
                            break;
                        }
                    }
                }
                Ok(Vec::new())
            })
        })?;
        Ok(Self {
            frames: Some(frames),
            child: Some(child),
        })
    }

    pub(super) fn poll(&mut self) -> io::Result<Option<RgbaImage>> {
        if let Some(frames) = &self.frames {
            match frames.try_recv() {
                Ok(result) => return result.map(Some),
                Err(TryRecvError::Empty) => return Ok(None),
                Err(TryRecvError::Disconnected) => {}
            }
        }
        // A closed pipe can precede process exit. Keep polling instead of
        // blocking playback or treating a failed decoder as a clean EOF.
        if let Some(child) = &self.child
            && !child.done(Duration::ZERO)?
        {
            return Ok(None);
        }
        if let Some(child) = self.child.take() {
            child
                .finish(Duration::ZERO)
                .map_err(|_| io::Error::other("视频解码器异常退出"))?;
        }
        Err(ErrorKind::UnexpectedEof.into())
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // Disconnect first: the reader can be blocked on a full channel.
        // Stopping the job then also releases a reader blocked inside read_exact.
        drop(self.frames.take());
        if let Some(child) = self.child.take() {
            let _ = child.stop_and_wait(Duration::from_secs(2));
            child.join_stopped_readers();
        }
    }
}

fn read_frame(reader: &mut impl BufRead) -> io::Result<Option<RgbaImage>> {
    // The FFmpeg RGBA PAM encoder emits exactly seven ASCII header lines.
    // Bound the entire header before reading even the first newline.
    let mut header = String::with_capacity(96);
    let mut input = reader.by_ref().take(128);
    for index in 0..7 {
        if input.read_line(&mut header)? == 0 {
            return if index == 0 {
                Ok(None)
            } else {
                Err(ErrorKind::InvalidData.into())
            };
        }
    }
    let mut lines = header.lines();
    if !header.ends_with('\n') || lines.next() != Some("P7") {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut dimension = |key: &str| {
        lines
            .next()
            .and_then(|line| line.strip_prefix(key))
            .and_then(|value| value.parse::<u32>().ok())
            .filter(|n| (1..=1280).contains(n))
            .ok_or(ErrorKind::InvalidData)
    };
    let width = dimension("WIDTH ")?;
    let height = dimension("HEIGHT ")?;
    if !lines.eq(["DEPTH 4", "MAXVAL 255", "TUPLTYPE RGB_ALPHA", "ENDHDR"]) {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut frame = RgbaImage::new(width, height);
    // A truncated payload is corrupt data. Only EOF between frames is normal.
    reader.read_exact(&mut frame).map_err(|error| {
        if error.kind() == ErrorKind::UnexpectedEof {
            ErrorKind::InvalidData.into()
        } else {
            error
        }
    })?;
    Ok(Some(frame))
}
