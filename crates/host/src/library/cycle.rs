//! One pass of the library thread, before publication, and its wait budget
//! after publication. Receiving commands and timing the pass stay in serve.
use super::{Catalog, Library, SessionPhase, publication::Updates};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct CycleProgress {
    pub(super) changed: bool,
    pub(super) observing: bool,
}

impl Library {
    pub(super) fn advance_cycle(
        &mut self,
        catalog: &Catalog,
        service_closed: bool,
    ) -> CycleProgress {
        let mut progress = CycleProgress::default();
        self.lifecycle_retries.retain(|_, at| *at > Instant::now());
        // Hold only the confirmed batch through the next exit check. Invalidation
        // resumes retries at their original deadlines, without losing the payload.
        if !self
            .exit
            .holds_receipts(self.state.activity.exit_history_errors.receipts.as_ref())
        {
            progress.changed |= self.feedback_receipts.retry_if_due(
                catalog,
                &mut self.state.activity.exit_history_errors.receipts,
            );
        }
        self.observe_sessions(catalog, &mut progress);
        self.advance_lifecycle(catalog, &mut progress);

        // Even during exit, in-flight calls and diagnostics still need a pass.
        progress.changed |= self.advance_runtime(catalog);
        let was_retrying = self.diagnostics.retry_at.is_some();
        match self.diagnostics.flush(catalog, Instant::now()) {
            Ok(persisted) => progress.changed |= persisted,
            Err(error) => {
                crate::platform_log::record_failure("save_diagnostics", &error.to_string());
                self.state.storage_warning.diagnostics_lost = true;
                progress.changed = true;
            }
        }
        progress.changed |= was_retrying != self.diagnostics.retry_at.is_some();
        // 依赖恢复或故障恢复可能刚创建新运行代，须继续轮询它的首次注册或失败。
        progress.observing |= self
            .live
            .iter()
            .any(|(id, s)| !s.is_finished() || !self.state.sessions.contains_key(id));
        progress.observing |= self.state.ai_running != 0;
        progress.observing |= self.advancing_upgrades().next().is_some();
        progress.changed |= self.history.read_wakeup_in() == Some(Duration::ZERO);
        if self.exit.is_closing() {
            // Close is queued after receipts already emitted by the UI. Dropping
            // its snapshot receiver alone does not mean the command queue is empty.
            progress.changed |= self.advance_exit(service_closed);
            progress.observing |= self.exit.is_draining();
        }
        progress
    }

    fn observe_sessions(&mut self, catalog: &Catalog, progress: &mut CycleProgress) {
        let clipboard = crate::catalog::CLIPBOARD_PLUGIN;
        let recorder = self.live.get(clipboard).and_then(|session| {
            let (generation, unresolved) =
                session.inspect(|s| (s.generation, s.unresolved_process_alive));
            let verified = self.state.official.installed.contains(clipboard)
                && !self.state.upgrade_pending(clipboard);
            (!session.is_finished() || unresolved).then_some((generation, verified))
        });
        crate::desktop::copy_history::observe(recorder);
        for (id, session) in &self.live {
            if id == crate::catalog::CLIPBOARD_PLUGIN {
                session.poll_clipboard_settings();
            }
            // 撤销动作注册可能早于进程回收。先读线程状态，再取快照，
            // 保证窗口收到了在途任务的最终状态才停止观察。
            progress.observing |= !session.is_finished();
            progress.observing |= self.force_awaits_exit(id);
            let mut revision = self.state.sessions.get(id).map_or(0, |s| s.revision);
            if let Some(snapshot) = session.snapshot_if_changed(&mut revision) {
                if id == super::quick_preview::PLUGIN {
                    super::quick_preview::observe(&mut self.preview, &snapshot.executions);
                }
                if self
                    .state
                    .sessions
                    .get(id)
                    .is_none_or(|old| old.phase != snapshot.phase)
                {
                    let category = match &snapshot.phase {
                        SessionPhase::Starting => Some("PLUGIN_STARTING"),
                        SessionPhase::Handshaking { .. } => Some("PLUGIN_CONNECTING"),
                        SessionPhase::Ready { .. } => Some("PLUGIN_READY"),
                        SessionPhase::Failed(_) => Some("PLUGIN_FAILED"),
                        SessionPhase::Exited { .. } => None,
                    };
                    if let Some(category) = category {
                        self.diagnostics.host(id, category);
                    }
                }
                if let Some(record) = self.state.force_uninstalls.get_mut(id) {
                    record.observe(&snapshot);
                }
                self.completion.freeze(
                    &self.state.activity,
                    &self.state.packages,
                    id,
                    &snapshot.executions,
                );
                self.state.sessions.insert(id.clone(), snapshot);
                progress.changed = true;
            } else if !self.history.retry_pending(id)
                || self
                    .exit
                    .confirmed_session(id)
                    .is_some_and(|error| error.matches(&self.state.sessions[id]))
            {
                continue;
            }
            let snapshot = &self.state.sessions[id];
            let final_snapshot = self.exit.is_draining() && session.exited_for_shutdown();
            let write = self.history.write_session(
                catalog,
                id,
                snapshot,
                final_snapshot,
                &mut self.state.activity.exit_history_errors.sessions,
            );
            progress.changed |= write.changed;
            if write.publish_feedback {
                self.completion
                    .handoff(&mut self.state.activity, id, &snapshot.executions);
            }
        }
    }

    fn advance_lifecycle(&mut self, catalog: &Catalog, progress: &mut CycleProgress) {
        if !self.exit.is_draining() {
            progress.changed |= self.advance_stops(catalog);
            progress.changed |= self.retry_catalog_refresh(catalog);
            progress.changed |= self.advance_dependencies(catalog);
            progress.changed |= self.advance_upgrades(catalog);
            // Keep the bounded receiver intact while exit can still be cancelled.
            if !self.exit.is_closing() {
                progress.changed |= self.poll_official();
                progress.changed |= self.check_cloud_installations();
                if self.cloud.poll(catalog) {
                    if std::mem::take(&mut self.cloud.imported) && self.refresh(catalog).is_err() {
                        self.cloud
                            .view
                            .status
                            .push_str(" 部分设置须重新启动后生效。");
                    }
                    self.state.cloud = std::sync::Arc::new(self.cloud.view.clone());
                    progress.changed = true;
                }
                progress.observing |= self.cloud.view.busy;
                progress.observing |= self.state.official.busy.is_some();
            }
            progress.changed |= self.poll_debug_updates(catalog);
        }
    }

    // read_tasks may have changed the expiry and retry deadlines during publication.
    pub(super) fn next_wakeup_in(&self, observing: bool, updates: &Updates) -> Duration {
        let poll = if observing {
            Duration::from_millis(120)
        } else {
            Duration::from_secs(15)
        };
        let poll = if self.exit.is_closing() {
            poll
        } else {
            self.cloud.wait(poll)
        };
        let poll = self
            .debug_updates
            .as_ref()
            .filter(|_| !self.exit.is_draining())
            .map_or(poll, |inbox| poll.min(inbox.wakeup_in()));
        let wait = self
            .history
            .read_wakeup_in()
            .filter(|_| !updates.is_closed())
            .map_or(poll, |until| poll.min(until));
        let wait = self.feedback_receipts.retry_at().map_or(wait, |at| {
            wait.min(at.saturating_duration_since(Instant::now()))
        });
        self.history
            .retry_deadlines()
            .chain(self.diagnostics.retry_at.iter())
            // A suspended recovery must not turn an expired deadline into a busy loop.
            .chain(
                self.recovery
                    .deadlines()
                    .filter(|_| !self.exit.is_closing()),
            )
            .chain(self.lifecycle_retries.values())
            .chain(self.catalog_refresh_at().iter())
            .min()
            .map_or(wait, |at| {
                wait.min(at.saturating_duration_since(Instant::now()))
            })
    }
}
