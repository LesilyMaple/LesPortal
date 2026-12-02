use crate::translation::{Direction, Translation};
use std::sync::{Arc, atomic::AtomicBool};

pub enum UiEvent {
    Open {
        execution: String,
        text: Option<String>,
        handoff: Option<Arc<AtomicBool>>,
    },
    ForegroundProceed {
        execution: String,
        expected: u64,
    },
    ForegroundConfirmed {
        execution: String,
    },
    Translated {
        execution: String,
        request: u64,
        result: Result<Translation, String>,
    },
    Close {
        execution: String,
    },
    Quit,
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
    Translate {
        execution: String,
        request: u64,
        source: String,
        direction: Direction,
    },
    CancelRequest {
        execution: String,
        request: u64,
    },
    Close {
        execution: String,
    },
    Failed {
        execution: String,
        step: &'static str,
        system_code: Option<u32>,
    },
    Report {
        execution: String,
        step: &'static str,
        system_code: Option<u32>,
    },
}

impl UiAction {
    pub fn execution(&self) -> &str {
        match self {
            Self::ForegroundReady { execution, .. }
            | Self::ForegroundAttempted { execution, .. }
            | Self::Translate { execution, .. }
            | Self::CancelRequest { execution, .. }
            | Self::Close { execution }
            | Self::Failed { execution, .. }
            | Self::Report { execution, .. } => execution,
        }
    }
}
