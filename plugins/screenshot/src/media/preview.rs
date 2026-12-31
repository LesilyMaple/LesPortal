#[cfg(test)]
mod tests;

use super::{
    Ffmpeg,
    process::{self, Child},
    recording::file_url,
};
use image::RgbaImage;
use std::{
    io::{self, BufRead, BufReader},
    path::Path,
    process::Command,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::Duration,
};

pub const PREVIEW_FPS: u32 = 30;
fn preview_cmd(
    tool: &Ffmpeg,
    path: &Path,
    seconds: f64,
    width: u32,
    fps: Option<f64>,
) -> Result<Command, String> {
    if !seconds.is_finite() || seconds < 0.0 {
        return Err("预览时间无效".into());
    }
    let mut cmd = tool.command();
    let w = width.clamp(8, 3840);
    let scale = format!("scale=w='min({w},iw)':h=-2");
    let filter = if let Some(fps) = fps {
        format!("fps={fps},{scale}")
    } else {
        scale
    };
    cmd.args(["-nostdin", "-protocol_whitelist", "file", "-ss"])
        // Segment timestamps use milliseconds. Seeking just before the nominal
        // frame avoids rounding 2/30 s beyond the frame at 0.066667 s.
        .arg(format!("{:.6}", (seconds - 0.001).max(0.)))
        .arg("-i")
        .arg(file_url(path))
        .args(["-an", "-vf"])
        .arg(filter);
    Ok(cmd)
}
pub fn preview_frame(
    tool: &Ffmpeg,
    path: &Path,
    seconds: f64,
    max_width: u32,
) -> Result<RgbaImage, String> {
    let mut cmd = preview_cmd(tool, path, seconds, max_width, None)?;
    cmd.args([
        "-frames:v",
        "1",
        "-c:v",
        "png",
        "-f",
        "image2pipe",
        "pipe:1",
    ]);
    let data = process::run(&cmd, &[], 64 * 1024 * 1024, Duration::from_secs(12))?;
    image::load_from_memory(&data)
        .map(|img| img.into_rgba8())
        .map_err(|e| e.to_string())
}

pub struct PreviewStream {
    rx: Receiver<RgbaImage>,
    child: Option<Child>,
}
impl PreviewStream {
    pub fn start(
        tool: &Ffmpeg,
        path: &Path,
        seconds: f64,
        max_width: u32,
        fps: f64,
    ) -> Result<Self, String> {
        let mut cmd = preview_cmd(tool, path, seconds, max_width, Some(fps))?;
        cmd.args([
            "-c:v",
            "pam",
            "-pix_fmt",
            "rgba",
            "-f",
            "image2pipe",
            "pipe:1",
        ]);
        let (tx, rx) = mpsc::sync_channel(2);
        let mut child = Child::spawn_with_output(&cmd, move |pipe| {
            thread::spawn(move || {
                let mut reader = BufReader::new(pipe);
                while let Some(image) = pam_frame(&mut reader)? {
                    if tx.send(image).is_err() {
                        break;
                    }
                }
                Ok(Vec::new())
            })
        })
        .map_err(|e| e.to_string())?;
        child.stdin.take();
        Ok(Self {
            rx,
            child: Some(child),
        })
    }
    pub fn release(active: &mut Option<Self>) -> Result<(), String> {
        if let Some(child) = active.as_ref().and_then(|stream| stream.child.as_ref()) {
            child
                .stop_and_wait(Duration::from_secs(5))
                .map_err(|e| format!("释放录屏预览文件失败，请重试 · {e}"))?;
        }
        if let Some(Self { rx, child }) = active.take() {
            // The reader may be blocked sending a frame to a full queue.
            drop(rx);
            if let Some(child) = child {
                child.join_stopped_readers();
            }
        }
        Ok(())
    }
    pub fn try_frame(&mut self) -> Result<Option<RgbaImage>, String> {
        match self.rx.try_recv() {
            Ok(img) => Ok(Some(img)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => {
                if let Some(child) = self.child.as_ref()
                    && !child
                        .done(Duration::from_secs(2))
                        .map_err(|e| e.to_string())?
                {
                    return Err("预览帧管道已关闭，解码器仍在运行".into());
                }
                if let Some(child) = self.child.take() {
                    child.finish(Duration::ZERO)?;
                }
                Ok(None)
            }
        }
    }
    pub fn is_finished(&self) -> bool {
        self.child.is_none()
    }
}
fn pam_frame(reader: &mut impl BufRead) -> io::Result<Option<RgbaImage>> {
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    if line.trim() != "P7" {
        return Err(io::Error::other("无效预览图像头"));
    }
    let mut w = 0u32;
    let mut h = 0u32;
    let mut depth = 0;
    let mut maxval = 0;
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 || line.len() > 256 {
            return Err(io::Error::other("无效预览图像属性"));
        }
        if line.trim() == "ENDHDR" {
            break;
        }
        if let Some((key, value)) = line.trim().split_once(' ') {
            match key {
                "WIDTH" => w = value.parse().unwrap_or(0),
                "HEIGHT" => h = value.parse().unwrap_or(0),
                "DEPTH" => depth = value.parse().unwrap_or(0),
                "MAXVAL" => maxval = value.parse().unwrap_or(0),
                _ => {}
            }
        }
    }
    if depth != 4
        || maxval != 255
        || w == 0
        || h == 0
        || u64::from(w) * u64::from(h) > 16 * 1024 * 1024
    {
        return Err(io::Error::other("无效预览图像尺寸"));
    }
    let mut im = RgbaImage::new(w, h);
    reader.read_exact(im.as_mut())?;
    Ok(Some(im))
}
