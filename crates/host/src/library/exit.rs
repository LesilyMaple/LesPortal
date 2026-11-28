use super::*;
use crate::session::EXIT_GRACE;
use std::time::Instant;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExitTarget {
    pub plugin: String,
    pub pid: u32,
    pub affected: Vec<String>,
    pub candidate: bool,
    pub failure: Option<String>,
    runtime: String,
    revision: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExitHistoryError {
    runtime: String,
    revision: u64,
    pub message: String,
}

impl ExitHistoryError {
    pub(super) fn new(snapshot: &SessionSnapshot, message: String) -> Self {
        Self {
            runtime: snapshot.runtime_id.clone(),
            revision: snapshot.revision,
            message,
        }
    }

    pub(super) fn matches(&self, snapshot: &SessionSnapshot) -> bool {
        self.runtime == snapshot.runtime_id && self.revision == snapshot.revision
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExitFeedbackError {
    pub count: usize,
    pub message: String,
    pub(super) revision: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ExitHistoryErrors {
    pub sessions: BTreeMap<String, ExitHistoryError>,
    pub receipts: Option<ExitFeedbackError>,
}

impl ExitHistoryErrors {
    fn is_empty(&self) -> bool {
        self.sessions.is_empty() && self.receipts.is_none()
    }
}

impl ExitTarget {
    fn for_session(plugin: &str, candidate: bool, s: &SessionSnapshot) -> Option<Self> {
        let failure = match &s.force_stop {
            Some(ForceStopState::Failed(reason)) => Some(reason.clone()),
            Some(_) => return None,
            None => None,
        };
        Some(Self {
            plugin: plugin.into(),
            candidate,
            pid: s.process?.pid,
            runtime: s.runtime_id.clone(),
            revision: s.revision,
            affected: s
                .executions
                .iter()
                .filter(|e| e.state.affected_by_force())
                .map(|e| e.id.clone())
                .collect(),
            failure,
        })
    }
}

impl Library {
    fn exit_sessions(&self) -> impl Iterator<Item = (&String, bool, &Session)> {
        self.live
            .iter()
            .map(|(id, session)| (id, false, session))
            .chain(self.upgrades.iter().filter_map(|(id, flow)| {
                flow.candidate.as_ref().map(|session| (id, true, session))
            }))
    }

    pub(super) fn advance_exit(&mut self, ui_closed: bool) -> bool {
        if self.state.activity.choosing_exit
            && !self.live.values().any(Session::has_active_execution)
        {
            self.begin_exit(false);
        }
        let Some(started) = self.exit_started else {
            return false;
        };
        let show_force = started.elapsed() >= EXIT_GRACE;
        let mut targets = Vec::new();
        let mut ready = !self.upgrades.values().any(UpgradeFlow::has_pending_storage);
        for (plugin, candidate, session) in self.exit_sessions() {
            session.drain_for_app_exit();
            if !session.has_active_execution() {
                session.require_graceful_exit();
                session.request_stop();
            }
            if !session.exited_for_shutdown() {
                ready = false;
                if show_force
                    && let Some(target) =
                        session.inspect_exit(|s| ExitTarget::for_session(plugin, candidate, s))
                {
                    targets.push(target);
                }
            } else if !candidate {
                // A worker may finish between the catalogue poll and this pass. Deliver
                // the final snapshot before finishing or asking about unsaved history.
                ready &= session.inspect_exit(|s| {
                    self.state.sessions.get(plugin).is_some_and(|seen| {
                        seen.runtime_id == s.runtime_id
                            && seen.revision == s.revision
                            && (!self.history_retries.contains_key(plugin)
                                || self
                                    .state
                                    .activity
                                    .exit_history_errors
                                    .sessions
                                    .get(plugin)
                                    .is_some_and(|error| error.matches(s)))
                    })
                });
            }
        }
        // The UI sends the barrier acknowledgement after its channel receipts.
        // This also orders a manual retry already completing when exit was requested.
        let barrier = ready.then_some(self.feedback_sequence);
        ready &= ui_closed
            || (self.exit_feedback_ack == barrier && self.state.activity.feedback.is_empty());
        let errors = &self.state.activity.exit_history_errors;
        ready &= ui_closed || self.pending_feedback.is_empty() || errors.receipts.is_some();
        let needs_history_decision = ready && !errors.is_empty();
        ready &= errors.is_empty() || ui_closed || errors == &self.skipped_exit_history;
        let delayed = (show_force || needs_history_decision) && !ready;
        let changed = self.state.activity.exit_feedback_barrier != barrier
            || self.state.activity.exit_history_decision != needs_history_decision
            || self.state.activity.exit_targets != targets
            || self.state.activity.exit_ready != ready
            || self.state.activity.exit_delayed != delayed;
        self.state.activity.exit_feedback_barrier = barrier;
        self.state.activity.exit_history_decision = needs_history_decision;
        self.state.activity.exit_delayed = delayed;
        self.state.activity.exit_targets = targets;
        self.state.activity.exit_ready = ready;
        changed
    }

    pub(super) fn resolve_exit_history(
        &mut self,
        catalog: &Catalog,
        discard: Option<ExitHistoryErrors>,
    ) -> Result<String, String> {
        let activity = &mut self.state.activity;
        if !activity.exit_history_decision || activity.exit_history_errors.is_empty() {
            return Err(lesportal_ui::zh!("host.task.exitHistoryChanged").into());
        }
        if let Some(expected) = discard {
            if expected != activity.exit_history_errors {
                return Err(lesportal_ui::zh!("host.task.exitHistoryChanged").into());
            }
            for plugin in expected.sessions.keys() {
                host_log(format_args!(
                    "event=exit_unsaved_history_confirmed plugin_id={plugin}"
                ));
            }
            if let Some(error) = &expected.receipts {
                host_log(format_args!(
                    "event=exit_unsaved_feedback_confirmed count={}",
                    error.count
                ));
                self.pending_feedback.clear();
            }
            self.skipped_exit_history = expected;
            return Ok(lesportal_ui::zh!("host.task.exitWithoutHistory").into());
        }
        activity
            .exit_history_errors
            .sessions
            .retain(|plugin, failure| {
                let snapshot = &self.state.sessions[plugin];
                match catalog.observe_executions(plugin, snapshot) {
                    Ok(()) => {
                        self.history_retries.remove(plugin);
                        false
                    }
                    Err(error) => {
                        *failure = ExitHistoryError::new(snapshot, error.to_string());
                        true
                    }
                }
            });
        self.flush_feedback(catalog, false)
            .map_err(|error| error.to_string())?;
        Ok(lesportal_ui::zh!("host.task.retryExitHistory").into())
    }

    pub(super) fn force_exit_process(&mut self, target: ExitTarget) -> Result<String, String> {
        if self.exit_started.is_none() || !self.state.activity.exit_targets.contains(&target) {
            return Err(lesportal_ui::zh!("host.task.exitTargetChanged").into());
        }
        let session = if target.candidate {
            self.upgrades
                .get_mut(&target.plugin)
                .and_then(|flow| flow.candidate.as_mut())
        } else {
            self.live.get_mut(&target.plugin)
        }
        .ok_or(lesportal_ui::zh!("host.task.exitTargetChanged"))?;
        if session.exited_for_shutdown()
            || session
                .inspect_exit(|s| ExitTarget::for_session(&target.plugin, target.candidate, s))
                .as_ref()
                != Some(&target)
        {
            return Err(lesportal_ui::zh!("host.task.exitTargetChanged").into());
        }
        session.request_task_force_stop(target.revision, target.affected.clone(), || {
            host_log(format_args!(
                "event=exit_force_confirmed plugin_id={} runtime_id={} pid={} affected={:?}",
                target.plugin, target.runtime, target.pid, target.affected
            ));
        })?;
        session.inspect_exit(|s| match &s.force_stop {
            Some(ForceStopState::Failed(error)) => Err(error.clone()),
            _ => Ok(lesportal_ui::zh!("host.task.exitForceRequested").into()),
        })
    }

    pub(super) fn end_system_session(
        mut self,
        catalog: Catalog,
        updates: &async_channel::Sender<Arc<LibraryState>>,
    ) -> io::Result<()> {
        let deadline = Instant::now() + EXIT_GRACE * 2 + Duration::from_secs(1);
        for (_, _, session) in self.exit_sessions() {
            session.set_background(false);
            session.request_system_stop();
        }
        self.state.activity.closing = true;
        self.state.activity.exit_ready = true;
        self.state.revision += 1;
        let _ = updates.force_send(self.view_snapshot());
        // Give all sessions the same deadline. A blocked filesystem/SQLite or
        // upgrade worker must not extend Windows logoff by a timeout per plugin.
        let cleanup = thread::Builder::new()
            .name("system-session-cleanup".into())
            .spawn(move || {
                for id in self.live.keys() {
                    self.diagnostics.host(id, "SYSTEM_SESSION_ENDING");
                }
                self.finish_sessions(&catalog, Some(deadline))
            })?;
        while !cleanup.is_finished() {
            if Instant::now() >= deadline {
                host_log(format_args!("event=system_shutdown_deadline"));
                return Ok(());
            }
            thread::sleep(Duration::from_millis(25));
        }
        cleanup
            .join()
            .map_err(|_| io::Error::other("关机会话清理线程异常退出"))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::activity::FeedbackChannel;

    #[test]
    fn normal_exit_requires_ui_ack_and_saved_feedback() {
        let mut library = Library::default();
        library.begin_exit(false);
        library.feedback_sequence = 8;
        library.advance_exit(false);
        assert_eq!(library.state.activity.exit_feedback_barrier, Some(8));
        assert!(!library.state.activity.exit_ready);

        library.pending_feedback.insert(
            ("run".into(), FeedbackChannel::Window),
            crate::catalog::activity::FeedbackStatus::Retryable,
        );
        library.exit_feedback_ack = Some(8);
        library.advance_exit(false);
        assert!(!library.state.activity.exit_ready);

        library.state.activity.exit_history_errors.receipts = Some(ExitFeedbackError {
            revision: 1,
            count: 1,
            message: "database is locked".into(),
        });
        library.advance_exit(false);
        assert!(library.state.activity.exit_history_decision);
        assert!(!library.state.activity.exit_ready);

        library.pending_feedback.clear();
        library.state.activity.exit_history_errors.receipts = None;
        library.advance_exit(false);
        assert!(library.state.activity.exit_ready);
    }
}
