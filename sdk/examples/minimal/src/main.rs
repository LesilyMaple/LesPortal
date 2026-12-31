use lesportal_sdk_runtime::{ActionContext, ActionError, Plugin, serve};
use serde_json::{Value, json};
use std::io;

struct Echo;

impl Plugin for Echo {
    fn invoke(
        &mut self,
        action: &str,
        input: Value,
        _cx: &mut ActionContext<'_>,
    ) -> Result<Value, ActionError> {
        match action {
            "echo" if input["source"] == "ocr" && input["text"] == "" => {
                Err(ActionError::new("OCR_UNAVAILABLE"))
            }
            "echo" => Ok(json!({ "text": input["text"] })),
            _ => Err(ActionError::new("ACTION_UNKNOWN")),
        }
    }
}

fn main() -> io::Result<()> {
    serve(include_bytes!("../package/manifest.json"), Echo)
}
