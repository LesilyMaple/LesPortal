use crate::translation::{Direction, Translation};
use std::sync::{Arc, atomic::AtomicBool};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Ai,
    Youdao,
}

impl Source {
    pub(crate) fn for_action(id: &str) -> Option<Self> {
        match id {
            "translation.open" => Some(Self::Ai),
            "translation.youdao" => Some(Self::Youdao),
            _ => None,
        }
    }
}

pub enum UiEvent {
    Open {
        execution: String,
        source: Source,
        text: Option<String>,
        handoff: Option<Arc<AtomicBool>>,
    },
    Refocus {
        owner: String,
        execution: String,
        handoff: bool,
        active: Arc<AtomicBool>,
    },
    EndRefocus {
        execution: String,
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
    LookedUp {
        execution: String,
        request: u64,
        result: Result<crate::youdao::LookupResult, String>,
    },
    Close {
        execution: String,
    },
    Quit,
}

pub enum UiAction {
    Refocused {
        execution: String,
    },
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
        provider: Source,
        request: u64,
        source: String,
        direction: Direction,
    },
    CancelRequest {
        execution: String,
        provider: Source,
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
            Self::Refocused { execution }
            | Self::ForegroundReady { execution, .. }
            | Self::ForegroundAttempted { execution, .. }
            | Self::Translate { execution, .. }
            | Self::CancelRequest { execution, .. }
            | Self::Close { execution }
            | Self::Failed { execution, .. }
            | Self::Report { execution, .. } => execution,
        }
    }
}
