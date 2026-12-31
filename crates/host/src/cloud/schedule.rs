//! Automatic sync only. Manual requests are dispatched by the manager.
use super::{Config, Direction, Frequency};
use std::time::{Duration, Instant};
use windows::{
    Networking::Connectivity::{NetworkConnectivityLevel, NetworkCostType, NetworkInformation},
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
};
use windows_sys::Win32::UI::Shell::{
    QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
};

#[derive(Default)]
pub(super) struct Schedule {
    poll: Option<Instant>,
    first_edit: Option<Instant>,
    upload: Option<Instant>,
    retry: Option<(Instant, Duration)>,
    failures: usize,
    quiet_rounds: u8,
}

impl Schedule {
    pub(super) fn edited(&mut self, c: &Config) {
        let seconds = match c.frequency {
            Frequency::Smart => 10,
            Frequency::Fast => 2,
            Frequency::Economy => 60,
            Frequency::Custom => u64::from(c.delay_secs.clamp(1, 600)),
            Frequency::Manual => return,
        };
        let now = Instant::now();
        let first = *self.first_edit.get_or_insert(now);
        let deadline = first + Duration::from_secs(seconds.max(60));
        self.upload = Some(deadline.min(now + Duration::from_secs(seconds)));
    }

    pub(super) fn wait(&self, c: &Config, limit: Duration) -> Duration {
        if c.frequency == Frequency::Manual || c.direction == Direction::Off {
            return limit;
        }
        // Newly saved changes must not defeat provider throttling or the offline delay.
        if let Some((start, delay)) = self.retry {
            return limit.min(delay.saturating_sub(start.elapsed()));
        }
        let now = Instant::now();
        let poll = self.poll.unwrap_or(now);
        let next = self.upload.map_or(poll, |upload| poll.min(upload));
        limit.min(next.saturating_duration_since(now))
    }

    pub(super) fn started(&mut self) {
        // Consume only the batch that is about to be exported. Edits arriving while the
        // worker is in flight must survive the completion of that request.
        self.first_edit = None;
        self.upload = None;
        self.retry = None;
    }

    pub(super) fn done(&mut self, c: &Config, changed: bool) {
        self.retry = None;
        self.failures = 0;
        self.quiet_rounds = if changed {
            0
        } else {
            self.quiet_rounds.saturating_add(1)
        };
        let minutes = match c.frequency {
            Frequency::Smart => match self.quiet_rounds {
                0 => 1,
                1..=3 => 5,
                4..=5 => 15,
                _ => 30,
            },
            Frequency::Fast => 1,
            Frequency::Economy => 30,
            Frequency::Custom => u64::from(c.poll_mins.clamp(1, 1440)),
            Frequency::Manual => {
                self.poll = None;
                return;
            }
        };
        self.poll = Some(Instant::now() + Duration::from_secs(minutes * 60));
    }

    pub(super) fn failed(&mut self, error: &str) {
        const BACKOFF: [u64; 5] = [5, 30, 120, 600, 1800];
        let server = error
            .strip_prefix("[retry=")
            .and_then(|s| s.split_once(']'))
            .and_then(|(s, _)| s.parse::<u64>().ok())
            .unwrap_or(0);
        let seconds = BACKOFF[self.failures].max(server);
        self.failures = (self.failures + 1).min(BACKOFF.len() - 1);
        self.retry = Some((Instant::now(), Duration::from_secs(seconds)));
    }

    pub(super) fn deferred(&mut self) {
        self.retry = Some((Instant::now(), Duration::from_secs(30)));
    }
}

struct Runtime;

impl Drop for Runtime {
    fn drop(&mut self) {
        // SAFETY: The worker that successfully initialized WinRT owns this local guard.
        unsafe { RoUninitialize() };
    }
}

fn network(pause_metered: bool) -> windows::core::Result<Option<&'static str>> {
    // SAFETY: Run on the transfer worker. Drop all profiles before uninitializing WinRT.
    unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
    let _runtime = Runtime;
    let profile = NetworkInformation::GetInternetConnectionProfile()?;
    if profile.GetNetworkConnectivityLevel()? != NetworkConnectivityLevel::InternetAccess {
        return Ok(Some("网络尚未连接，自动同步稍后重试。"));
    }
    if pause_metered {
        let cost = profile.GetConnectionCost()?;
        if cost.NetworkCostType()? != NetworkCostType::Unrestricted
            || cost.Roaming()?
            || cost.OverDataLimit()?
            || cost.ApproachingDataLimit()?
            || cost.BackgroundDataUsageRestricted()?
        {
            return Ok(Some("当前网络按流量计费或用量受限，自动同步已暂缓。"));
        }
    }
    Ok(None)
}

/// Called on the worker before contacting storage, never in the library or UI event loop.
pub(super) fn hold(c: &Config) -> Option<&'static str> {
    if c.pause_games {
        let mut state = 0;
        // SAFETY: The shell writes a single notification-state value into this local.
        if unsafe { SHQueryUserNotificationState(&mut state) } < 0 {
            return Some("暂时无法确认全屏状态，自动同步稍后重试。");
        }
        if matches!(
            state,
            QUNS_BUSY | QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE
        ) {
            return Some("正在全屏使用或演示，自动同步已暂缓。");
        }
    }
    network(c.pause_metered).unwrap_or(Some("暂时无法确认网络状态，自动同步稍后重试。"))
}
