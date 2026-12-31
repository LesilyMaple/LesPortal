use crate::translation::{Direction, Translation};
use std::sync::{Arc, atomic::AtomicBool};

pub use lesportal_translation_preferences::Source;

/// The service layer knows why a request failed. The view must not infer
/// whether repeating the same request is useful from localized text.
pub struct RequestError {
    pub message: String,
    pub retryable: bool,
    pub service_disabled: bool,
}

impl RequestError {
    pub fn new(message: impl Into<String>, retryable: bool) -> Self {
        Self {
            message: message.into(),
            retryable,
            service_disabled: false,
        }
    }

    pub fn ai(message: impl Into<String>, code: &str) -> Self {
        let mut error = Self::new(
            message,
            matches!(
                code,
                "AI_NETWORK"
                    | "AI_TIMEOUT"
                    | "AI_STREAM_INTERRUPTED"
                    | "AI_RATE_LIMIT"
                    | "QUEUE_FULL"
                    | "AI_CONFIRMATION_BUSY"
            ),
        );
        error.service_disabled = code == "AI_DISABLED";
        error
    }
}

pub enum UiEvent {
    Open {
        execution: String,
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
        result: Result<Translation, RequestError>,
    },
    LookedUp {
        execution: String,
        request: u64,
        provider: Source,
        result: Result<String, RequestError>,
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
