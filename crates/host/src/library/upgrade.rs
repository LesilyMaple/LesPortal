use std::{path::PathBuf, thread};

use uuid::Uuid;

use super::{Library, LibraryState};
use crate::{
    catalog::{Catalog, ProcessIdentity, RuntimePackage, UpgradePreview},
    plugin_process::host_log,
    session::{ForceStopState, Session, SessionPhase, SessionSnapshot},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UpgradePhase {
    Inspecting,
    Preview,
    Authorizing,
    Draining,
    Preparing,
    Checking,
    Committing,
    RollingBack,
    Restoring,
    Completed,
    RolledBack,
    RecoveryFailed,
}

impl UpgradePhase {
    pub(crate) fn blocks(self) -> bool {
        !matches!(
            self,
            Self::Inspecting | Self::Preview | Self::Completed | Self::RolledBack
        )
    }
}

#[derive(Clone)]
pub(crate) struct UpgradeView {
    pub token: String,
    pub preview: Option<UpgradePreview>,
    pub phase: UpgradePhase,
    pub detail: String,
    force_attempt: u64,
    pub(super) debug_archive: Option<String>,
}

impl UpgradeView {
    pub(super) fn debug_preview(
        preview: UpgradePreview,
        digest: String,
        token: String,
        detail: String,
    ) -> Self {
        Self {
            token,
            preview: Some(preview),
            phase: UpgradePhase::Preview,
            detail,
            force_attempt: 0,
            debug_archive: Some(digest),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UpgradeForceTarget {
    pub plugin: String,
    pub token: String,
    pub runtime_id: String,
    pub generation: u64,
    pub pid: u32,
    pub active_executions: Vec<(String, String)>,
    revision: u64,
    force_attempt: u64,
}

impl LibraryState {
    pub(super) fn upgrade_blocks(&self, id: &str) -> bool {
        self.upgrades.get(id).is_some_and(|u| u.phase.blocks())
    }

    pub(crate) fn upgrade_force_target(&self, id: &str) -> Option<UpgradeForceTarget> {
        self.upgrade_target_for(id, self.sessions.get(id)?)
    }

    fn upgrade_target_for(
        &self,
        id: &str,
        snapshot: &SessionSnapshot,
    ) -> Option<UpgradeForceTarget> {
        let view = self.upgrades.get(id)?;
        if view.phase != UpgradePhase::Draining
            || matches!(snapshot.phase, SessionPhase::Exited { .. })
            || matches!(
                snapshot.force_stop,
                Some(ForceStopState::Requested | ForceStopState::Stopped | ForceStopState::Exited)
            )
        {
            return None;
        }
        Some(UpgradeForceTarget {
            plugin: id.to_owned(),
            token: view.token.clone(),
            runtime_id: snapshot.runtime_id.clone(),
            generation: snapshot.generation,
            pid: snapshot.process?.pid,
            active_executions: snapshot
                .executions
                .iter()
                .filter(|e| e.state.affected_by_force())
                .map(|e| (e.id.clone(), e.action_id.clone()))
                .collect(),
            revision: snapshot.revision,
            force_attempt: view.force_attempt,
        })
    }
}

// 每个后台作业只负责一个确定的存储步骤。只有管理线程发布注册、改变当前阶段。
enum JobOutput {
    Preview(UpgradePreview),
    Begun(String),
    ProbePackage(RuntimePackage),
    FormalPackage(RuntimePackage),
    Committed,
    RecoveryBusy,
    Recovered(bool),
    OriginalPackage(RuntimePackage),
}

enum StorageJob {
    Running(thread::JoinHandle<Result<JobOutput, String>>),
    SpawnFailed(String),
}

impl StorageJob {
    fn start(work: impl FnOnce() -> Result<JobOutput, String> + Send + 'static) -> Self {
        match thread::Builder::new()
            .name("plugin-upgrade-storage".into())
            .spawn(work)
        {
            Ok(job) => Self::Running(job),
            Err(error) => Self::SpawnFailed(error.to_string()),
        }
    }

    fn finished(&self) -> bool {
        match self {
            Self::Running(job) => job.is_finished(),
            Self::SpawnFailed(_) => true,
        }
    }

    fn finish(self) -> Result<JobOutput, String> {
        match self {
            Self::Running(job) => job.join().map_err(|_| "升级存储线程异常退出".to_owned())?,
            Self::SpawnFailed(reason) => Err(reason),
        }
    }
}

#[derive(Default)]
pub(super) struct UpgradeFlow {
    op: String,
    candidate_manifest: Option<lesportal_protocol::Manifest>,
    job: Option<StorageJob>,
    pub(super) candidate: Option<Session>,
    candidate_guard: Option<ProcessIdentity>,
    old_guard: Option<ProcessIdentity>,
    old_stop_sent: bool,
    probe_stop_sent: bool,
    formal: bool,
    cancel: bool,
    recovering: bool,
    restored: Option<bool>,
    restore_started: bool,
    was_cold: bool,
    metadata_loaded: bool,
    discard_preview: bool,
    reason: String,
    observing: bool,
}

impl UpgradeFlow {
    pub(super) fn observing(&self) -> bool {
        self.observing
    }

    pub(super) fn has_pending_storage(&self) -> bool {
        self.job.as_ref().is_some_and(|job| !job.finished())
    }

    fn submit(&mut self, work: impl FnOnce() -> Result<JobOutput, String> + Send + 'static) {
        self.job = Some(StorageJob::start(work));
        self.observing = true;
    }
}

impl Library {
    pub(super) fn invalidate_upgrade_preview(&mut self, id: &str) {
        let Some(view) = self.state.upgrades.get(id) else {
            return;
        };
        if view.phase == UpgradePhase::Inspecting {
            if let Some(flow) = self.upgrades.get_mut(id) {
                flow.discard_preview = true;
            }
        } else if !view.phase.blocks() {
            self.state.upgrades.remove(id);
            self.upgrades.remove(id);
        }
    }

    fn upgrade_view(
        &self,
        id: &str,
        token: &str,
        phase: UpgradePhase,
    ) -> Result<&UpgradeView, String> {
        self.state
            .upgrades
            .get(id)
            .filter(|v| v.phase == phase && v.token == token)
            .ok_or_else(|| "升级状态或候选已改变，请重新查看。".into())
    }

    fn phase(&mut self, id: &str, next: UpgradePhase, detail: impl Into<String>) {
        let view = self
            .state
            .upgrades
            .get_mut(id)
            .expect("active upgrade view");
        view.phase = next;
        view.detail = detail.into();
        host_log(format_args!(
            "event=plugin_upgrade_phase plugin_id={id:?} token={} phase={next:?}",
            view.token
        ));
    }

    pub(super) fn preview_upgrade(
        &mut self,
        catalog: &Catalog,
        id: String,
        source: PathBuf,
    ) -> Result<String, String> {
        if self.state.upgrade_blocks(&id)
            || self.state.pending_disables.contains(&id)
            || self.state.pending_uninstalls.contains_key(&id)
            || self.upgrades.get(&id).is_some_and(|f| f.job.is_some())
        {
            return Err("请等待此插件当前操作结束后再读取候选包。".into());
        }
        let pkg = self
            .state
            .packages
            .iter()
            .find(|p| p.manifest.plugin_id == id)
            .ok_or("请选择已安装的插件进行升级。")?;
        if pkg.pending_uninstall.is_some() {
            return Err("插件已有待完成的卸载，请先完成卸载。".into());
        }
        let mut flow = UpgradeFlow::default();
        let store = catalog.clone();
        let expected = id.clone();
        flow.submit(move || {
            store
                .preview_upgrade(Some(&expected), &source)
                .map(JobOutput::Preview)
        });
        self.state.upgrades.insert(
            id.clone(),
            UpgradeView {
                token: Uuid::new_v4().to_string(),
                preview: None,
                phase: UpgradePhase::Inspecting,
                detail: "正在读取本地候选包；旧版仍可使用。".into(),
                force_attempt: 0,
                debug_archive: None,
            },
        );
        self.state.imported = Some((self.state.completed, id.clone()));
        self.upgrades.insert(id, flow);
        Ok("正在离线核对候选包、来源和权限。".into())
    }

    pub(super) fn approve_upgrade(
        &mut self,
        catalog: &Catalog,
        id: String,
        token: &str,
    ) -> Result<String, String> {
        let preview = self
            .upgrade_view(&id, token, UpgradePhase::Preview)?
            .preview
            .clone()
            .ok_or("候选资料尚未就绪。")?;
        if self.state.upgrades.iter().any(|(key, v)| {
            key != &id && v.phase.blocks() && v.phase != UpgradePhase::RecoveryFailed
        }) {
            return Err("已有其他插件正在升级，请在其完成后确认。".into());
        }
        if self.state.pending_disables.contains(&id)
            || self.state.pending_uninstalls.contains_key(&id)
            || !self.state.packages.iter().any(|p| {
                p.manifest.plugin_id == id
                    && p.enabled == preview.was_enabled
                    && p.pending_uninstall.is_none()
                    && p.content_hash == preview.old_hash
            })
        {
            return Err("原安装、启用选择或卸载状态已改变，请重新读取候选包。".into());
        }
        let old = self.live.get(&id).and_then(|s| s.snapshot().process);
        if let Some(session) = self.live.get(&id) {
            session.require_graceful_exit();
        }
        let store = catalog.clone();
        let mut flow = UpgradeFlow {
            old_guard: old,
            was_cold: !self.live.contains_key(&id) && !self.start_on_enable(&id),
            ..Default::default()
        };
        let digest = self.state.upgrades[&id].debug_archive.clone();
        flow.submit(move || {
            store
                .begin_upgrade(&preview, old, digest.as_deref())
                .map(JobOutput::Begun)
        });
        self.upgrades.insert(id.clone(), flow);
        self.phase(
            &id,
            UpgradePhase::Authorizing,
            "已收到本次授权，正在重新校验候选并登记升级。",
        );
        Ok("正在保存此次候选包授权，已暂停该插件的新调用。".into())
    }

    pub(super) fn cancel_upgrade(
        &mut self,
        catalog: &Catalog,
        id: &str,
        token: &str,
    ) -> Result<String, String> {
        if let Ok(view) = self.upgrade_view(id, token, UpgradePhase::Preview) {
            if let Some(digest) = &view.debug_archive {
                catalog.finish_debug_archive(digest, Some(id), "cancelled", token)?;
            }
            self.state.upgrades.remove(id);
            self.upgrades.remove(id);
            return Ok("已取消候选预览，原安装继续使用。".into());
        }
        self.upgrade_view(id, token, UpgradePhase::Draining)?;
        if self.live.get(id).is_some_and(|s| {
            matches!(
                s.snapshot().force_stop,
                Some(ForceStopState::Requested | ForceStopState::Stopped | ForceStopState::Exited)
            )
        }) {
            return Err("已确认强制停止此进程，请等待退出与升级处理。".into());
        }
        let flow = self.upgrades.get_mut(id).ok_or("升级事务已结束。")?;
        flow.cancel = true;
        flow.reason = "已按用户选择取消升级。".into();
        self.phase(id, UpgradePhase::RollingBack, "已取消升级，正在恢复原版。");
        Ok("已接受取消升级。".into())
    }

    pub(super) fn force_upgrade(
        &mut self,
        catalog: &Catalog,
        target: UpgradeForceTarget,
    ) -> Result<String, String> {
        let id = &target.plugin;
        let stale = "原版进程、升级事务或在途执行已改变，请重新确认。";
        let session = self.live.get_mut(id).ok_or(stale)?;
        let snapshot = session.snapshot();
        if self.state.upgrade_target_for(id, &snapshot).as_ref() != Some(&target) {
            return Err(stale.into());
        }
        let flow = self.upgrades.get_mut(id).ok_or(stale)?;
        let process = snapshot.process.ok_or(stale)?;
        catalog
            .guard_upgrade_process(id, &flow.op, &process, false)
            .map_err(|e| format!("登记升级进程失败：{e}"))?;
        flow.old_guard = Some(process);
        session.request_upgrade_force_stop(target.revision, target.active_executions.iter().map(|(id, _)| id.clone()).collect(), || {
            host_log(format_args!(
                "event=upgrade_force_confirmed plugin_id={id:?} operation={} runtime_id={} generation={} plugin_pid={} active_executions={:?}",
                flow.op, target.runtime_id, target.generation, target.pid, target.active_executions
            ));
        })?;
        self.state
            .upgrades
            .get_mut(id)
            .expect("confirmed upgrade")
            .force_attempt = self.state.completed;
        let snapshot = session.snapshot();
        let result = match &snapshot.force_stop {
            Some(ForceStopState::Failed(reason)) => Err(format!(
                "强制停止旧版失败：{reason}。可继续等待或重新确认。"
            )),
            _ => Ok("已确认强制停止旧版，正在核实本次进程退出。".into()),
        };
        result
    }

    pub(super) fn retry_upgrade(
        &mut self,
        catalog: &Catalog,
        id: &str,
        token: &str,
    ) -> Result<String, String> {
        self.upgrade_view(id, token, UpgradePhase::RecoveryFailed)?;
        if self.state.upgrades.iter().any(|(key, view)| {
            key != id && view.phase.blocks() && view.phase != UpgradePhase::RecoveryFailed
        }) {
            return Err("其他插件正在升级，完成后可重试此恢复操作。".into());
        }
        let flow = self.upgrades.get_mut(id).ok_or("恢复事务不存在。")?;
        if flow.op.is_empty() {
            match catalog.pending_upgrades()?.remove(id) {
                Some(op) => {
                    flow.op = op;
                    flow.cancel = true;
                }
                None => {
                    flow.restored = Some(false);
                }
            }
        }
        flow.observing = true;
        flow.recovering = true;
        flow.restore_started = false;
        flow.old_stop_sent |= self.live.get(id).is_some_and(|session| {
            matches!(
                session.snapshot().phase,
                SessionPhase::Failed(_) | SessionPhase::Exited { .. }
            )
        });
        if flow.restored.is_some() {
            self.phase(
                id,
                UpgradePhase::Restoring,
                "正在重试恢复已登记的活动版本。",
            );
        } else {
            self.phase(
                id,
                UpgradePhase::RollingBack,
                "正在重新核实进程、恢复点及文件权限。",
            );
        }
        Ok("正在重试此插件的恢复。".into())
    }

    pub(super) fn resume_upgrades(&mut self, catalog: &Catalog) -> Result<(), String> {
        for (id, op) in catalog.pending_upgrades()? {
            self.state.upgrades.insert(
                id.clone(),
                UpgradeView {
                    token: op.clone(),
                    preview: None,
                    phase: UpgradePhase::RollingBack,
                    detail: "发现未完成的升级，正在核对已提交版本和恢复点。".into(),
                    force_attempt: 0,
                    debug_archive: None,
                },
            );
            self.upgrades.insert(
                id,
                UpgradeFlow {
                    op,
                    observing: true,
                    recovering: true,
                    reason: "Host 已重启，已复核中断的升级。".into(),
                    ..Default::default()
                },
            );
        }
        Ok(())
    }

    pub(super) fn advance_upgrades(&mut self, catalog: &Catalog) -> bool {
        let ids: Vec<_> = self
            .upgrades
            .iter()
            .filter(|(_, flow)| flow.observing)
            .map(|(id, _)| id.clone())
            .collect();
        let mut changed = false;
        for id in ids {
            let mut flow = self.upgrades.remove(&id).expect("scheduled upgrade");
            changed |= self.advance_upgrade(catalog, &id, &mut flow);
            self.upgrades.insert(id, flow);
        }
        changed
    }

    pub(super) fn close_upgrade_workers(&mut self) {
        // 最后一道 SQLite 提交须有确定结果，随后重开按同一操作日志恢复。
        for (id, flow) in &mut self.upgrades {
            if let Some(job) = flow.job.take() {
                let _ = job.finish();
            }
            if let Some(mut candidate) = flow.candidate.take() {
                let _ = candidate.shutdown();
                self.diagnostics.collect_process_exit(id, &candidate);
            }
        }
    }

    fn advance_upgrade(&mut self, catalog: &Catalog, id: &str, flow: &mut UpgradeFlow) -> bool {
        if let Some(job) = &flow.job {
            if !job.finished() {
                return false;
            }
            let result = flow.job.take().expect("completed storage job").finish();
            let result =
                result.and_then(|output| self.accept_upgrade_job(catalog, id, flow, output));
            if let Err(reason) = result {
                self.upgrade_error(catalog, id, flow, reason);
            }
            return true;
        }
        let result = match self.state.upgrades[id].phase {
            UpgradePhase::Draining => self.drain_upgrade(catalog, id, flow),
            UpgradePhase::Checking => self.check_candidate(catalog, id, flow),
            UpgradePhase::RollingBack => self.undo_upgrade(catalog, id, flow),
            UpgradePhase::Restoring => self.restore_runtime(catalog, id, flow),
            _ => return false,
        };
        match result {
            Ok(changed) => changed,
            Err(reason) => {
                self.upgrade_error(catalog, id, flow, reason);
                true
            }
        }
    }

    fn accept_upgrade_job(
        &mut self,
        catalog: &Catalog,
        id: &str,
        flow: &mut UpgradeFlow,
        result: JobOutput,
    ) -> Result<(), String> {
        match result {
            JobOutput::Preview(preview) => {
                if flow.discard_preview {
                    self.phase(
                        id,
                        UpgradePhase::RolledBack,
                        "候选读取期间原安装已改变，请重新选择候选包。",
                    );
                    flow.observing = false;
                    return Ok(());
                }
                self.state.upgrades.get_mut(id).unwrap().preview = Some(preview);
                self.phase(
                    id,
                    UpgradePhase::Preview,
                    "候选已核验，请核对版本、来源和权限，再决定是否授权升级。",
                );
                flow.observing = false;
            }
            JobOutput::Begun(op) => {
                flow.op = op;
                if let Some(install) = self
                    .state
                    .packages
                    .iter_mut()
                    .find(|p| p.manifest.plugin_id == id)
                {
                    install.enabled = false;
                }
                self.phase(
                    id,
                    UpgradePhase::Draining,
                    "正在等待原版已接受的调用和进程结束。",
                );
            }
            JobOutput::ProbePackage(package) => {
                if let Some(reason) = self.state.candidate_dependency_issue(&package.manifest) {
                    return Err(reason);
                }
                flow.candidate_manifest = Some(package.manifest.clone());
                let from = self.state.upgrades[id]
                    .preview
                    .as_ref()
                    .ok_or("缺少候选授权资料。")?
                    .old_schema;
                flow.candidate = Some(Session::probe(package, from).map_err(|e| e.to_string())?);
                self.phase(
                    id,
                    UpgradePhase::Checking,
                    "正在隔离数据目录中验证候选的迁移、握手、注册和健康应答。",
                );
            }
            JobOutput::FormalPackage(package) => {
                if let Some(reason) = self.state.candidate_dependency_issue(&package.manifest) {
                    return Err(reason);
                }
                flow.formal = true;
                flow.candidate_guard = None;
                flow.candidate = Some(Session::standby(package).map_err(|e| e.to_string())?);
                self.phase(
                    id,
                    UpgradePhase::Checking,
                    "候选探活已通过，正在私下核对新版本正式运行实例的注册。",
                );
            }
            JobOutput::RecoveryBusy => {
                self.lifecycle_retries.insert(
                    id.to_owned(),
                    std::time::Instant::now() + std::time::Duration::from_secs(1),
                );
            }
            JobOutput::Committed => {
                // 提交标记是恢复边界。此后即便刷新或进程失败，也不能把旧数据指针写回。
                flow.restored = Some(true);
                self.phase(
                    id,
                    UpgradePhase::Restoring,
                    "已提交新版，正在按原启用选择发布。",
                );
                self.refresh(catalog)?;
                flow.metadata_loaded = true;
            }
            JobOutput::Recovered(committed) => {
                flow.restored = Some(committed);
                self.phase(
                    id,
                    UpgradePhase::Restoring,
                    "已复核活动版本和授权，正在恢复可用状态。",
                );
                self.refresh(catalog)?;
                flow.metadata_loaded = true;
            }
            JobOutput::OriginalPackage(package) => {
                let session = Session::enable(package).map_err(|e| e.to_string())?;
                flow.restore_started = true;
                self.live.insert(id.to_owned(), session);
            }
        }
        Ok(())
    }

    fn drain_upgrade(
        &mut self,
        catalog: &Catalog,
        id: &str,
        flow: &mut UpgradeFlow,
    ) -> Result<bool, String> {
        if let Some(session) = self.live.get(id) {
            let snapshot = session.snapshot();
            let finished = session.is_finished();
            if let Some(process) = snapshot.process
                && flow.old_guard != Some(process)
            {
                if !self.background_storage(id, |_| {
                    catalog.guard_upgrade_process(id, &flow.op, &process, false)
                })? {
                    return Ok(false);
                }
                flow.old_guard = Some(process);
            }
            if !finished
                || matches!(
                    snapshot.force_stop,
                    Some(ForceStopState::Requested | ForceStopState::Failed(_))
                )
            {
                let session = &self.live[id];
                if !flow.old_stop_sent && !session.has_active_execution() {
                    flow.old_stop_sent = true;
                    session.request_stop();
                    self.phase(
                        id,
                        UpgradePhase::Draining,
                        "原版调用已结束，正在等待原版进程退出。",
                    );
                    return Ok(true);
                }
                return Ok(false);
            }
            if !self
                .background_archive(id)
                .or_else(|_| self.background_archive(id))?
            {
                return Ok(false);
            }
        }
        let store = catalog.clone();
        let plugin = id.to_owned();
        let op = flow.op.clone();
        flow.submit(move || {
            store
                .prepare_upgrade(&plugin, &op)
                .map(JobOutput::ProbePackage)
        });
        self.phase(
            id,
            UpgradePhase::Preparing,
            "原版已停止，正在建立并校验恢复点、准备独立的候选数据。",
        );
        Ok(true)
    }

    fn check_candidate(
        &mut self,
        catalog: &Catalog,
        id: &str,
        flow: &mut UpgradeFlow,
    ) -> Result<bool, String> {
        let session = flow.candidate.as_mut().ok_or("升级候选会话缺失。")?;
        let snapshot = session.snapshot();
        if let Some(process) = snapshot.process
            && flow.candidate_guard != Some(process)
        {
            if !self.background_storage(id, |_| {
                catalog.guard_upgrade_process(id, &flow.op, &process, true)
            })? {
                return Ok(false);
            }
            flow.candidate_guard = Some(process);
        }
        if let SessionPhase::Failed(reason) = snapshot.phase {
            return Err(reason);
        }
        if session.is_finished() {
            session
                .shutdown_with_snapshot()
                .map_err(|e| e.to_string())?;
            self.diagnostics.collect_process_exit(id, session);
            if flow.formal || !flow.probe_stop_sent || !session.probe_succeeded() {
                return Err(format!(
                    "候选在成功完成验证前结束，最后状态：{:?}",
                    session.snapshot().phase
                ));
            }
            flow.candidate.take();
            if self.state.upgrades[id]
                .preview
                .as_ref()
                .is_some_and(|p| p.was_enabled)
            {
                let store = catalog.clone();
                let plugin = id.to_owned();
                let op = flow.op.clone();
                flow.submit(move || {
                    store
                        .candidate_runtime(&plugin, &op)
                        .map(JobOutput::FormalPackage)
                });
            } else {
                self.submit_commit(catalog, id, flow)?;
            }
            return Ok(true);
        }
        if !snapshot.ready_for_calls() {
            return Ok(false);
        }
        if flow.candidate_guard.is_none() {
            return Err("无法核实已注册候选的 Windows 进程身份。".into());
        }
        if flow.formal {
            self.submit_commit(catalog, id, flow)?;
            return Ok(true);
        }
        if !flow.probe_stop_sent {
            flow.probe_stop_sent = true;
            session.request_stop();
            self.phase(
                id,
                UpgradePhase::Checking,
                "探活通过，正在核实探活进程已正常退出。",
            );
            return Ok(true);
        }
        Ok(false)
    }

    fn submit_commit(
        &mut self,
        catalog: &Catalog,
        id: &str,
        flow: &mut UpgradeFlow,
    ) -> Result<(), String> {
        let m = flow.candidate_manifest.as_ref().ok_or("候选清单缺失")?;
        if let Some(issue) = self.state.candidate_dependency_issue(m) {
            return Err(format!("提交前依赖已改变：{issue}"));
        }
        let store = catalog.clone();
        let plugin = id.to_owned();
        let op = flow.op.clone();
        flow.submit(move || {
            store
                .commit_upgrade(&plugin, &op)
                .map(|()| JobOutput::Committed)
        });
        self.phase(
            id,
            UpgradePhase::Committing,
            "候选已通过验证，正在原子提交活动版本和标准数据。",
        );
        Ok(())
    }

    fn undo_upgrade(
        &mut self,
        catalog: &Catalog,
        id: &str,
        flow: &mut UpgradeFlow,
    ) -> Result<bool, String> {
        if self
            .lifecycle_retries
            .get(id)
            .is_some_and(|at| *at > std::time::Instant::now())
        {
            return Ok(false);
        }
        // 候选从未发布过普通调用。必须等本次确切进程退出后，才可释放候选数据目录。
        if let Some(candidate) = flow.candidate.as_mut() {
            if !candidate.is_finished() {
                candidate.request_stop();
                return Ok(false);
            }
            candidate
                .shutdown_with_snapshot()
                .or_else(|_| candidate.shutdown_with_snapshot())
                .map_err(|e| e.to_string())?;
            self.diagnostics.collect_process_exit(id, candidate);
            flow.candidate.take();
        }
        if !flow.cancel
            && let Some(old) = self.live.get(id)
        {
            if !old.is_finished() {
                if !old.has_active_execution() {
                    old.request_stop();
                }
                return Ok(false);
            }
            if !self
                .background_archive(id)
                .or_else(|_| self.background_archive(id))?
            {
                return Ok(false);
            }
        }
        let store = catalog.clone();
        let plugin = id.to_owned();
        let op = flow.op.clone();
        let reason = flow.reason.clone();
        let cancel = flow.cancel;
        let recover = flow.recovering;
        flow.submit(move || {
            let restored = if cancel {
                store.cancel_upgrade(&plugin, &op).map(|()| false)
            } else if recover {
                store.recover_upgrade(&plugin, &op)
            } else {
                store
                    .rollback_upgrade(&plugin, &op, &reason)
                    .map(|()| false)
            };
            match restored {
                Ok(committed) => Ok(JobOutput::Recovered(committed)),
                Err(error) if crate::catalog::storage_busy(error.as_ref()) => {
                    Ok(JobOutput::RecoveryBusy)
                }
                Err(error) => Err(format!("恢复升级事务失败：{error}")),
            }
        });
        Ok(true)
    }

    fn restore_runtime(
        &mut self,
        catalog: &Catalog,
        id: &str,
        flow: &mut UpgradeFlow,
    ) -> Result<bool, String> {
        if !flow.metadata_loaded {
            self.refresh(catalog)?;
            flow.metadata_loaded = true;
        }
        let enabled = self
            .state
            .packages
            .iter()
            .find(|p| p.manifest.plugin_id == id)
            .ok_or("活动插件登记缺失。")?
            .enabled;
        let cold = enabled
            && !self.start_on_enable(id)
            && (flow.was_cold || (flow.recovering && !self.live.contains_key(id)));
        if cold && let Some(candidate) = flow.candidate.as_mut() {
            candidate.request_stop();
            if !candidate.is_finished() {
                return Ok(false);
            }
            candidate
                .shutdown_with_snapshot()
                .map_err(|e| e.to_string())?;
            self.diagnostics.collect_process_exit(id, candidate);
            flow.candidate.take();
        }
        if enabled && !cold {
            if flow.restored == Some(true)
                && let Some(candidate) = flow.candidate.take()
            {
                flow.restore_started = true;
                candidate.publish();
                self.live.insert(id.to_owned(), candidate);
            }
            if let Some(session) = self.live.get(id) {
                let snapshot = session.snapshot();
                let reuse = flow.restore_started
                    || (!flow.old_stop_sent
                        && snapshot.force_stop.is_none()
                        && session.allow_new_executions());
                if reuse && !session.is_finished() {
                    match snapshot.phase {
                        SessionPhase::Ready { .. } if snapshot.ready_for_calls() => {}
                        SessionPhase::Failed(reason) => return Err(reason),
                        _ => return Ok(false),
                    }
                } else {
                    if !session.is_finished() {
                        if !session.has_active_execution() {
                            session.request_stop();
                        }
                        return Ok(false);
                    }
                    if !self
                        .background_archive(id)
                        .or_else(|_| self.background_archive(id))?
                    {
                        return Ok(false);
                    }
                    if flow.restore_started {
                        return Err(format!("活动版本注册后提前退出：{:?}", snapshot.phase));
                    }
                    return Ok(true);
                }
            } else {
                let store = catalog.clone();
                let plugin = id.to_owned();
                flow.restore_started = true;
                flow.submit(move || store.runtime(&plugin).map(JobOutput::OriginalPackage));
                return Ok(true);
            }
        }
        let committed = flow.restored.ok_or("缺少已提交或回退凭据。")?;
        let choice = if cold {
            "已保留启用授权，首次调用时启动。"
        } else if enabled {
            "已按原授权启用。"
        } else {
            "保留未启用选择。"
        };
        let detail = if committed {
            format!("升级已完成，{choice}")
        } else {
            format!("{} 原版已恢复，{choice}", flow.reason)
        };
        self.state.notice = Some(if committed || flow.cancel {
            Ok(detail.clone())
        } else {
            Err(detail.clone())
        });
        self.phase(
            id,
            if committed {
                UpgradePhase::Completed
            } else {
                UpgradePhase::RolledBack
            },
            detail,
        );
        if let Some(digest) = &self.state.upgrades[id].debug_archive {
            let status = if committed {
                "completed"
            } else {
                "rolled_back"
            };
            if let Err(error) = catalog.log_debug_update(digest, Some(id), status, &flow.op) {
                self.state.notice = Some(Err(format!("已完成版本处理，写入开发诊断失败：{error}")));
            }
        }
        self.state.issues.remove(id);
        flow.observing = false;
        Ok(true)
    }

    fn upgrade_error(
        &mut self,
        catalog: &Catalog,
        id: &str,
        flow: &mut UpgradeFlow,
        mut reason: String,
    ) {
        let phase = self.state.upgrades[id].phase;
        host_log(format_args!(
            "event=plugin_upgrade_error plugin_id={id:?} operation={} phase={phase:?} error={reason:?}",
            flow.op
        ));
        if let Some(digest) = &self.state.upgrades[id].debug_archive {
            let detail = crate::catalog::debug_updates::diagnostic(&reason);
            let result = catalog.finish_debug_archive(
                digest,
                Some(id),
                "upgrade_failed",
                &format!("{phase:?} operation={} {detail}", flow.op),
            );
            if let Err(error) = result {
                reason.push_str(&format!("；写入开发升级诊断失败：{error}"));
            }
        }
        match phase {
            UpgradePhase::Inspecting => {
                self.phase(
                    id,
                    UpgradePhase::RolledBack,
                    format!("未接纳候选包，原安装未变。{reason}"),
                );
                flow.observing = false;
            }
            UpgradePhase::Authorizing => match catalog.pending_upgrades() {
                Ok(mut pending) if pending.contains_key(id) => {
                    flow.op = pending.remove(id).unwrap();
                    flow.cancel = true;
                    flow.reason = format!("授权登记未完成：{reason}。");
                    self.phase(
                        id,
                        UpgradePhase::RollingBack,
                        "正在核实未完成的授权登记并恢复原版。",
                    );
                }
                Ok(_) => {
                    if let Some(original) = self.live.get(id) {
                        original.allow_new_executions();
                    }
                    let phase = if self.state.upgrades[id].debug_archive.is_some() {
                        UpgradePhase::RolledBack
                    } else {
                        UpgradePhase::Preview
                    };
                    self.phase(
                        id,
                        phase,
                        format!("候选授权未完成，原版可继续使用。{reason}"),
                    );
                    flow.observing = false;
                }
                Err(error) => {
                    reason = format!("{reason}；无法核实授权事务：{error}");
                    flow.reason = reason.clone();
                    self.phase(
                        id,
                        UpgradePhase::RecoveryFailed,
                        format!("无法核实授权是否已登记，请处理后重试。{reason}"),
                    );
                    flow.observing = false;
                }
            },
            UpgradePhase::RollingBack | UpgradePhase::Restoring => {
                if phase == UpgradePhase::Restoring
                    && flow.restored == Some(false)
                    && flow.restore_started
                {
                    match catalog.mark_rollback_runtime_failed(id, &flow.op, &reason) {
                        Ok(()) => {
                            flow.restored = None;
                            flow.cancel = false;
                            flow.metadata_loaded = false;
                        }
                        Err(extra) => {
                            reason = format!("{reason}；记录恢复失败时出现错误：{extra}");
                        }
                    }
                }
                self.phase(
                    id,
                    UpgradePhase::RecoveryFailed,
                    format!("恢复失败：{reason}。保留事务与数据，处理原因后可重试。"),
                );
                self.state.issues.insert(id.to_owned(), reason.clone());
                flow.observing = false;
            }
            _ => {
                flow.reason = format!("候选升级失败：{reason}。");
                self.phase(
                    id,
                    UpgradePhase::RollingBack,
                    format!("{} 正在安全回退。", flow.reason),
                );
            }
        }
        self.state.notice = Some(Err(reason));
    }
}
