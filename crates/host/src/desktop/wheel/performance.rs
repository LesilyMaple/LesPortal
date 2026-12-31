//! The first three threshold crossings of a process. No click interception or file I/O here.
use super::diagnostics;
use std::{
    io,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed},
    },
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::System::SystemInformation::GetTickCount;

static COUNT: AtomicUsize = AtomicUsize::new(0);

#[derive(Default)]
pub(super) struct Observation(Option<Arc<Sample>>);

pub(super) struct Sample {
    start: Instant,
    index: usize,
    gesture: usize,
    dpi: u32,
    event_age_ms: i32,
    pub queue: AtomicU64,
    pub render: AtomicU64,
    pub material: AtomicU64,
    pub drawn: AtomicU64,
    pub uploaded: AtomicU64,
    pub checked: AtomicU64,
    pub shown: AtomicU64,
    pub flushed: AtomicU64,
    pub reused: AtomicBool,
    pub cached: AtomicBool,
    pub pending: AtomicBool,
}

impl Observation {
    pub fn start(gesture: usize, event_time: u32, dpi: u32) -> Self {
        let Ok(i) = COUNT.try_update(Relaxed, Relaxed, |n| (n < 3).then_some(n + 1)) else {
            return Self(None);
        };
        Self(Some(Arc::new(Sample {
            start: Instant::now(),
            index: i + 1,
            gesture,
            dpi,
            event_age_ms: unsafe { GetTickCount() }.wrapping_sub(event_time) as i32,
            queue: Default::default(),
            render: Default::default(),
            material: Default::default(),
            drawn: Default::default(),
            uploaded: Default::default(),
            checked: Default::default(),
            shown: Default::default(),
            flushed: Default::default(),
            reused: Default::default(),
            cached: Default::default(),
            pending: Default::default(),
        })))
    }

    pub fn measure(&self, stage: fn(&Sample) -> &AtomicU64) {
        if let Some(s) = self.0.as_deref() {
            s.mark(stage(s));
        }
    }

    pub fn render_sample(&self) -> Option<Arc<Sample>> {
        self.0.clone()
    }

    pub fn finish(&mut self, outcome: &'static str) {
        if let Some(sample) = self.0.take() {
            let elapsed = sample.elapsed();
            diagnostics::performance(Record {
                sample,
                outcome,
                elapsed,
            });
        }
    }
}

impl Drop for Observation {
    fn drop(&mut self) {
        self.finish("cancelled");
    }
}

impl Sample {
    fn elapsed(&self) -> u64 {
        self.start.elapsed().as_micros() as u64
    }

    pub fn mark(&self, stage: &AtomicU64) {
        stage.store(self.elapsed(), Relaxed);
    }
}

pub(super) struct Record {
    sample: Arc<Sample>,
    outcome: &'static str,
    elapsed: u64,
}

impl Record {
    pub fn write(&self, platform: &Path) -> io::Result<()> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let s = &self.sample;
        // Milestones are cumulative from the physical threshold crossing observed by the hook.
        let line = format!(
            "time_unix_ms={now} host_pid={} sample={} gesture_id={} outcome={} dpi={} event_age_ms={} dequeued_us={} render_us={} material_ready_us={} drawn_us={} uploaded_us={} verified_us={} shown_us={} flushed_us={} total_us={} buffers_reused={} cache_hit={} material_pending={}\n",
            std::process::id(),
            s.index,
            s.gesture,
            self.outcome,
            s.dpi,
            s.event_age_ms,
            s.queue.load(Relaxed),
            s.render.load(Relaxed),
            s.material.load(Relaxed),
            s.drawn.load(Relaxed),
            s.uploaded.load(Relaxed),
            s.checked.load(Relaxed),
            s.shown.load(Relaxed),
            s.flushed.load(Relaxed),
            self.elapsed,
            s.reused.load(Relaxed),
            s.cached.load(Relaxed),
            s.pending.load(Relaxed),
        );
        crate::platform_log::append(
            platform,
            "wheel-performance.log",
            "wheel-performance.log.1",
            b"LesPortal wheel performance v1\n",
            &line,
        )
    }
}
