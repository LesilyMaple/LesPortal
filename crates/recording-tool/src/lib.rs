//! Recording tool configuration and bounded child processes shared by the
//! Host, screenshot and quick-preview. Each plugin owns its settings and playback.
mod ffmpeg;
pub mod process;

pub use ffmpeg::{Ffmpeg, FfmpegSettings, ToolError};
