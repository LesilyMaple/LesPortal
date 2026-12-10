mod capture;
mod elevated_temp;
mod helper;
mod leases;
mod prepare;

use crate::model::{RunMode, Script};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

pub use crate::interpreters::{availability, wsl_distributions};
pub use helper::helper_entry;
pub use leases::AssetLeases;
pub(crate) use prepare::inline_file_bytes;
pub use prepare::pin_interpreter;
type Result<T> = std::result::Result<T, RunError>;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RunResult {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunError {
    pub step: String,
    pub system_code: Option<i32>,
    pub message: String,
    pub cancelled: bool,
}

impl RunError {
    fn message(step: &str, message: impl Into<String>) -> Self {
        Self {
            step: step.into(),
            system_code: None,
            message: message.into(),
            cancelled: false,
        }
    }
    fn cancelled() -> Self {
        Self {
            cancelled: true,
            ..Self::message("CANCELLED", "用户已取消本次运行。")
        }
    }
}

fn io_error(step: &'static str) -> impl FnOnce(io::Error) -> RunError {
    move |e| RunError {
        step: step.into(),
        system_code: e.raw_os_error(),
        message: e.to_string(),
        cancelled: false,
    }
}

pub fn run(
    script: &Script,
    temp_dir: &Path,
    cancel: &AtomicBool,
    leases: AssetLeases,
) -> Result<RunResult> {
    script
        .validate()
        .map_err(|m| RunError::message("INVALID_SCRIPT", m))?;
    if script.source == crate::model::Source::Shortcut {
        return Err(RunError::message(
            "INVALID_SCRIPT",
            "发送按键须由主程序处理。",
        ));
    }
    if cancel.load(Ordering::Acquire) {
        return Err(RunError::cancelled());
    }
    if script.elevated || script.mode != RunMode::Silent {
        helper::dispatch(script, temp_dir, cancel, &leases)
    } else {
        let spec = prepare::prepare(script, temp_dir, &prepare::home()?)?;
        capture::run(&spec, cancel, &leases)
    }
}
