//! Disable and uninstall on the library thread. Catalog writes, live sessions
//! and final result handoff still use the shared Library operations.
use super::{Catalog, Library, LibraryState};
use crate::plugin_process::host_log;
use crate::session::{ExecutionState, ForceStopState, SessionPhase, SessionSnapshot};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq)]
enum DisablePhase {
    Draining,
    AwaitingRetry,
}

#[derive(Clone, Default)]
pub(crate) struct PendingDisables {
    phases: BTreeMap<String, DisablePhase>,
}

impl PendingDisables {
    pub(crate) fn contains(&self, id: &str) -> bool {
        self.phases.contains_key(id)
    }

    pub(super) fn ids(&self) -> impl Iterator<Item = &String> {
        self.phases.keys()
    }

    fn draining(&self) -> impl Iterator<Item = &String> {
        self.phases
            .iter()
            .filter_map(|(id, phase)| (*phase == DisablePhase::Draining).then_some(id))
    }

    fn begin(&mut self, id: &str) {
        self.phases.insert(id.to_owned(), DisablePhase::Draining);
    }

    fn await_retry(&mut self, id: &str) {
        self.phases
            .insert(id.to_owned(), DisablePhase::AwaitingRetry);
    }

    fn remove(&mut self, id: &str) {
        self.phases.remove(id);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ForceUninstallTarget {
    pub plugin: String,
    pub runtime_id: String,
    pub generation: u64,
    pub pid: u32,
    pub delete_data: bool,
    pub active_executions: Vec<(String, String)>,
    operation: u64,
    revision: u64,
    previous_attempt: Option<u64>,
}

#[derive(Clone)]
pub(crate) enum ForceCleanup {
    Waiting,
    Completed,
    Failed(String),
}

#[derive(Clone)]
pub(crate) struct ForceUninstallRecord {
    pub target: ForceUninstallTarget,
    pub stop: ForceStopState,
    pub cleanup: ForceCleanup,
    pub execution_states: BTreeMap<String, String>,
    attempt: u64,
}

impl ForceUninstallRecord {
    pub(super) fn observe(&mut self, snapshot: &SessionSnapshot) {
        if self.target.runtime_id != snapshot.runtime_id {
            return;
        }
        if let Some(stop) = &snapshot.force_stop {
            self.stop = stop.clone();
        }
        for (id, _) in &self.target.active_executions {
            if let Some(entry) = snapshot.executions.iter().find(|entry| &entry.id == id) {
                let status = match &entry.state {
                    ExecutionState::Pending => "等待插件接受".into(),
                    ExecutionState::Queued
                    | ExecutionState::CancelRequested
                    | ExecutionState::Cancelled
                    | ExecutionState::InteractionDismissed => entry.state.label(),
                    ExecutionState::Running => "执行中".into(),
                    ExecutionState::Succeeded(_) => "已完成".into(),
                    ExecutionState::Failed { code, .. } => format!("失败 · {code}"),
                    ExecutionState::Interrupted => "已中断".into(),
                    ExecutionState::ForceStopped => "强制中断 · 进程已确认被强制停止".into(),
                    ExecutionState::OutcomeUnknown => "结果待确认".into(),
                };
                self.execution_states.insert(id.clone(), status);
            }
        }
    }
}

impl LibraryState {
    pub(crate) fn can_retry_disable(&self, id: &str) -> bool {
        !self.pending_uninstalls.contains_key(id)
            && self.pending_disables.phases.get(id) == Some(&DisablePhase::AwaitingRetry)
    }

    pub(crate) fn force_uninstall_target(&self, plugin: &str) -> Option<ForceUninstallTarget> {
        self.force_target_for_snapshot(plugin, self.sessions.get(plugin)?)
    }

    fn force_target_for_snapshot(
        &self,
        plugin: &str,
        snapshot: &SessionSnapshot,
    ) -> Option<ForceUninstallTarget> {
        let delete_data = *self.pending_uninstalls.get(plugin)?;
        let operation = *self.uninstall_operations.get(plugin)?;
        let process = snapshot.process?;
        if matches!(snapshot.phase, SessionPhase::Exited { .. })
            || matches!(
                snapshot.force_stop,
                Some(ForceStopState::Requested | ForceStopState::Stopped | ForceStopState::Exited)
            )
        {
            return None;
        }
        let active_executions = snapshot
            .executions
            .iter()
            .filter(|e| e.state.affected_by_force())
            .map(|e| (e.id.clone(), e.action_id.clone()))
            .collect();
        Some(ForceUninstallTarget {
            plugin: plugin.to_owned(),
            runtime_id: snapshot.runtime_id.clone(),
            generation: snapshot.generation,
            pid: process.pid,
            delete_data,
            active_executions,
            operation,
            revision: snapshot.revision,
            previous_attempt: self
                .force_uninstalls
                .get(plugin)
                .filter(|record| record.target.operation == operation)
                .map(|record| record.attempt),
        })
    }
}

impl Library {
    pub(super) fn begin_disable(
        &mut self,
        catalog: &Catalog,
        id: String,
    ) -> Result<String, String> {
        self.set_enabled(catalog, &id, false)?;
        self.state.issues.remove(&id);
        if let Some(session) = self.live.get(&id) {
            session.require_graceful_exit();
            self.state.pending_disables.begin(&id);
            host_log(format_args!(
                "event=plugin_disable_requested plugin_id={id:?}"
            ));
            Ok(format!(
                "已停止接收 {id} 的新调用，正在等待现有调用和插件进程结束。"
            ))
        } else {
            self.state.pending_disables.remove(&id);
            Ok("已停用，保存的参数仍可在下次启用时使用。".into())
        }
    }

    pub(super) fn begin_uninstall(
        &mut self,
        catalog: &Catalog,
        plugin: String,
        delete_data: bool,
    ) -> Result<String, String> {
        if self.state.pending_uninstalls.contains_key(&plugin) {
            return Err("本次卸载正在等待插件退出。".into());
        }
        catalog.begin_uninstall(&plugin, delete_data)?;
        // The durable intent also survives a failed list read or cleanup.
        if let Some(package) = self
            .state
            .packages
            .iter_mut()
            .find(|p| p.manifest.plugin_id == plugin)
        {
            package.enabled = false;
            package.pending_uninstall = Some(delete_data);
        }
        self.state.ai.background.remove(&plugin);
        self.invalidate_upgrade_preview(&plugin);
        if let Some(session) = self.live.get(&plugin) {
            session.require_graceful_exit();
        }
        self.state
            .pending_uninstalls
            .insert(plugin.clone(), delete_data);
        self.state
            .uninstall_operations
            .entry(plugin.clone())
            .or_insert(self.state.completed);
        self.state.issues.remove(&plugin);
        let mut packages = catalog.list()?;
        self.preserve_pending_imports(&mut packages);
        self.state.packages = packages;
        Ok(format!(
            "正在等待 {plugin} 的在途调用和插件进程结束，随后卸载。"
        ))
    }

    pub(super) fn force_awaits_exit(&self, id: &str) -> bool {
        self.state.pending_uninstalls.contains_key(id)
            && self.state.sessions.get(id).is_some_and(|s| {
                matches!(
                    s.force_stop,
                    Some(ForceStopState::Requested | ForceStopState::Failed(_))
                )
            })
    }

    pub(super) fn advance_stops(&mut self, catalog: &Catalog) -> bool {
        let mut ready = Vec::new();
        // 若停用后又确认卸载，保留先前的排空承诺，但同一会话只回收一次。
        let disabling = self
            .state
            .pending_disables
            .draining()
            .filter(|id| !self.state.pending_uninstalls.contains_key(*id));
        for id in self.state.pending_uninstalls.keys().chain(disabling) {
            if let Some(session) = self.live.get(id)
                && !session.is_finished()
            {
                if !session.has_active_execution() {
                    session.request_stop();
                }
            } else if !self.force_awaits_exit(id) {
                ready.push(id.clone());
            }
        }
        let mut changed = false;
        for id in ready {
            if let Some(&delete_data) = self.state.pending_uninstalls.get(&id) {
                changed |= self.finish_uninstall(catalog, &id, delete_data);
                continue;
            }
            self.state.notice = Some(match self.background_archive(&id) {
                Ok(false) => continue,
                Ok(true) => {
                    self.state.pending_disables.remove(&id);
                    host_log(format_args!("event=plugin_disabled plugin_id={id:?}"));
                    Ok(format!("已停用 {id}，保存的参数仍可在下次启用时使用。"))
                }
                Err(reason) => {
                    // 保留原会话；用户重试时继续核对同一个进程的退出结果。
                    self.state.pending_disables.await_retry(&id);
                    self.state.issues.insert(id, reason.clone());
                    Err(reason)
                }
            });
            changed = true;
        }
        changed
    }

    fn finish_uninstall(&mut self, catalog: &Catalog, id: &str, delete_data: bool) -> bool {
        let result = match self.background_storage(id, |lib| {
            lib.archive_preparing(id, || {
                catalog.uninstall_with_timeout(id, delete_data, Duration::ZERO)
            })
        }) {
            Ok(false) => return false,
            Ok(true) => Ok(()),
            Err(error) => Err(format!("卸载未完成：{error}。排除问题后可按原选择重试。")),
        };
        self.state.pending_uninstalls.remove(id);
        self.state.pending_disables.remove(id);
        if let Some(record) = self.state.force_uninstalls.get_mut(id)
            && self.state.uninstall_operations.get(id) == Some(&record.target.operation)
        {
            record.cleanup = match &result {
                Ok(()) => ForceCleanup::Completed,
                Err(error) => ForceCleanup::Failed(error.clone()),
            };
        }
        if let Err(error) = &result {
            self.state.issues.insert(id.to_owned(), error.clone());
        } else {
            self.catalog_sync.forget_import(id);
            self.recovery.forget(id);
            self.official.forget(id);
            self.state.runtime.force_review.remove(id);
            self.state.waiting_dependencies.remove(id);
            if self
                .state
                .activity
                .prompt
                .as_ref()
                .is_some_and(|p| p.plugin == id)
            {
                self.state.activity.prompt = None;
            }
            self.state.uninstall_operations.remove(id);
            self.state.issues.remove(id);
            if delete_data {
                self.diagnostics.discard(id);
                self.state.previous.remove(id);
                Arc::make_mut(&mut self.state.activity.feedback).retain(|f| f.plugin != id);
            }
            host_log(format_args!(
                "event=package_uninstalled plugin_id={id:?} delete_data={delete_data}"
            ));
        }
        let refresh = self.refresh(catalog);
        self.state.notice = Some(result.map(|()| {
            let mut message = if delete_data {
                format!("已卸载 {id} 并清除其配置和标准数据。")
            } else {
                format!("已卸载 {id}，已保留配置和标准数据。")
            };
            if let Err(error) = refresh {
                self.reflect_uninstall(id, delete_data);
                self.schedule_catalog_refresh("uninstall_refresh_retry");
                crate::platform_log::record_failure("uninstall_refresh", &error);
                message.push_str("部分信息暂未刷新，将自动重试读取。");
            }
            message
        }));
        true
    }

    // The removal has committed. If a separate preferences read failed, reflect
    // the known transaction outcome without replaying it or reviving the package.
    fn reflect_uninstall(&mut self, id: &str, delete_data: bool) {
        let state = &mut self.state;
        state.retained.retain(|p| p.manifest.plugin_id != id);
        if let Some(index) = state
            .packages
            .iter()
            .position(|p| p.manifest.plugin_id == id)
        {
            let mut package = state.packages.remove(index);
            if package.supports_translation_settings() {
                state.translation_sources = None;
                state.translation_reading = None;
            }
            if package.supports_recording_settings() {
                state.recording_tool = None;
            }
            if !delete_data && !package.enabled && package.pending_uninstall == Some(false) {
                package.pending_uninstall = None;
                let pos = state
                    .retained
                    .partition_point(|p| p.manifest.plugin_id.as_str() < id);
                state.retained.insert(pos, package);
            }
        }
        state.runtime.choices.retain(|(plugin, _), _| plugin != id);
        state.runtime.blocked.remove(id);
        state.ai.background.remove(id);
        state.reconcile_official(&self.official);

        let prefs = Arc::make_mut(&mut state.activity.prefs);
        if !delete_data {
            if let Some(pref) = prefs.get_mut(id) {
                pref.permit = Default::default();
            }
            return;
        }
        prefs.remove(id);
        let mut bindings = state.activity.bindings.as_ref().clone();
        bindings.retain(|b| b.plugin != id);
        state.activity.set_bindings(bindings);
        Arc::make_mut(&mut state.favorites).retain(|t| t.plugin != id);
        Arc::make_mut(&mut state.icons).retain(|t, _| t.plugin != id);
        Arc::make_mut(&mut state.entrypoint_preferences).retain(|t, _| t.plugin != id);
        Arc::make_mut(&mut state.wheel).forget_plugin(id);
        state.usage = Arc::new(sum_tree::TreeMap::from_ordered_entries(
            state
                .usage
                .iter()
                .filter(|(t, _)| t.plugin != id)
                .map(|(t, v)| (t.clone(), *v)),
        ));
    }

    pub(super) fn force_uninstall(
        &mut self,
        catalog: &Catalog,
        target: ForceUninstallTarget,
    ) -> Result<String, String> {
        let id = &target.plugin;
        let stale = "卸载范围、进程或在途调用已改变，请重新查看当前状态。";
        let session = self.live.get_mut(id).ok_or(stale)?;
        let snapshot = session.snapshot();
        if self.state.force_target_for_snapshot(id, &snapshot).as_ref() != Some(&target) {
            return Err(stale.into());
        }
        let identity = snapshot.process.ok_or(stale)?;
        // 先持久化需要核实退出的进程身份。强停授权仅属于当前会话的本次确认。
        catalog.guard_force_uninstall(id, target.delete_data, &identity)?;
        session.request_force_stop(target.revision, target.active_executions.iter().map(|(id, _)| id.clone()).collect(), || {
            host_log(format_args!(
                "event=uninstall_force_confirmed plugin_id={id:?} runtime_id={} generation={} plugin_pid={} operation={} delete_data={} active_executions={:?}",
                target.runtime_id,
                target.generation,
                target.pid,
                target.operation,
                target.delete_data,
                target.active_executions
            ));
        })?;
        let snapshot = session.snapshot();
        let notice = match &snapshot.force_stop {
            Some(ForceStopState::Failed(reason)) => Err(format!(
                "强制停止失败：{reason}。可继续等待，或重新确认强制停止。"
            )),
            _ => Ok(format!(
                "已确认强制停止 {id}，核实原进程退出后将按原选择清理。"
            )),
        };
        let mut record = ForceUninstallRecord {
            target,
            stop: ForceStopState::Requested,
            cleanup: ForceCleanup::Waiting,
            execution_states: BTreeMap::new(),
            attempt: self.state.completed,
        };
        record.observe(&snapshot);
        self.state
            .force_uninstalls
            .insert(record.target.plugin.clone(), record);
        notice
    }
}
