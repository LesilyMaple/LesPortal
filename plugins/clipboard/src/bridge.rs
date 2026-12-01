use crate::data::{Clean, Item, Kind, Payload, Stats};
use crate::native::FileCheck;
use std::sync::{Arc, atomic::AtomicBool};

#[derive(Clone, Copy)]
pub struct Status {
    pub authorized: bool,
    pub listening: bool,
    pub paused: bool,
    pub auto_paste: bool,
}

pub enum UiEvent {
    Open {
        execution: String,
        status: Status,
        handoff: Option<Arc<AtomicBool>>,
    },
    ForegroundProceed {
        execution: String,
        expected: u64,
    },
    ForegroundConfirmed {
        execution: String,
    },
    Listed {
        execution: String,
        seq: u64,
        items: Vec<Item>,
    },
    Thumbnails {
        execution: String,
        seq: u64,
        images: Vec<(i64, Vec<u8>)>,
    },
    Detail {
        execution: String,
        id: i64,
        payload: Payload,
    },
    Status {
        execution: String,
        status: Status,
    },
    Notice {
        execution: String,
        text: String,
    },
    RecordingNotice {
        execution: String,
        text: String,
    },
    Close {
        execution: String,
    },
    Files {
        execution: String,
        checks: Vec<FileCheck>,
    },
    Stats {
        execution: String,
        scope: Clean,
        stats: Stats,
    },
    Refresh {
        execution: String,
    },
    Written {
        execution: String,
    },
    Quit,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FileChoice {
    Available,
    Paths,
    Cancel,
}

pub enum UiAction {
    ForegroundReady {
        execution: String,
        hwnd: u64,
    },
    ForegroundAttempted {
        execution: String,
        result: Result<(), Option<u32>>,
    },
    Search {
        execution: String,
        seq: u64,
        kind: Option<Kind>,
        query: String,
    },
    Thumbnails {
        execution: String,
        seq: u64,
        ids: Vec<i64>,
    },
    Details {
        execution: String,
        id: i64,
    },
    Pin {
        execution: String,
        id: i64,
    },
    Delete {
        execution: String,
        id: i64,
    },
    Stats {
        execution: String,
        scope: Clean,
    },
    Clean {
        execution: String,
        scope: Clean,
    },
    Pause {
        execution: String,
        paused: bool,
    },
    AutoPaste {
        execution: String,
        enabled: bool,
    },
    Use {
        execution: String,
        ids: Vec<i64>,
        plain: bool,
        copy_only: bool,
        hwnd: u64,
    },
    FilesChoice {
        execution: String,
        choice: FileChoice,
        hwnd: u64,
    },
    Authorization {
        execution: String,
    },
    ReturnFocus {
        execution: String,
    },
    Cancel {
        execution: String,
    },
    Failed {
        execution: String,
        stage: &'static str,
    },
}

impl UiAction {
    pub fn execution(&self) -> &str {
        match self {
            Self::ForegroundReady { execution, .. }
            | Self::ForegroundAttempted { execution, .. }
            | Self::Search { execution, .. }
            | Self::Thumbnails { execution, .. }
            | Self::Details { execution, .. }
            | Self::Pin { execution, .. }
            | Self::Delete { execution, .. }
            | Self::Stats { execution, .. }
            | Self::Clean { execution, .. }
            | Self::Pause { execution, .. }
            | Self::AutoPaste { execution, .. }
            | Self::Use { execution, .. }
            | Self::FilesChoice { execution, .. }
            | Self::Authorization { execution }
            | Self::ReturnFocus { execution }
            | Self::Cancel { execution }
            | Self::Failed { execution, .. } => execution,
        }
    }
}
