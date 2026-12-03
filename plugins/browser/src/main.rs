#![windows_subsystem = "windows"]

use lesportal_sdk_runtime::{ActionContext, ActionError, Plugin, serve};
use serde_json::{Value, json};
use std::io;

struct Browser;

impl Plugin for Browser {
    fn invoke(
        &mut self,
        _action: &str,
        _input: Value,
        cx: &mut ActionContext<'_>,
    ) -> Result<Value, ActionError> {
        cx.send_foreground_chord()?;
        Ok(json!({}))
    }
}

fn main() -> io::Result<()> {
    serve(include_bytes!("../package/manifest.json"), Browser)
}
