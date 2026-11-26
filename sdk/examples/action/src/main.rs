use lesportal_sdk_runtime::{ActionContext, ActionError, Plugin, serve};
use serde_json::{Value, json};
use std::io;

struct Echo;

impl Plugin for Echo {
    fn invoke(
        &mut self,
        action: &str,
        input: Value,
        cx: &mut ActionContext<'_>,
    ) -> Result<Value, ActionError> {
        match action {
            "echo" if input["source"] == "ocr" && input["text"] == "" => {
                Err(ActionError::new("OCR_UNAVAILABLE"))
            }
            "echo" => Ok(json!({ "text": input["text"] })),
            "settings-summary" => {
                let secret_configured = cx.read_secret("access-token")?.is_some();
                Ok(
                    json!({"label":cx.setting("label"),"enabled":cx.setting("enabled"),"limit":cx.setting("limit"),"secretConfigured":secret_configured}),
                )
            }
            // The Host verifies the declared high-risk policy. The example only returns a receipt.
            "confirm-receipt" => Ok(json!({"acknowledged":true})),
            "providers" | "require-timer" => {
                let providers = cx.providers("sdk.timer")?;
                if action == "require-timer" && providers.is_empty() {
                    return Err(ActionError::new("PROVIDER_UNAVAILABLE"));
                }
                let providers: Vec<Value> = providers.into_iter().map(|(plugin_id, version, action_id)|
                    json!({"pluginId":plugin_id,"version":version,"actionId":action_id})).collect();
                Ok(json!({"providers":providers}))
            }
            _ => Err(ActionError::new("ACTION_UNKNOWN")),
        }
    }
}

fn main() -> io::Result<()> {
    serve(include_bytes!("../package/manifest.json"), Echo)
}
