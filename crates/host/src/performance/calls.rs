//! One observation follows the invocation through the bounded queue and the IPC worker.
use super::{Duration, Instant, METRICS, Serialize, Stage, Timings, Value, json, summarize};

#[derive(Clone, Copy, Ord, PartialOrd, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Readiness {
    Starting,
    Ready,
}

#[derive(Clone, Default)]
pub(super) struct Group {
    enqueued: u64,
    ended_before_accept: u64,
    short_wait: u64,
    normal_wait: u64,
    timings: Timings,
}

impl Group {
    pub(super) fn counters(&self) -> [u64; 4] {
        [
            self.enqueued,
            self.ended_before_accept,
            self.short_wait,
            self.normal_wait,
        ]
    }

    pub(super) fn summary(self) -> Value {
        let accepted = self
            .timings
            .get(&Stage::QueueToAccept)
            .map_or(0, |s| s.count);
        json!({
            "enqueued": self.enqueued, "accepted": accepted,
            "ended_before_accept": self.ended_before_accept,
            "awaiting_accept": self.enqueued.saturating_sub(accepted).saturating_sub(self.ended_before_accept),
            "short_wait": self.short_wait, "normal_wait": self.normal_wait,
            "timings_us": summarize(self.timings),
        })
    }
}

pub(crate) struct CallTiming {
    queued_at: Instant,
    group: Option<Readiness>,
    saw_data: bool,
    short_wait: bool,
    normal_wait: bool,
}

impl Default for CallTiming {
    fn default() -> Self {
        Self {
            queued_at: Instant::now(),
            group: None,
            saw_data: false,
            short_wait: false,
            normal_wait: false,
        }
    }
}

impl CallTiming {
    pub(crate) fn queued(ready: bool) -> Self {
        let group = if ready {
            Readiness::Ready
        } else {
            Readiness::Starting
        };
        if let Ok(mut metrics) = METRICS.lock() {
            let g = metrics.calls.entry(group).or_default();
            g.enqueued = g.enqueued.saturating_add(1);
        }
        Self {
            group: Some(group),
            ..Self::default()
        }
    }

    // try_send returned ownership. This was never part of the admitted queue.
    pub(crate) fn retract(mut self) {
        if let Some(group) = self.group.take()
            && let Ok(mut metrics) = METRICS.lock()
        {
            let g = metrics.calls.entry(group).or_default();
            g.enqueued = g.enqueued.saturating_sub(1);
        }
    }

    fn record(&self, samples: &[(Stage, Duration)]) {
        if let Some(group) = self.group
            && let Ok(mut metrics) = METRICS.lock()
        {
            for &(stage, elapsed) in samples {
                metrics.overall.entry(stage).or_default().push(elapsed);
                let g = metrics.calls.entry(group).or_default();
                g.timings.entry(stage).or_default().push(elapsed);
            }
        }
    }

    pub(crate) fn dispatching(&self) {
        self.record(&[(Stage::SessionQueue, self.queued_at.elapsed())]);
    }

    pub(crate) fn written(&self, elapsed: Duration) {
        self.record(&[(Stage::DispatchWrite, elapsed)]);
    }

    // A shared pipe may contain a different call's frame. This is not an ACK.
    pub(crate) fn readable(&mut self, written_at: Instant, now: Instant) {
        if !self.saw_data {
            self.saw_data = true;
            self.record(&[(Stage::PipeReadable, now.duration_since(written_at))]);
        }
    }

    pub(crate) fn waiting(&mut self, short: bool) {
        let seen = if short {
            &mut self.short_wait
        } else {
            &mut self.normal_wait
        };
        let Some(group) = self.group else { return };
        if *seen {
            return;
        }
        *seen = true;
        if let Ok(mut metrics) = METRICS.lock() {
            let g = metrics.calls.entry(group).or_default();
            let count = if short {
                &mut g.short_wait
            } else {
                &mut g.normal_wait
            };
            *count = count.saturating_add(1);
        }
    }

    pub(crate) fn accepted(&mut self, written_at: Instant, now: Instant) {
        // Both series and the accepted count must describe the same snapshot.
        self.record(&[
            (Stage::PluginAck, now.duration_since(written_at)),
            (Stage::QueueToAccept, now.duration_since(self.queued_at)),
        ]);
        self.group = None;
    }
}

// Covers local cancellation, failed startup/write, and all exits of the dispatcher.
// This says nothing about the final business result of a successfully accepted call.
impl Drop for CallTiming {
    fn drop(&mut self) {
        if let Some(group) = self.group
            && let Ok(mut metrics) = METRICS.lock()
        {
            let g = metrics.calls.entry(group).or_default();
            g.ended_before_accept = g.ended_before_accept.saturating_add(1);
        }
    }
}
