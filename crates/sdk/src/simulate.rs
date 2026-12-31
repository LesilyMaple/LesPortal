use super::{checked, executable, invalid, limited, resources, write};
use lesportal_protocol as protocol;
use lesportal_protocol::{
    FEATURES, Frame, HOST_API, MAX_FRAME_BYTES, Manifest, Message,
    package::entry_path,
    pipe::{PIPE_PREFIX, Server},
    read_frame, write_frame,
};
use std::{
    fs::{self, File},
    io::{self, Write},
    os::windows::process::CommandExt,
    path::Path,
    process::{self, Child, Command, Stdio},
    sync::atomic::AtomicBool,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const HANDSHAKE: Duration = Duration::from_secs(10);
const RESULT: Duration = Duration::from_secs(30);

// New Host features need an explicit headless behavior before the simulator offers them.
const SIMULATED_FEATURES: &[&str] = &[
    protocol::TRANSLATION_SOURCES,
    protocol::TRANSLATION_UAPI,
    protocol::TRANSLATION_EXTRA,
    protocol::TRANSLATION_PUBLIC,
    protocol::AI_CAPABILITY,
    protocol::AI_STREAM,
    "actions.invoke",
    "windows.open",
    protocol::FOREGROUND_HANDOFF,
    protocol::FOREGROUND_CHORD,
    protocol::FOREGROUND_TOPMOST,
    protocol::PALETTE_TEXT_INPUT,
    "upgrade.prepare",
    "runtime.control",
    "runtime.backgroundSettings",
    "actions.cancel",
    "desktop.interaction",
    "clipboard.paste",
    protocol::clipboard::FEATURE,
    "storage.privateHistory",
    "publicAction.invoke",
    "settings.secret.read",
    "capability.query",
    "diagnostics.events",
];

struct OwnedChild(Child);
impl Drop for OwnedChild {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

pub(super) fn run(
    pkg: &Path,
    action: &str,
    input: &Path,
    log_parent: &Path,
    interrupt: bool,
) -> io::Result<()> {
    fs::create_dir_all(log_parent)?;
    let dir = tempfile::Builder::new()
        .prefix("lesportal-sdk-")
        .tempdir_in(log_parent)?
        .keep()
        .canonicalize()?;
    let execution = Uuid::new_v4().to_string();
    let path = dir.join("events.log");
    let mut log = File::create_new(&path)?;
    println!("SDK 独立运行目录 {} · 执行 ID {execution}", dir.display());
    writeln!(
        log,
        "mode=development event=started execution_id={execution}"
    )?;
    let result = (|| {
        let (manifest, bytes) = checked(&pkg.join("manifest.json"))?;
        if let Some(reason) = manifest.platform_issue() {
            return Err(invalid(format!("VERSION_INCOMPATIBLE · {reason}")));
        }
        if manifest
            .required_features
            .iter()
            .any(|f| f == protocol::SCRIPT_CATALOG)
        {
            return Err(invalid(
                "SCRIPT_CATALOG_UNAVAILABLE · SDK 模拟目录没有 Host 脚本库和交互授权，请从已启用的插件运行已保存脚本",
            ));
        }
        let offered: Vec<_> = FEATURES
            .iter()
            .copied()
            .filter(|f| SIMULATED_FEATURES.contains(f))
            .collect();
        if let Some(feature) = manifest
            .required_features
            .iter()
            .find(|f| !offered.contains(&f.as_str()))
        {
            return Err(invalid(format!(
                "VERSION_INCOMPATIBLE · SDK 模拟器不支持必需特性 {feature}"
            )));
        }
        let def = manifest
            .actions
            .iter()
            .find(|a| a.action_id == action && a.visibility == "public")
            .ok_or_else(|| invalid("ACTION_NOT_FOUND · 请选择已声明的公开动作"))?;
        let parameters = protocol::parse_json(&limited(input, MAX_FRAME_BYTES)?)?;
        def.input
            .validate(&parameters)
            .map_err(|e| invalid(format!("INPUT_INVALID · {e}")))?;
        let entry = entry_path(&manifest.entrypoint)?;
        let mut exe = executable(&pkg.join(&entry))?;
        let copy = dir.join("program");
        write(&copy, Path::new("manifest.json"), &bytes)?;
        resources(&manifest, pkg, Some(&copy))?;
        let run_exe = copy.join(entry);
        fs::create_dir_all(run_exe.parent().unwrap())?;
        {
            let mut writer = File::create_new(&run_exe)?;
            io::copy(&mut exe, &mut writer)?;
            writer.sync_all()?;
        }
        let standard = dir.join("standard");
        let cache = dir.join("cache");
        let temp = cache.join("temp");
        fs::create_dir(&standard)?;
        fs::create_dir_all(&temp)?;
        let runtime = Uuid::new_v4().to_string();
        let endpoint = format!("{PIPE_PREFIX}{runtime}");
        let pipe = Server::create(&endpoint)?;
        let mut command = Command::new(&run_exe);
        command.env_clear();
        if manifest
            .required_features
            .iter()
            .any(|f| f == "storage.privateHistory")
        {
            let history = dir.join("history");
            fs::create_dir(&history)?;
            command.env("LESPORTAL_PLUGIN_HISTORY_DIR", history);
        }
        for name in [
            "SystemRoot",
            "WINDIR",
            "SystemDrive",
            "NUMBER_OF_PROCESSORS",
            "PROCESSOR_ARCHITECTURE",
        ] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        let child = command
            .current_dir(&copy)
            .env("TEMP", &temp)
            .env("TMP", &temp)
            .env("USERPROFILE", &dir)
            .env("APPDATA", &cache)
            .env("LOCALAPPDATA", &cache)
            .env("LESPORTAL_HOST_PID", process::id().to_string())
            .env("LESPORTAL_PIPE_NAME", endpoint)
            .env("LESPORTAL_GENERATION", "1")
            .env("LESPORTAL_RUNTIME_ID", &runtime)
            .env("LESPORTAL_START_MODE", "normal")
            .env("LESPORTAL_PLUGIN_DATA_DIR", &standard)
            .env("LESPORTAL_PLUGIN_CACHE_DIR", &cache)
            .env("LESPORTAL_PLUGIN_TEMP_DIR", &temp)
            .env("LESPORTAL_PLUGIN_SETTINGS_JSON", "{}")
            .creation_flags(0x08000000)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let mut child = OwnedChild(child);
        writeln!(
            log,
            "event=spawned plugin={} action={action} execution_id={execution} pid={}",
            manifest.plugin_id,
            child.0.id()
        )?;
        let deadline = Instant::now() + HANDSHAKE;
        while !pipe.connected_to(child.0.id())? {
            if child.0.try_wait()?.is_some() {
                return Err(invalid("PLUGIN_EXITED · 插件在握手前退出"));
            }
            if Instant::now() >= deadline {
                return Err(invalid("HANDSHAKE_TIMEOUT · 插件未连接开发管道"));
            }
            thread::sleep(Duration::from_millis(12));
        }
        let send = |m| Frame::new(&manifest.plugin_id, &runtime, 1, m);
        let stopping = AtomicBool::new(false);
        write_frame(
            &mut pipe.until(deadline, &stopping),
            &send(Message::Hello {
                host_api: HOST_API.to_owned(),
                features: offered.iter().map(|f| f.to_string()).collect(),
            }),
        )?;
        let receive = |deadline| -> io::Result<Message> {
            let f = read_frame(&mut pipe.until(deadline, &stopping))?;
            f.validate_session(&manifest.plugin_id, &runtime, 1)?;
            Ok(f.message)
        };
        let features = validate_registration(&manifest, &offered, receive(deadline)?)?;
        writeln!(log, "event=registered execution_id={execution}")?;
        let stop_child = |child: &mut Child| -> io::Result<()> {
            let deadline = Instant::now() + Duration::from_secs(3);
            write_frame(&mut pipe.until(deadline, &stopping), &send(Message::Stop))?;
            while child.try_wait()?.is_none() {
                if Instant::now() >= deadline {
                    return Err(invalid("STOP_TIMEOUT · 开发子进程未按期退出"));
                }
                thread::sleep(Duration::from_millis(12));
            }
            Ok(())
        };
        if features.iter().any(|f| f == protocol::FOREGROUND_HANDOFF)
            && manifest.foreground_window(action).is_some()
        {
            stop_child(&mut child.0)?;
            writeln!(
                log,
                "event=foreground_unavailable execution_id={execution} status=noDesktop"
            )?;
            return Err(invalid(
                "NO_INTERACTIVE_DESKTOP · 模拟器无交互桌面，请在 Host 内验证窗口前台交接",
            ));
        }
        let deadline = Instant::now() + RESULT;
        write_frame(
            &mut pipe.until(deadline, &stopping),
            &send(Message::Invoke {
                execution_id: execution.clone(),
                action_id: action.to_owned(),
                parameters,
            }),
        )?;
        match receive(deadline)? {
            Message::Accepted { execution_id: id } if id == execution => {}
            other => return Err(remote_error(other, &manifest, &execution)),
        }
        writeln!(log, "event=accepted execution_id={execution}")?;
        if interrupt {
            child.0.kill()?;
            child.0.wait()?;
            writeln!(log, "event=injected_exit execution_id={execution}")?;
            return Err(invalid("PLUGIN_EXITED · 按开发选项中断了本次模拟子进程"));
        }
        let outcome = loop {
            let reply = match receive(deadline)? {
                Message::Diagnostic {
                    level,
                    code,
                    execution_id,
                } if features.iter().any(|f| f == "diagnostics.events")
                    && matches!(level.as_str(), "info" | "warn" | "error")
                    && error_code(&code)
                    && execution_id.as_deref().is_none_or(|id| id == execution) =>
                {
                    writeln!(
                        log,
                        "event=plugin_diagnostic level={level} code={code} execution_id={execution}"
                    )?;
                    continue;
                }
                Message::Result {
                    execution_id: id,
                    output,
                } if id == execution => {
                    def.output
                        .validate(&output)
                        .map_err(|e| invalid(format!("OUTPUT_INVALID · {e}")))?;
                    break Ok(output);
                }
                Message::BeginInteraction { execution_id }
                    if execution_id == execution
                        && features.iter().any(|f| f == "desktop.interaction") =>
                {
                    // The headless simulator has no originating desktop or user authorization.
                    Message::InteractionReady {
                        execution_id,
                        error: Some("INTERACTION_UNAVAILABLE".into()),
                    }
                }
                Message::ForegroundChordRequest { execution_id }
                    if execution_id == execution && manifest.foreground_chord(action).is_some() =>
                {
                    Message::ForegroundChordResult {
                        execution_id,
                        status: "cancelled".into(),
                        step: "NO_DESKTOP".into(),
                        system_code: None,
                    }
                }
                Message::ForegroundTopmostRequest { execution_id }
                    if execution_id == execution && manifest.foreground_topmost(action) =>
                {
                    Message::ForegroundTopmostResult {
                        execution_id,
                        status: "cancelled".into(),
                        step: "NO_DESKTOP".into(),
                        system_code: None,
                    }
                }
                Message::Cancelled { execution_id }
                    if execution_id == execution
                        && (manifest.foreground_chord(action).is_some()
                            || manifest.foreground_topmost(action)) =>
                {
                    break Err(invalid("ACTION_CANCELLED · 模拟器没有本次触发的前台窗口"));
                }
                Message::ClipboardPasteRequest { execution_id, .. }
                    if execution_id == execution && manifest.permits_clipboard_paste(def) =>
                {
                    Message::ClipboardPasteResult {
                        execution_id,
                        status: "targetUnavailable".into(),
                        system_code: None,
                    }
                }
                Message::BackgroundState { enabled: false }
                    if features.iter().any(|f| f == "runtime.control") =>
                {
                    continue;
                }
                Message::OpenBackgroundSettings { execution_id }
                    if execution_id == execution
                        && features.iter().any(|f| f == "runtime.backgroundSettings") =>
                {
                    writeln!(
                        log,
                        "event=background_settings_unavailable execution_id={execution}"
                    )?;
                    continue;
                }
                Message::Cancelled { execution_id }
                    if execution_id == execution && manifest.permits_clipboard_paste(def) =>
                {
                    break Err(invalid("ACTION_CANCELLED · 已收起剪贴板历史"));
                }
                Message::QueryCapability {
                    request_id,
                    capability_id,
                } if !request_id.is_empty()
                    && request_id.len() <= 128
                    && features.iter().any(|f| f == "capability.query")
                    && manifest
                        .requested_permissions
                        .iter()
                        .any(|p| p == "capability.query")
                    && manifest
                        .dependencies
                        .iter()
                        .any(|d| d.kind == "capability" && d.target_id == capability_id) =>
                {
                    writeln!(log, "event=capability_query execution_id={execution}")?;
                    Message::CapabilityProviders {
                        request_id,
                        providers: Vec::new(),
                    }
                }
                Message::PublicInvoke {
                    request_id, parent, ..
                } if parent == execution
                    && features.iter().any(|f| f == "publicAction.invoke")
                    && (1..=128).contains(&request_id.len())
                    && request_id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') =>
                {
                    // Host checks caller permission before looking up the target. No other
                    // plugins are loaded here, so there is never a child execution.
                    let code = if manifest
                        .requested_permissions
                        .iter()
                        .any(|p| p == "publicAction.invoke")
                    {
                        "ACTION_UNAVAILABLE"
                    } else {
                        "PERMISSION_DENIED"
                    };
                    writeln!(
                        log,
                        "event=public_action_rejected execution_id={execution} code={code}"
                    )?;
                    Message::PublicResult {
                        request_id,
                        parent,
                        child: None,
                        output: None,
                        error: Some(code.into()),
                    }
                }
                Message::AiChatStart {
                    request_id,
                    parent: Some(parent),
                    ..
                } if parent == execution && features.iter().any(|f| f == "ai.chat") => {
                    writeln!(log, "event=ai_unconfigured execution_id={execution}")?;
                    Message::AiChatResult {
                        request_id,
                        child: None,
                        output: None,
                        error: Some("AI_NOT_CONFIGURED".into()),
                    }
                }
                Message::ReadSecret { request_id, key }
                    if !request_id.is_empty()
                        && request_id.len() <= 128
                        && features.iter().any(|f| f == "settings.secret.read")
                        && manifest
                            .requested_permissions
                            .iter()
                            .any(|p| p == "settings.secret.read")
                        && manifest
                            .settings
                            .iter()
                            .any(|s| s.key == key && s.schema.has_sensitive_fields()) =>
                {
                    writeln!(log, "event=secret_query execution_id={execution}")?;
                    Message::SecretRead {
                        request_id,
                        value: None,
                    }
                }
                other => break Err(remote_error(other, &manifest, &execution)),
            };
            write_frame(&mut pipe.until(deadline, &stopping), &send(reply))?;
        };
        stop_child(&mut child.0)?;
        outcome
    })();
    match result {
        Ok(value) => {
            writeln!(log, "event=succeeded execution_id={execution}")?;
            println!("{}", serde_json::to_string(&value)?);
            Ok(())
        }
        Err(e) => {
            // Never write plugin-provided messages or input/output values into the diagnostics file.
            let text = e.to_string();
            let first = text.split_whitespace().next().unwrap_or_default();
            let code = if error_code(first) {
                first
            } else {
                "SIMULATION_FAILED"
            };
            writeln!(
                log,
                "event=failed execution_id={execution} code={code} kind={:?}",
                e.kind()
            )?;
            Err(e)
        }
    }
}
fn validate_registration(
    m: &Manifest,
    offered: &[&str],
    reply: Message,
) -> io::Result<Vec<String>> {
    let Message::Register {
        version,
        actions,
        features,
    } = reply
    else {
        return Err(invalid("REGISTRY_INVALID · 缺少注册"));
    };
    let mut seen = std::collections::BTreeSet::new();
    if version != m.version
        || actions != m.actions
        || !m.required_features.iter().all(|f| features.contains(f))
        || features.iter().any(|f| {
            !seen.insert(f)
                || !offered.contains(&f.as_str())
                || !(m.required_features.contains(f) || m.optional_features.contains(f))
        })
    {
        return Err(invalid("REGISTRY_INVALID · 运行时注册与所选清单不符"));
    }
    Ok(features)
}
fn error_code(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}
fn remote_error(reply: Message, m: &Manifest, execution: &str) -> io::Error {
    match reply {
        Message::Error {
            execution_id,
            namespace,
            code,
            ..
        } if execution_id == execution
            && namespace == format!("plugin:{}", m.plugin_id)
            && error_code(&code) =>
        {
            invalid(format!("{code} · 插件拒绝此开发调用"))
        }
        _ => invalid("PROTOCOL_INVALID · 应答与当前执行或时序不符"),
    }
}
