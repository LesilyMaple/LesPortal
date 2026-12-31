use async_channel::Sender;
use lesportal_protocol::{
    FOREGROUND_HANDOFF, Frame, Manifest, Message,
    pipe::{client_has_data, connect_client},
    read_frame, write_frame,
};
use std::{
    collections::VecDeque,
    env,
    io::{self, Error},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};
#[derive(Clone)]
pub struct Ticket {
    pub id: String,
    pub phase: u8,
    pub foreground_handoff: bool,
    pub cancelled: Arc<AtomicBool>,
    pub commit_gate: Arc<Mutex<()>>,
    recognition: Arc<Mutex<Weak<AtomicBool>>>,
    pub events: mpsc::Sender<Event>,
}
pub enum Event {
    Release(String),
    ForegroundReady(String, u64),
    ForegroundAttempted(String, Result<(), Option<u32>>),
    Diagnostic {
        id: String,
        level: &'static str,
        code: &'static str,
        cause: Option<String>,
    },
    Finished(
        String,
        Result<Option<(&'static str, u32, u32)>, String>,
        bool,
    ),
}
impl Ticket {
    fn presenting(&self, id: &str) -> bool {
        self.id == id && self.foreground_handoff && !self.cancelled.load(Ordering::Acquire)
    }

    pub fn diagnostic(&self, level: &'static str, code: &'static str) {
        self.record(level, code, None);
    }

    pub fn error(&self, code: &'static str, reason: &str) {
        self.record("error", code, system_detail(reason));
    }

    fn record(&self, level: &'static str, code: &'static str, cause: Option<String>) {
        crate::diagnostics::stage(&self.id, code);
        let _ = self.events.send(Event::Diagnostic {
            id: self.id.clone(),
            level,
            code,
            cause,
        });
    }

    // A new selection can supersede one recognition without cancelling the
    // screenshot. Host cancellation still has to reach the current worker.
    pub fn recognition_cancel_flag(&self) -> Arc<AtomicBool> {
        let mut slot = self.recognition.lock().unwrap_or_else(|p| p.into_inner());
        let flag = Arc::new(AtomicBool::new(self.cancelled.load(Ordering::Acquire)));
        *slot = Arc::downgrade(&flag);
        flag
    }

    pub fn cancel(&self) {
        let _guard = self.commit_gate.lock().unwrap_or_else(|p| p.into_inner());
        self.cancelled.store(true, Ordering::Release);
        if let Some(flag) = self
            .recognition
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .upgrade()
        {
            flag.store(true, Ordering::Release);
        }
    }
    pub fn commit_if_active<T>(
        &self,
        action: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        let _guard = self.commit_gate.lock().unwrap_or_else(|p| p.into_inner());
        if self.cancelled.load(Ordering::Acquire) {
            return Err("截图任务已取消".into());
        }
        action()
    }
    pub fn release(&self) {
        let _ = self.events.send(Event::Release(self.id.clone()));
    }
    pub fn done(&self, r: Result<Option<(&'static str, u32, u32)>, String>) {
        let _ = self.events.send(Event::Finished(self.id.clone(), r, false));
    }
    pub fn dismiss_recording_error(&self, stage: &'static str) {
        let _ = self.events.send(Event::Finished(
            self.id.clone(),
            Err(stage.to_owned()),
            true,
        ));
    }
}
pub enum Ui {
    Start(Ticket),
    Cancel(String),
    Present(String, u64),
    ForegroundConfirmed(String),
    ForegroundFailed(String, &'static str),
}
// Existing UI errors are localized strings. Only the numeric system/tool
// code is safe to include in a Host diagnostic alongside the operation.
fn system_detail(reason: &str) -> Option<String> {
    for (marker, category) in [
        ("CommDlgExtendedError 0x", "COMMDLG"),
        ("HRESULT 0x", "HRESULT"),
    ] {
        if let Some((_, tail)) = reason.split_once(marker) {
            let number = tail.split(|c: char| !c.is_ascii_hexdigit()).next()?;
            if let Ok(code) = u32::from_str_radix(number, 16) {
                return Some(format!("{category}_{code:08X}"));
            }
        }
    }
    if let Some(code) = reason
        .strip_prefix("绘制标注失败（GDI+ ")
        .and_then(|s| s.strip_suffix('）'))
        .and_then(|s| s.parse::<u32>().ok())
    {
        return Some(format!("GDIPLUS_{code:08X}"));
    }
    if let Some((_, tail)) = reason.rsplit_once("(os error ")
        && let Some((number, _)) = tail.split_once(')')
        && let Ok(code) = number.parse::<i32>()
    {
        return Some(format!("WIN32_{:08X}", code as u32));
    }
    if let Some((_, tail)) = reason.split_once("媒体工具退出 ")
        && let Some(code) = tail
            .split_whitespace()
            .next()
            .and_then(|v| v.parse::<u32>().ok())
    {
        return Some(format!("MEDIA_EXIT_{code:08X}"));
    }
    None
}

#[cfg(test)]
#[test]
fn diagnostics_extract_only_numeric_causes() {
    for (message, expected) in [
        (
            "选择文件失败 (CommDlgExtendedError 0x3003)",
            Some("COMMDLG_00003003"),
        ),
        ("初始化失败 · HRESULT 0x80070005", Some("HRESULT_80070005")),
        ("写入失败 (os error 32)", Some("WIN32_00000020")),
        (
            "媒体工具退出 17 · private path",
            Some("MEDIA_EXIT_00000011"),
        ),
        ("绘制标注失败（GDI+ 3）", Some("GDIPLUS_00000003")),
        ("绘制标注失败（GDI+ private）", None),
        ("some private path or user text", None),
        ("写入失败 (os error private)", None),
    ] {
        assert_eq!(system_detail(message).as_deref(), expected);
    }
}
// Only stable, content-free diagnostics may leave the plugin process.
fn report(reason: &str) -> (&'static str, &'static str) {
    match reason.split_once(" · ").map_or(reason, |(step, _)| step) {
        "FOREGROUND_DENIED" => (
            "FOREGROUND_DENIED",
            "Windows 未允许截图取得前台，请重新呼出",
        ),
        "FOREGROUND_TIMEOUT" => ("FOREGROUND_TIMEOUT", "等待截图窗口激活超时，请重新呼出"),
        "FOREGROUND_UNAVAILABLE" => ("FOREGROUND_UNAVAILABLE", "截图窗口无法取得前台，请重新呼出"),
        "FOREGROUND_NO_DESKTOP" => ("FOREGROUND_NO_DESKTOP", "当前没有可交互的桌面"),
        "INTERACTION_BUSY" => ("INTERACTION_BUSY", "另一项桌面交互尚未结束"),
        "INTERACTION_DENIED" => ("INTERACTION_DENIED", "当前执行没有屏幕采集授权"),
        "INTERACTION_NOT_READY" => ("INTERACTION_NOT_READY", "截图入口未能及时退场，请重试"),
        "INTERACTION_CLOSED" => ("INTERACTION_CLOSED", "交互会话已关闭"),
        "INTERACTION_UNAVAILABLE" => ("INTERACTION_UNAVAILABLE", "当前桌面不支持截图交互"),
        "没有可用显示器" => ("DISPLAY_UNAVAILABLE", "没有可用显示器"),
        "无法读取当前桌面" | "无法截取该桌面区域" => {
            ("CAPTURE_FAILED", "无法截取桌面，请重试")
        }
        "无法创建图像设备" => ("CAPTURE_DC_FAILED", "截图失败，请重试"),
        "无法分配图像" => ("CAPTURE_BITMAP_FAILED", "无法创建截图，请重试"),
        "LONG_FIRST_FRAME_FAILED" => ("LONG_FIRST_FRAME_FAILED", "未能读取长截图的第一帧"),
        "LONG_CAPTURE_FAILED" => ("LONG_CAPTURE_FAILED", "长截图采集失败，请重新框选"),
        "LONG_PREVIEW_FAILED" => ("LONG_PREVIEW_FAILED", "未能打开长截图预览，请重试"),
        "录屏准备失败" => ("RECORDING_START_FAILED", "无法开始录屏，请重试"),
        "录屏采集失败" => ("RECORDING_CAPTURE_FAILED", "录屏采集失败，会话文件已保留"),
        "录屏预览失败" => (
            "RECORDING_PREVIEW_FAILED",
            "录屏 MP4 已保留，未能打开预览窗口",
        ),
        "录屏收尾失败" => (
            "RECORDING_FINALIZE_FAILED",
            "录屏未能生成预览，会话文件已保留",
        ),
        "本机无法从画面排除控制条，请缩小选区以留出控制空间" => (
            "CONTROL_SPACE_REQUIRED",
            "本机无法从画面排除控制条，请缩小选区以留出控制空间",
        ),
        "选区过小，请扩大选区后重试" => {
            ("SELECTION_TOO_SMALL", "选区过小，请扩大选区后重试")
        }
        "选区未覆盖可用显示器" => ("SELECTION_OFFSCREEN", "选区未覆盖可用显示器"),
        "无法在指定显示器上定位截图窗口" => {
            ("WINDOW_POSITION_FAILED", "无法在指定显示器上定位截图窗口")
        }
        "无法建立置顶窗口" => ("WINDOW_UNAVAILABLE", "无法建立截图窗口"),
        _ => ("CAPTURE_FAILED", "截图会话未能完成，请重新发起"),
    }
}
pub fn run(gui: Sender<Ui>) -> io::Result<()> {
    let plugin = "org.lesportal.screenshot";
    let manifest_path = env::current_exe()?
        .parent()
        .ok_or_else(|| Error::other("缺少插件目录"))?
        .join("manifest.json");
    let manifest = Manifest::parse(&std::fs::read(manifest_path)?)?;
    let supported_patch = env!("CARGO_PKG_VERSION_PATCH")
        .parse::<u64>()
        .map_err(Error::other)?;
    // The development packager builds the complete edition and stamps its exact
    // version into the binary. Production editions retain their phase/patch check.
    let edition = if option_env!("LESPORTAL_DEV_PLUGIN_VERSION") == Some(manifest.version.as_str())
    {
        env!("CARGO_PKG_VERSION")
    } else {
        &manifest.version
    };
    let (series, _) = edition
        .rsplit_once('.')
        .filter(|(_, patch)| patch.parse::<u64>().is_ok_and(|p| p <= supported_patch))
        .ok_or_else(|| Error::other("截图包补丁版本不匹配"))?;
    let phase = match series {
        "0.1" => 1,
        "0.2" => 2,
        "0.3" => 3,
        "0.4" => 4,
        _ => return Err(Error::other("截图包版本不匹配")),
    };
    if manifest.plugin_id != plugin {
        return Err(Error::other("插件身份不匹配"));
    }
    let var = |k| env::var(k).map_err(Error::other);
    let runtime = var("LESPORTAL_RUNTIME_ID")?;
    let generation = var("LESPORTAL_GENERATION")?.parse().map_err(Error::other)?;
    let mut pipe = connect_client(
        &var("LESPORTAL_PIPE_NAME")?,
        var("LESPORTAL_HOST_PID")?.parse().map_err(Error::other)?,
    )?;
    let receive = |p: &mut std::fs::File| -> io::Result<Message> {
        let f = read_frame(p)?;
        f.validate_session(plugin, &runtime, generation)?;
        Ok(f.message)
    };
    let send =
        |p: &mut std::fs::File, m| write_frame(p, &Frame::new(plugin, &runtime, generation, m));
    let Message::Hello { host_api, features } = receive(&mut pipe)? else {
        return Err(Error::other("缺少握手"));
    };
    if !manifest.accepts_host_api(&host_api)?
        || manifest
            .required_features
            .iter()
            .any(|f| !features.contains(f))
    {
        return Err(Error::other("Host 版本不兼容"));
    }
    let mut registered = manifest.required_features.clone();
    let diagnostics = features.iter().any(|s| s == "diagnostics.events")
        && manifest
            .optional_features
            .iter()
            .any(|s| s == "diagnostics.events");
    if diagnostics {
        registered.push("diagnostics.events".into());
    }
    let foreground = features.iter().any(|s| s == FOREGROUND_HANDOFF)
        && manifest.foreground_window("screenshot.region").is_some();
    if foreground {
        registered.push(FOREGROUND_HANDOFF.into());
    }
    send(
        &mut pipe,
        Message::Register {
            version: manifest.version.clone(),
            actions: manifest.actions.clone(),
            features: registered,
        },
    )?;
    let (events, updates) = mpsc::channel();
    let mut live: Option<Ticket> = None;
    let mut reported_error = None;
    let log =
        |pipe: &mut std::fs::File, id: &str, level: &str, code: &str, cause: Option<String>| {
            for category in std::iter::once(code).chain(cause.as_deref()) {
                send(
                    pipe,
                    Message::Diagnostic {
                        level: level.into(),
                        code: category.into(),
                        execution_id: Some(id.into()),
                    },
                )?;
            }
            Ok::<(), io::Error>(())
        };
    let ui_diagnostics = diagnostics
        && matches!(
            env::var("LESPORTAL_START_MODE").as_deref(),
            Ok("normal" | "upgrade-standby")
        );
    // Result windows can keep rendering after their capture ticket is retired.
    let mut ui_started = false;
    let mut opened = false;
    let mut foreground_settled = false;
    let mut completed = VecDeque::new();
    loop {
        while let Ok(e) = updates.try_recv() {
            match e {
                Event::ForegroundReady(id, hwnd)
                    if !foreground_settled && live.as_ref().is_some_and(|t| t.presenting(&id)) =>
                {
                    send(
                        &mut pipe,
                        Message::ForegroundReady {
                            execution_id: id,
                            window_id: "capture".into(),
                            hwnd,
                        },
                    )?;
                }
                Event::ForegroundAttempted(id, result)
                    if !foreground_settled && live.as_ref().is_some_and(|t| t.presenting(&id)) =>
                {
                    send(
                        &mut pipe,
                        Message::ForegroundAttempted {
                            execution_id: id,
                            activated: result.is_ok(),
                            system_code: result.err().flatten(),
                        },
                    )?;
                }
                Event::Diagnostic {
                    id,
                    level,
                    code,
                    cause,
                } if diagnostics => {
                    // Result windows retain their host-issued ticket after the capture completes.
                    log(&mut pipe, &id, level, code, cause)?;
                    if level == "error" && live.as_ref().is_some_and(|ticket| ticket.id == id) {
                        reported_error = Some(code);
                    }
                }
                Event::Release(id) if live.as_ref().is_some_and(|t| t.id == id) => {
                    send(&mut pipe, Message::EndInteraction { execution_id: id })?
                }
                Event::Finished(id, output, acknowledged)
                    if live.as_ref().is_some_and(|t| t.id == id) =>
                {
                    let message = match output {
                        Ok(Some((outcome, width, height))) => Message::Result {
                            execution_id: id.clone(),
                            output: serde_json::json!({ "outcome":outcome,"width":width,"height":height }),
                        },
                        Ok(None) => Message::Cancelled {
                            execution_id: id.clone(),
                        },
                        Err(reason) => {
                            let (code, message) = report(&reason);
                            if diagnostics && reported_error != Some(code) {
                                log(&mut pipe, &id, "error", code, system_detail(&reason))?;
                            }
                            Message::Error {
                                execution_id: id.clone(),
                                namespace: format!("plugin:{plugin}"),
                                // This is still an ordinary plugin failure for older Hosts.
                                // Keep the original diagnostic and send no path or UI text.
                                code: if acknowledged {
                                    format!("{code}_ACK")
                                } else {
                                    code.into()
                                },
                                message: Some(message.into()),
                            }
                        }
                    };
                    send(&mut pipe, message)?;
                    crate::diagnostics::end();
                    live = None;
                    reported_error = None;
                    completed.push_back(id);
                    if completed.len() > 1024 {
                        completed.pop_front();
                    }
                }
                _ => {}
            }
        }
        if !client_has_data(&pipe)? {
            if ui_started && ui_diagnostics {
                while let Some(code) = lesportal_ui::design::take_ui_diagnostic() {
                    send(
                        &mut pipe,
                        Message::Diagnostic {
                            level: "warn".into(),
                            code,
                            execution_id: None,
                        },
                    )?;
                }
            }
            thread::sleep(Duration::from_millis(12));
            continue;
        }
        let message = receive(&mut pipe)?;
        let handoff = matches!(&message, Message::ForegroundInvoke { .. });
        match message {
            Message::Invoke {
                execution_id,
                action_id,
                parameters,
            }
            | Message::ForegroundInvoke {
                execution_id,
                action_id,
                parameters,
            } => {
                if handoff && !foreground {
                    return Err(Error::other("未协商窗口前台交接"));
                }
                if completed.contains(&execution_id)
                    || live.as_ref().is_some_and(|t| t.id == execution_id)
                {
                    continue;
                }
                if action_id != "screenshot.region"
                    || parameters.as_object().is_none_or(|o| !o.is_empty())
                    || live.is_some()
                {
                    send(
                        &mut pipe,
                        Message::Error {
                            execution_id,
                            namespace: format!("plugin:{plugin}"),
                            code: "CAPTURE_UNAVAILABLE".into(),
                            message: Some("当前无法开始新的框选".into()),
                        },
                    )?;
                    continue;
                }
                let ticket = Ticket {
                    id: execution_id.clone(),
                    phase,
                    foreground_handoff: handoff,
                    cancelled: Arc::new(AtomicBool::new(false)),
                    commit_gate: Default::default(),
                    recognition: Default::default(),
                    events: events.clone(),
                };
                crate::diagnostics::begin(&ticket.id);
                send(
                    &mut pipe,
                    Message::Accepted {
                        execution_id: execution_id.clone(),
                    },
                )?;
                live = Some(ticket);
                opened = false;
                foreground_settled = false;
                send(&mut pipe, Message::BeginInteraction { execution_id })?;
            }
            Message::ForegroundProceed {
                execution_id,
                expected_foreground,
            } if foreground => {
                if opened
                    && !foreground_settled
                    && live.as_ref().is_some_and(|t| t.presenting(&execution_id))
                {
                    gui.send_blocking(Ui::Present(execution_id, expected_foreground))
                        .map_err(Error::other)?;
                }
            }
            Message::ForegroundResult {
                execution_id,
                status,
                system_code,
            } if foreground => {
                let Some(t) = &live else { continue };
                if t.id != execution_id || !t.foreground_handoff || foreground_settled {
                    continue;
                }
                foreground_settled = true;
                if status == "activated" {
                    if opened && !t.cancelled.load(Ordering::Acquire) {
                        gui.send_blocking(Ui::ForegroundConfirmed(execution_id))
                            .map_err(Error::other)?;
                    }
                    continue;
                }
                t.cancel();
                let failure = match status.as_str() {
                    "cancelled" => None,
                    "denied" => Some("FOREGROUND_DENIED"),
                    "timeout" => Some("FOREGROUND_TIMEOUT"),
                    "noDesktop" => Some("FOREGROUND_NO_DESKTOP"),
                    _ => Some("FOREGROUND_UNAVAILABLE"),
                };
                if let Some(code) = failure {
                    t.record("error", code, system_code.map(|v| format!("WIN32_{v:08X}")));
                }
                if opened {
                    let event = match failure {
                        Some(code) => Ui::ForegroundFailed(execution_id, code),
                        None => Ui::Cancel(execution_id),
                    };
                    gui.send_blocking(event).map_err(Error::other)?;
                } else {
                    t.done(match failure {
                        Some(code) => Err(code.into()),
                        None => Ok(None),
                    });
                }
            }
            Message::InteractionReady {
                execution_id,
                error,
            } => {
                if let Some(t) = &live
                    && t.id == execution_id
                {
                    if t.cancelled.load(Ordering::Acquire) {
                        t.done(Ok(None));
                    } else if let Some(error) = error {
                        t.done(Err(error));
                    } else if !opened {
                        opened = true;
                        ui_started = true;
                        gui.send_blocking(Ui::Start(t.clone()))
                            .map_err(Error::other)?;
                    }
                }
            }
            Message::Cancel { execution_id } => {
                if let Some(t) = &live
                    && t.id == execution_id
                {
                    t.cancel();
                    if opened {
                        gui.send_blocking(Ui::Cancel(execution_id))
                            .map_err(Error::other)?;
                    } else {
                        t.done(Ok(None));
                    }
                }
            }
            Message::PrepareUpgrade {
                from_schema: 0,
                to_schema: 0,
            } => send(
                &mut pipe,
                Message::UpgradePrepared {
                    data_schema_version: 0,
                },
            )?,
            Message::ActivateUpgrade => {}
            Message::Ping { sequence } => send(&mut pipe, Message::Pong { sequence })?,
            Message::SetBackground { .. } => {
                send(&mut pipe, Message::BackgroundState { enabled: false })?
            }
            Message::Stop => {
                if let Some(t) = live {
                    t.cancel();
                }
                return Ok(());
            }
            _ => return Err(Error::other("收到不支持的会话消息")),
        }
    }
}
