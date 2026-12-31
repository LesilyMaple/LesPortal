#![windows_subsystem = "windows"]

use lesportal_sdk_runtime::{ActionContext, ActionError, Plugin, serve};
use serde_json::{Value, json};
use std::io;

struct WindowTopmost;

impl Plugin for WindowTopmost {
    fn invoke(
        &mut self,
        _action: &str,
        _input: Value,
        cx: &mut ActionContext<'_>,
    ) -> Result<Value, ActionError> {
        let topmost = cx.toggle_foreground_topmost()?;
        let text = if topmost { "已置顶" } else { "已取消置顶" };
        Ok(json!({ "topmost": topmost, "text": text }))
    }
}

fn main() -> io::Result<()> {
    serve(include_bytes!("../package/manifest.json"), WindowTopmost)
}
