use super::*;
use crate::{
    model::RunMode,
    runner::{self, RunError, RunResult},
};
use std::time::Instant;

pub(super) struct Job {
    pub cancel: Arc<AtomicBool>,
    script_id: String,
    mode: RunMode,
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
        for (id, job) in &self.jobs {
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
        if self.jobs.values().any(|job| job.script_id == script_id) {
            return self.fail(id, "SCRIPT_ALREADY_RUNNING", None, "这条脚本正在运行。");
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
                mode,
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
                    let summary = match job.mode {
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
