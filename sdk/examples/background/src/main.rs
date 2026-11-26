use lesportal_sdk_runtime::{ActionContext, ActionError, Plugin, serve};
use serde_json::{Value, json};
use std::{
    io,
    time::{Duration, Instant},
};

#[derive(Default)]
struct Timer {
    started: Option<Instant>,
    elapsed: Duration,
}

impl Plugin for Timer {
    fn set_background(&mut self, enabled: bool) {
        if enabled {
            self.started.get_or_insert_with(Instant::now);
        } else if let Some(start) = self.started.take() {
            self.elapsed += start.elapsed();
        }
    }

    fn invoke(
        &mut self,
        action: &str,
        _input: Value,
        _cx: &mut ActionContext<'_>,
    ) -> Result<Value, ActionError> {
        if action != "status" {
            return Err(ActionError::new("ACTION_UNKNOWN"));
        }
        let elapsed = self.elapsed + self.started.map(|s| s.elapsed()).unwrap_or_default();
        Ok(json!({"active": self.started.is_some(), "seconds": elapsed.as_secs()}))
    }
}

fn main() -> io::Result<()> {
    serve(include_bytes!("../package/manifest.json"), Timer::default())
}
