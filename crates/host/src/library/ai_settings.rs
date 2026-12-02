use super::Library;
use crate::catalog::{
    Catalog,
    ai::{AiEdit, AiProviderIdentity},
};
use crate::plugin_process::host_log;

pub(crate) enum AiSettingsCommand {
    Save(AiEdit),
    Default(String, i64),
    Bind(String, i64, AiProviderIdentity),
    Delete(String, i64),
    Background(String, AiProviderIdentity, bool),
    Probe(String, i64, bool),
}

pub(crate) fn ai_error_hint(code: &str) -> &'static str {
    match code {
        "AI_KEY_REQUIRED" | "AI_KEY_UNAVAILABLE" | "AI_AUTH" => lesportal_ui::zh!("host.ai.fixKey"),
        "AI_PROVIDER_UNBOUND" => lesportal_ui::zh!("host.ai.fixBinding"),
        "AI_PROVIDER_UNAVAILABLE" | "AI_PROVIDER_INCOMPATIBLE" => {
            lesportal_ui::zh!("host.ai.fixProvider")
        }
        "AI_MODEL_REQUIRED" | "AI_MODEL_UNAVAILABLE" => lesportal_ui::zh!("host.ai.fixModel"),
        "AI_PERMISSION_DENIED" => lesportal_ui::zh!("host.ai.fixPermission"),
        "AI_CONFIRMATION_BUSY" => lesportal_ui::zh!("host.ai.busy"),
        "AI_BALANCE" => lesportal_ui::zh!("host.ai.balance"),
        "AI_RATE_LIMIT" => lesportal_ui::zh!("host.ai.limited"),
        "AI_NETWORK" | "AI_TIMEOUT" => lesportal_ui::zh!("host.ai.network"),
        "AI_REDIRECT" => lesportal_ui::zh!("host.ai.redirect"),
        "AI_CONNECTION_CHANGED" => lesportal_ui::zh!("host.ai.staleSelection"),
        "AI_CANCELLED" => lesportal_ui::zh!("host.ai.cancelled"),
        _ => lesportal_ui::zh!("host.ai.seeDiagnostics"),
    }
}

impl Library {
    pub(super) fn ai_settings_command(
        &mut self,
        catalog: &Catalog,
        command: AiSettingsCommand,
    ) -> Result<String, String> {
        if let AiSettingsCommand::Probe(id, rev, list) = command {
            let outcome = self
                .state
                .ai
                .connections
                .iter()
                .find(|c| c.id == id && c.revision == rev)
                .cloned()
                .ok_or_else(|| "AI_CONNECTION_CHANGED".to_string())
                .and_then(|profile| self.start_ai_probe(catalog, &profile, list));
            let execution = outcome.map_err(|reason| {
                let code = reason
                    .split_whitespace()
                    .next()
                    .filter(|s| {
                        s.starts_with("AI_")
                            && s.len() <= 64
                            && s.bytes()
                                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                    })
                    .unwrap_or("AI_ACTION_UNAVAILABLE");
                let request = self.ai_setup_error(
                    catalog,
                    if list {
                        "models.admission"
                    } else {
                        "verify.admission"
                    },
                    code,
                    None,
                );
                format!(
                    lesportal_ui::zh!("host.ai.probeFailure"),
                    ai_error_hint(code),
                    code = code,
                    request = request
                )
            })?;
            self.state.ai_probe.insert(id, (execution, list, None));
            return Ok(if list {
                lesportal_ui::zh!("host.ai.listPending")
            } else {
                lesportal_ui::zh!("host.ai.verifyPending")
            }
            .into());
        }
        let (result, step, message, clear_probe) = match command {
            AiSettingsCommand::Save(edit) => {
                let id = edit.existing.as_ref().map(|(id, _)| id.clone());
                (
                    catalog.save_ai_connection(edit),
                    "save",
                    lesportal_ui::zh!("host.ai.saved"),
                    id,
                )
            }
            AiSettingsCommand::Default(id, rev) => (
                catalog.select_ai_default(&id, rev),
                "default",
                lesportal_ui::zh!("host.ai.selected"),
                None,
            ),
            AiSettingsCommand::Bind(id, rev, provider) => (
                catalog.bind_ai_key(&id, rev, &provider),
                "bind",
                lesportal_ui::zh!("host.ai.rebound"),
                Some(id),
            ),
            AiSettingsCommand::Delete(id, rev) => (
                catalog.delete_ai_connection(&id, rev),
                "delete",
                lesportal_ui::zh!("host.ai.deleted"),
                Some(id),
            ),
            AiSettingsCommand::Background(id, identity, allow) => (
                catalog.set_ai_background(&id, &identity, allow),
                "background",
                lesportal_ui::zh!("host.ai.savedBackground"),
                None,
            ),
            AiSettingsCommand::Probe(..) => unreachable!(),
        };
        result.map_err(|error| {
            let system = error
                .downcast_ref::<std::io::Error>()
                .and_then(std::io::Error::raw_os_error)
                .or_else(|| match error.downcast_ref::<rusqlite::Error>() {
                    Some(rusqlite::Error::SqliteFailure(err, _)) => Some(err.extended_code),
                    _ => None,
                });
            let description = if step == "bind" && error.is::<std::io::Error>() {
                format!(lesportal_ui::zh!("host.ai.decryptFailed"), error)
            } else {
                error.to_string()
            };
            let request = self.ai_setup_error(catalog, step, "AI_SETTINGS_FAILED", system);
            format!(
                lesportal_ui::zh!("host.ai.settingFailure"),
                error = description,
                request = request
            )
        })?;
        if let Some(id) = clear_probe {
            self.state.ai_probe.remove(&id);
        }
        self.state.ai = match catalog.ai_settings() {
            Ok(settings) => settings,
            Err(error) => {
                // An already committed revocation must also take effect when the readback fails.
                self.state.ai = Default::default();
                let request = self.ai_setup_error(catalog, "readback", "AI_SETTINGS_FAILED", None);
                return Err(format!(
                    lesportal_ui::zh!("host.ai.settingFailure"),
                    error = error,
                    request = request
                ));
            }
        };
        Ok(message.into())
    }

    fn ai_setup_error(
        &mut self,
        catalog: &Catalog,
        step: &str,
        code: &str,
        system: Option<i32>,
    ) -> String {
        let request = uuid::Uuid::new_v4().to_string();
        let stored = catalog
            .ai_setup_failure(&request, step, code, system)
            .is_ok();
        host_log(format_args!(
            "event=ai_settings_failure request_id={request} step={step} code={code} system={system:?} persisted={stored}"
        ));
        if stored && let Ok(settings) = catalog.ai_settings() {
            self.state.ai = settings;
        }
        request
    }
}
