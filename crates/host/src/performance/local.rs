//! Fast-only snapshot taken by the diagnostic writer. Keep the automatic
//! format independent of the user-initiated export and its resource queries.
use super::{METRICS, Stage, WINDOW, calls::Readiness, start, summarize, summarize_calls};
use serde_json::json;
use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

const HEADER: &[u8] = b"LesPortal host performance v1\n";
const MAX_LINE: usize = 16 * 1024;

#[derive(Default, PartialEq)]
pub(crate) struct LocalSummary {
    observations: u128,
    rejected: u64,
    starting: [u64; 4],
    ready: [u64; 4],
}

impl LocalSummary {
    pub(crate) fn flush(&mut self, platform: &Path) {
        let (next, overall, calls) = {
            let Ok(metrics) = METRICS.lock() else {
                return;
            };
            // A quiet library still polls. Include its cycle distribution in
            // the next real snapshot without generating an idle log stream.
            let counters = |state| metrics.calls.get(&state).map_or([0; 4], |g| g.counters());
            let next = Self {
                observations: metrics
                    .overall
                    .iter()
                    .filter(|(stage, _)| **stage != Stage::ManagerCycle)
                    .map(|(_, samples)| u128::from(samples.count))
                    .sum(),
                rejected: metrics.submit_rejected,
                starting: counters(Readiness::Starting),
                ready: counters(Readiness::Ready),
            };
            if next == *self {
                return;
            }
            (next, metrics.overall.clone(), metrics.calls.clone())
        };

        // Only fixed enums and numeric aggregates. No diagnostic strings,
        // process enumeration, invocation identifiers or plugin-supplied data.
        let snapshot = json!({
            "schema": 1,
            "host_version": env!("CARGO_PKG_VERSION"),
            "time_unix_ms": SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis(),
            "uptime_ms": start().elapsed().as_millis(),
            "window": WINDOW,
            "timings_us": summarize(overall),
            "by_readiness": summarize_calls(calls),
            "submit_rejected": next.rejected,
        });
        let mut line = snapshot.to_string();
        line.push('\n');
        if line.len() <= MAX_LINE
            && crate::platform_log::append(
                platform,
                "host-performance.log",
                "host-performance.log.1",
                HEADER,
                &line,
            )
            .is_ok()
        {
            *self = next;
        }
    }
}
