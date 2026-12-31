use crate::data::{
    Payload,
    search::{Results, Search},
};
use crate::native::FileCheck;
use std::sync::{
    Arc, Mutex, Weak,
    atomic::{AtomicBool, Ordering},
};

// Queued messages carry a wakeup, not a copy of the search text or rows.
// An older wakeup must never take a newer query past a pin/delete action.
#[derive(Clone, Default)]
pub struct PendingSearch(Arc<Mutex<Option<(u64, Search)>>>);
impl PendingSearch {
    pub fn clear(&self) {
        self.0.lock().unwrap().take();
    }
    pub fn put(&self, seq: u64, search: Search, valid: &AtomicBool) -> bool {
        let mut slot = self.0.lock().unwrap();
        if !valid.load(Ordering::Acquire) {
            return false;
        }
        *slot = Some((seq, search));
        true
    }
    pub fn take(&self, seq: u64) -> Option<Search> {
        let mut slot = self.0.lock().unwrap();
        if slot.as_ref()?.0 != seq {
            return None;
        }
        slot.take().map(|(_, search)| search)
    }
}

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
        result: Result<Option<Results>, String>,
    },
    Thumbnails {
        execution: String,
        seq: u64,
        result: Result<Vec<(i64, Vec<u8>)>, String>,
    },
    RowImage {
        execution: String,
        seq: u64,
        id: i64,
        result: Option<Vec<u8>>,
    },
    Detail {
        execution: String,
        id: i64,
        request: Weak<()>,
        result: Result<Payload, String>,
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
        checks: Arc<[FileCheck]>,
    },
    Refresh {
        execution: String,
        revision: u64,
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
        pending: PendingSearch,
        valid: Arc<AtomicBool>,
    },
    Thumbnails {
        execution: String,
        seq: u64,
        valid: Arc<AtomicBool>,
        ids: Vec<i64>,
    },
    RowImage {
        execution: String,
        seq: u64,
        id: i64,
        request: Weak<()>,
        width: u32,
        height: u32,
    },
    Details {
        execution: String,
        id: i64,
        request: Weak<()>,
    },
    Pin {
        execution: String,
        id: i64,
        revision: u64,
    },
    Delete {
        execution: String,
        id: i64,
        revision: u64,
    },
    Use {
        execution: String,
        ids: Vec<i64>,
        revision: u64,
        plain: bool,
        copy_only: bool,
        hwnd: u64,
    },
    FilesChoice {
        execution: String,
        choice: FileChoice,
        hwnd: u64,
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
            | Self::RowImage { execution, .. }
            | Self::Details { execution, .. }
            | Self::Pin { execution, .. }
            | Self::Delete { execution, .. }
            | Self::Use { execution, .. }
            | Self::FilesChoice { execution, .. }
            | Self::ReturnFocus { execution }
            | Self::Cancel { execution }
            | Self::Failed { execution, .. } => execution,
        }
    }
}
