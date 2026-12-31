//! Process-local platform timings. No action identifiers or payloads are collected.
mod calls;
mod local;
mod resources;

use crate::catalog::ProcessIdentity;
pub(crate) use calls::CallTiming;
pub(crate) use local::LocalSummary;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

const WINDOW: usize = 256;
static START: OnceLock<Instant> = OnceLock::new();
static METRICS: LazyLock<Mutex<Metrics>> = LazyLock::new(Mutex::default);

#[derive(Clone, Copy, Ord, PartialOrd, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Stage {
    HostReady,
    WheelDispatch,
    SelectionPermit,
    SelectionTimeout,
    WheelQueue,
    PaletteQueue,
    HotkeyQueue,
    ConfirmationQueue,
    ManagerQueue,
    ManagerCycle,
    ManagerCommand,
    HistoryPersist,
    SnapshotBuild,
    CatalogRefresh,
    SessionToManager,
    ManagerToSession,
    SessionStart,
    EntrypointCheck,
    SessionSpawn,
    PipeConnect,
    SessionRegister,
    TaskPersist,
    SessionQueue,
    DispatchWrite,
    PipeReadable,
    PluginAck,
    QueueToAccept,
    AcceptToWindowReady,
    ProceedToAttempt,
    ForegroundHandoff,
    ForegroundActivated,
}

type Timings = BTreeMap<Stage, Samples>;

#[derive(Clone, Default)]
struct Metrics {
    overall: Timings,
    calls: BTreeMap<calls::Readiness, calls::Group>,
    submit_rejected: u64,
    foreground: BTreeMap<&'static str, u64>,
    foreground_steps: BTreeMap<&'static str, BTreeMap<&'static str, u64>>,
    foreground_diagnostics: BTreeMap<&'static str, BTreeMap<&'static str, u64>>,
}

#[derive(Clone, Default)]
struct Samples {
    count: u64,
    recent: VecDeque<u64>,
}

pub(crate) fn start() -> Instant {
    *START.get_or_init(Instant::now)
}

#[must_use]
pub(crate) struct StageTimer {
    stage: Stage,
    started: Instant,
    excluded: Duration,
}

impl StageTimer {
    pub(crate) fn excluding<T>(&mut self, wait: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let result = wait();
        self.excluded += start.elapsed();
        result
    }
}

impl Drop for StageTimer {
    fn drop(&mut self) {
        self.stage
            .record_elapsed(self.started.elapsed().saturating_sub(self.excluded));
    }
}

impl Stage {
    pub(crate) fn timer(self) -> StageTimer {
        StageTimer {
            stage: self,
            started: Instant::now(),
            excluded: Duration::ZERO,
        }
    }

    pub(crate) fn record(self, since: Instant) {
        self.record_elapsed(since.elapsed());
    }

    pub(crate) fn record_batch(self, queued: &[Instant], taken: Instant) {
        if !queued.is_empty()
            && let Ok(mut metrics) = METRICS.lock()
        {
            let samples = metrics.overall.entry(self).or_default();
            for &at in queued {
                samples.push(taken.saturating_duration_since(at));
            }
        }
    }

    fn record_elapsed(self, elapsed: Duration) {
        if let Ok(mut metrics) = METRICS.lock() {
            metrics.overall.entry(self).or_default().push(elapsed);
        }
    }
}

pub(crate) fn submit_rejected() {
    if let Ok(mut metrics) = METRICS.lock() {
        metrics.submit_rejected = metrics.submit_rejected.saturating_add(1);
    }
}

/// Fixed vocabulary only. Intermediate observations are not completed handoffs.
pub(crate) fn foreground_event(phase: &'static str, result: &'static str) {
    if let Ok(mut metrics) = METRICS.lock() {
        let count = metrics
            .foreground_diagnostics
            .entry(phase)
            .or_default()
            .entry(result)
            .or_default();
        *count = count.saturating_add(1);
    }
}

pub(crate) fn foreground(step: &'static str, status: &'static str, since: Instant) {
    let elapsed = since.elapsed();
    if let Ok(mut metrics) = METRICS.lock() {
        let count = metrics
            .foreground_steps
            .entry(step)
            .or_default()
            .entry(status)
            .or_default();
        *count = count.saturating_add(1);
        if status == "activated" {
            metrics
                .overall
                .entry(Stage::ForegroundActivated)
                .or_default()
                .push(elapsed);
        }
        let count = metrics.foreground.entry(status).or_default();
        *count = count.saturating_add(1);
        metrics
            .overall
            .entry(Stage::ForegroundHandoff)
            .or_default()
            .push(elapsed);
    }
}

impl Samples {
    fn push(&mut self, elapsed: Duration) {
        self.count = self.count.saturating_add(1);
        if self.recent.len() == WINDOW {
            self.recent.pop_front();
        }
        self.recent
            .push_back(elapsed.as_micros().min(u64::MAX as u128) as u64);
    }

    fn summary(mut self) -> Value {
        let values = self.recent.make_contiguous();
        values.sort_unstable();
        let n = values.len();
        let percentile = |p: usize| values[(n * p).div_ceil(100) - 1];
        json!({
            "count": self.count, "samples": n,
            "p50": percentile(50), "p95": percentile(95), "max": percentile(100),
        })
    }
}

fn summarize(series: Timings) -> BTreeMap<Stage, Value> {
    series
        .into_iter()
        .map(|(stage, s)| (stage, s.summary()))
        .collect()
}

fn summarize_calls(
    groups: BTreeMap<calls::Readiness, calls::Group>,
) -> BTreeMap<calls::Readiness, Value> {
    groups
        .into_iter()
        .map(|(state, group)| (state, group.summary()))
        .collect()
}

pub(crate) fn snapshot(sessions: impl Iterator<Item = ProcessIdentity>) -> Value {
    // Release the lock before sorting or querying process information.
    let metrics = METRICS.lock().map(|m| m.clone()).unwrap_or_default();
    json!({
        "schema": 1, "host_version": env!("CARGO_PKG_VERSION"),
        "uptime_ms": start().elapsed().as_millis(),
        "window": WINDOW, "timings_us": summarize(metrics.overall),
        "by_readiness": summarize_calls(metrics.calls), "submit_rejected": metrics.submit_rejected,
        "foreground": metrics.foreground,
        "foreground_steps": metrics.foreground_steps,
        "foreground_diagnostics": metrics.foreground_diagnostics,
        "resources": resources::snapshot(sessions),
    })
}
