use super::*;
use crate::{
    model::{RunMode, Source},
    runner::{self, RunError, RunResult},
};
use std::time::Instant;

pub(super) struct Job {
    pub cancel: Arc<AtomicBool>,
    script_id: String,
    process_mode: Option<RunMode>,
    start: Instant,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

pub(super) struct Completed {
    id: String,
    outcome: Result<RunResult, RunError>,
}

pub(super) struct Preview {
    pub script_id: String,
    id: String,
    summary: String,
    stdout: String,
    stderr: String,
}

impl Preview {
    fn event(&self) -> Event {
        Event::Run {
            id: self.script_id.clone(),
            execution: self.id.clone(),
            active: false,
            summary: self.summary.clone(),
            stdout: self.stdout.clone(),
            stderr: self.stderr.clone(),
        }
    }
}

impl Session<'_> {
    pub(super) fn show_results(&self) -> io::Result<()> {
        for item in &self.previews {
            self.ui(item.event())?;
        }
        // Foreground input is submitted immediately. Only process jobs have a local stop handle.
        for (id, job) in self
            .jobs
            .iter()
            .filter(|(_, job)| job.process_mode.is_some())
        {
            self.ui(Event::Run {
                id: job.script_id.clone(),
                execution: id.clone(),
                active: true,
                summary: "正在运行".into(),
                stdout: String::new(),
                stderr: String::new(),
            })?;
        }
        Ok(())
    }

    pub(super) fn start_job(&mut self, id: String, parameters: Value) -> io::Result<()> {
        let (Some(script_id), Some(revision)) = (
            parameters["scriptId"].as_str(),
            parameters["revision"].as_u64(),
        ) else {
            return self.fail(
                id,
                "SCRIPT_TARGET_REQUIRED",
                None,
                "请在命令面板选择已经保存的脚本。",
            );
        };
        let store = match &self.store {
            Ok(s) => s,
            Err(e) => {
                return self.fail(
                    id,
                    "OPEN_SCRIPT_LIBRARY",
                    e.raw_os_error(),
                    "脚本库无法读取。",
                );
            }
        };
        let script = match store.for_execution(script_id, revision) {
            Ok(Some(script)) => script,
            Ok(None) => {
                self.sync_catalog(Pending::Refresh)?;
                return self.fail(
                    id,
                    "SCRIPT_VERSION_MISSING",
                    None,
                    "脚本已修改或删除，请重新选择。",
                );
            }
            Err(reason) => {
                return self.fail(id, "SCRIPT_CONFIGURATION_REQUIRED", None, &reason);
            }
        };
        // Host authorizes the keys from the named configuration. The local revision
        // must describe exactly that same action before we request any foreground input.
        let expected = script.chord.map(|chord| Value::String(chord.to_string()));
        if parameters.get("chord") != expected.as_ref() {
            self.sync_catalog(Pending::Refresh)?;
            return self.fail(
                id,
                "SCRIPT_TARGET_CHANGED",
                None,
                "动作的按键配置已变化，请重新选择。",
            );
        }
        if self.jobs.values().any(|job| job.script_id == script_id) {
            return self.fail(id, "SCRIPT_ALREADY_RUNNING", None, "这条脚本正在运行。");
        }
        if script.source == Source::Shortcut {
            if !self.wire.manifest.supports_script_chords()
                || ![
                    lesportal_protocol::SCRIPT_CHORD,
                    lesportal_protocol::FOREGROUND_CHORD,
                ]
                .iter()
                .all(|needed| self.wire.features.iter().any(|f| f == *needed))
            {
                return self.fail(
                    id,
                    "CHORD_NOT_DECLARED",
                    None,
                    "当前主程序未启用发送按键功能。",
                );
            }
            self.jobs.insert(
                id.clone(),
                Job {
                    cancel: Arc::new(AtomicBool::new(false)),
                    script_id: script_id.to_owned(),
                    process_mode: None,
                    start: Instant::now(),
                },
            );
            self.wire
                .send(Message::ForegroundChordRequest { execution_id: id })?;
            return Ok(());
        }
        // Pin this revision before the worker can race with an update or deletion.
        let leases = match runner::AssetLeases::acquire(&store.execution_assets(script_id)) {
            Ok(leases) => leases,
            Err(error) => {
                return self.fail(
                    id,
                    "PIN_SCRIPT_FILES",
                    error.raw_os_error(),
                    "无法打开本次运行使用的脚本副本，请检查文件是否可访问。",
                );
            }
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let mode = script.mode;
        let worker_cancel = cancel.clone();
        let done = self.done.clone();
        let temp = self.temp.clone();
        let worker_id = id.clone();
        let worker = std::thread::Builder::new()
            .name("script-action".into())
            .spawn(move || {
                let outcome = runner::run(&script, &temp, &worker_cancel, leases);
                let _ = done.send(Completed {
                    id: worker_id,
                    outcome,
                });
            });
        if let Err(e) = worker {
            return self.fail(
                id,
                "CREATE_SCRIPT_WORKER",
                e.raw_os_error(),
                "无法启动脚本工作线程。",
            );
        }
        self.jobs.insert(
            id.clone(),
            Job {
                cancel,
                script_id: script_id.into(),
                process_mode: Some(mode),
                start: Instant::now(),
            },
        );
        if self.window.is_some() || self.embedded.is_some() {
            self.ui(Event::Run {
                id: script_id.into(),
                execution: id,
                active: true,
                summary: "正在运行".into(),
                stdout: String::new(),
                stderr: String::new(),
            })?;
        }
        Ok(())
    }

    pub(super) fn finish_job(&mut self, completed: Completed) -> io::Result<()> {
        let id = completed.id;
        let Some(mode) = self.jobs.get(&id).and_then(|job| job.process_mode) else {
            return Ok(());
        };
        let Some(job) = self.jobs.remove(&id) else {
            return Ok(());
        };
        let elapsed = job.start.elapsed().as_millis() as u64;
        let mut preview = Preview {
            script_id: job.script_id.clone(),
            id: id.clone(),
            summary: String::new(),
            stdout: String::new(),
            stderr: String::new(),
        };
        match completed.outcome {
            Err(err) if err.cancelled => {
                diagnostics::record(
                    Some(&id),
                    "SCRIPT_CANCELLED",
                    err.system_code,
                    None,
                    Some(elapsed),
                );
                preview.summary = "已取消".into();
                self.cancel(id)?;
            }
            Err(err) => {
                let reason = match err.step.as_str() {
                    "TARGET_FILE" => "无法访问动作引用的文件，请检查文件是否移动。",
                    "WORKING_DIRECTORY" | "HOME_DIRECTORY" => "无法使用工作目录，请检查目录设置。",
                    "INTERPRETER_MISSING" => "找不到解释器，请检查运行环境或重新定位程序。",
                    "REQUEST_ELEVATION" => "Windows 未能授予本次运行所需的权限。",
                    "START_PROCESS" => "Windows 未能启动目标程序，请检查文件和权限。",
                    "CMD_ENCODING" => "当前批处理代码页无法表示脚本中的部分字符。",
                    "INVALID_SCRIPT" => "动作设置无效，请重新编辑此次动作。",
                    _ => "执行失败，请在脚本管理窗口查看本次结果。",
                };
                // Raw OS detail belongs to the transient preview. Host history may retain
                // error descriptions, so send only the operation and the numeric OS code.
                preview.summary = format!("{reason} {}", err.message);
                let host_message = match err.system_code {
                    Some(code) => format!("{reason}（系统错误 {code}）"),
                    None => reason.to_owned(),
                };
                self.fail(id, &err.step, err.system_code, &host_message)?;
            }
            Ok(result) => {
                preview.stdout = result.stdout;
                preview.stderr = result.stderr;
                let code = result.exit_code;
                if let Some(failed) = code.filter(|code| *code != 0) {
                    preview.summary = format!("脚本返回退出码 {failed}");
                    diagnostics::record(Some(&id), "SCRIPT_EXIT", None, code, Some(elapsed));
                    self.fail(id, "SCRIPT_NONZERO_EXIT", None, &preview.summary)?;
                } else {
                    let summary = match mode {
                        RunMode::Launch => "已启动应用",
                        RunMode::Terminal => "已打开终端",
                        RunMode::Silent => "脚本执行完成",
                    };
                    preview.summary = match code {
                        Some(value) => format!("{summary} · 退出码 {value} · {elapsed} 毫秒"),
                        None => summary.into(),
                    };
                    let mut output = json!({"outcome":summary});
                    if let Some(code) = code {
                        output["exitCode"] = code.into();
                    }
                    diagnostics::record(Some(&id), "SCRIPT_COMPLETED", None, code, Some(elapsed));
                    self.result(id, output)?;
                }
                if result.truncated {
                    preview.summary.push_str(" · 输出已截断");
                }
            }
        }
        self.publish_preview(preview)
    }

    pub(super) fn finish_shortcut(
        &mut self,
        id: String,
        status: &str,
        step: &str,
        system: Option<u32>,
    ) -> io::Result<()> {
        // Late or repeated receipts cannot complete another job or submit input again.
        if !self
            .jobs
            .get(&id)
            .is_some_and(|job| job.process_mode.is_none())
        {
            return Ok(());
        }
        let job = self.jobs.remove(&id).expect("checked pending shortcut");
        let elapsed = job.start.elapsed().as_millis() as u64;
        let valid_step = !step.is_empty()
            && step.len() <= 54
            && step
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
        let status = match status {
            "sent" if step == "SEND_INPUT" && system.is_none() => status,
            "inputRejected" | "cancelled" if valid_step => status,
            _ => "invalid",
        };
        let code = if status != "invalid" {
            format!("CHORD_{step}")
        } else {
            "CHORD_RECEIPT_INVALID".to_owned()
        };
        let system = system.map(|c| c as i32);
        let message = match (status, step) {
            ("sent", _) => "按键已发送",
            ("cancelled", "NO_TRIGGER_TARGET") => {
                "已取消。请先切到目标应用，再通过命令面板、轮盘或快捷键触发。"
            }
            ("cancelled", "PIN_EXTERNAL_WINDOW") => {
                "已取消。请先把目标应用切到前台，再触发这个动作。"
            }
            ("cancelled", "OUTPUT_HOTKEY_REGISTERED") => {
                "已取消。要发送的按键已绑定为 LesPortal 全局快捷键。请更改发送的按键，或解除对应的全局快捷键绑定。"
            }
            ("cancelled", "SCRIPT_VERSION_CHANGED") => "动作已修改或删除，请从入口重新选择。",
            ("cancelled", "PERMISSION") => "按键权限已变化，请检查插件的调用权限。",
            ("cancelled", "WAIT_FOR_KEY_RELEASE") => "已取消。请松开触发键和修饰键后重试。",
            ("cancelled", "EXECUTION_STOPPED" | "EXECUTION_INACTIVE") => "本次发送已取消。",
            ("cancelled", _) => "已取消。请确认目标窗口仍在前台后重试。",
            ("inputRejected", _) => "Windows 未确认完整发送按键，请检查目标应用和本地诊断。",
            _ => "主程序返回了无效的按键回执，请查看本地诊断。",
        };
        let summary = match system {
            Some(value) => format!("{message}（系统错误 {value}）"),
            None => message.to_owned(),
        };
        match status {
            "sent" => {
                diagnostics::record(Some(&id), &code, system, None, Some(elapsed));
                self.result(id.clone(), json!({"outcome":message}))?;
            }
            "cancelled" => {
                diagnostics::record(Some(&id), &code, system, None, Some(elapsed));
                self.cancel(id.clone())?;
            }
            _ => self.fail(id.clone(), &code, system, &summary)?,
        }
        self.publish_preview(Preview {
            script_id: job.script_id.clone(),
            id,
            summary,
            stdout: String::new(),
            stderr: String::new(),
        })
    }

    fn publish_preview(&mut self, preview: Preview) -> io::Result<()> {
        if self.window.is_some() || self.embedded.is_some() {
            self.ui(preview.event())?;
        }
        // Keep only the most recent bounded output per script, exclusively in process memory.
        self.previews.retain(|p| p.script_id != preview.script_id);
        self.previews.push_back(preview);
        if self.previews.len() > 16 {
            self.previews.pop_front();
        }
        Ok(())
    }
}
