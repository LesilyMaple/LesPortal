use super::*;
use super::{activity::ActivityState, feedback::FeedbackReceipts};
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

// Only the manager changes phase. The activity fields are a projection for
// snapshot readers, including the UI and selection permission checks.
#[derive(Clone, Copy, Default)]
enum ExitPhase {
    #[default]
    Running,
    Choosing,
    Draining {
        since: Instant,
    },
    SystemEnding,
}

#[derive(Default)]
pub(super) struct ExitControl {
    phase: ExitPhase,
    feedback_ack: Option<u64>,
    confirmed_history: Option<ExitHistoryErrors>,
}

impl ExitControl {
    pub(super) fn is_closing(&self) -> bool {
        !matches!(self.phase, ExitPhase::Running)
    }

    pub(super) fn is_choosing(&self) -> bool {
        matches!(self.phase, ExitPhase::Choosing)
    }

    pub(super) fn is_draining(&self) -> bool {
        matches!(self.phase, ExitPhase::Draining { .. })
    }

    fn set_phase(&mut self, phase: ExitPhase, activity: &mut ActivityState) {
        self.phase = phase;
        activity.closing = self.is_closing();
        activity.choosing_exit = self.is_choosing();
    }

    pub(super) fn request(&mut self, activity: &mut ActivityState) {
        if !self.is_closing() {
            self.set_phase(ExitPhase::Choosing, activity);
            activity.prompt = None;
        }
    }

    pub(super) fn keep_running(&mut self, activity: &mut ActivityState) {
        if self.is_choosing() {
            self.set_phase(ExitPhase::Running, activity);
        }
    }

    fn begin(&mut self, activity: &mut ActivityState) {
        // Close can follow BeginExit. Never restart the grace period.
        if matches!(self.phase, ExitPhase::Running | ExitPhase::Choosing) {
            self.set_phase(
                ExitPhase::Draining {
                    since: Instant::now(),
                },
                activity,
            );
        }
        activity.prompt = None;
    }

    fn system_ending(&mut self, activity: &mut ActivityState) {
        self.set_phase(ExitPhase::SystemEnding, activity);
        self.confirmed_history = None;
        activity.exit_ready = true;
    }

    pub(super) fn acknowledge_feedback(&mut self, activity: &ActivityState, through: u64) -> bool {
        if activity.exit_feedback_barrier != Some(through) || self.feedback_ack == Some(through) {
            return false;
        }
        self.feedback_ack = Some(through);
        true
    }

    fn confirm_history(
        &mut self,
        activity: &ActivityState,
        expected: ExitHistoryErrors,
    ) -> Result<(), String> {
        if expected != activity.exit_history_errors {
            return Err(lesportal_ui::zh!("host.task.exitHistoryChanged").into());
        }
        // The next cycle rechecks all exit conditions before discarding anything.
        self.confirmed_history = Some(expected);
        Ok(())
    }

    pub(super) fn holds_receipts(&self, error: Option<&ExitFeedbackError>) -> bool {
        error.is_some()
            && self
                .confirmed_history
                .as_ref()
                .and_then(|c| c.receipts.as_ref())
                == error
    }

    pub(super) fn confirmed_session(&self, plugin: &str) -> Option<&ExitHistoryError> {
        self.confirmed_history.as_ref()?.sessions.get(plugin)
    }

    fn settle(
        &mut self,
        activity: &mut ActivityState,
        receipts: &mut FeedbackReceipts,
        barrier: Option<u64>,
        ui_closed: bool,
        show_force: bool,
        targets: Vec<ExitTarget>,
    ) -> bool {
        // The UI sends the barrier acknowledgement after its channel receipts.
        // This also orders a manual retry already completing when exit was requested.
        let errors = &activity.exit_history_errors;
        let drained = barrier.is_some()
            && (ui_closed || (self.feedback_ack == barrier && activity.feedback.is_empty()))
            && (ui_closed || receipts.is_empty() || errors.receipts.is_some());
        let needs_history_decision = drained && !errors.is_empty();
        // A confirmation is valid for this pass only. A new session revision,
        // receipt batch or incomplete barrier must leave the old data retryable.
        let discard =
            needs_history_decision && !ui_closed && self.confirmed_history.as_ref() == Some(errors);
        if discard {
            for plugin in errors.sessions.keys() {
                host_log(format_args!(
                    "event=exit_unsaved_history_confirmed plugin_id={plugin}"
                ));
            }
            if let Some(error) = &errors.receipts {
                host_log(format_args!(
                    "event=exit_unsaved_feedback_confirmed count={}",
                    error.count
                ));
                receipts.discard_confirmed();
            }
        } else {
            self.confirmed_history = None;
        }
        let ready = drained && (errors.is_empty() || ui_closed || discard);
        let delayed = (show_force || needs_history_decision) && !ready;
        let changed = activity.exit_feedback_barrier != barrier
            || activity.exit_history_decision != needs_history_decision
            || activity.exit_targets != targets
            || activity.exit_ready != ready
            || activity.exit_delayed != delayed;
        activity.exit_feedback_barrier = barrier;
        activity.exit_history_decision = needs_history_decision;
        activity.exit_delayed = delayed;
        activity.exit_targets = targets;
        activity.exit_ready = ready;
        changed
    }
}

impl Library {
    pub(super) fn begin_exit(&mut self, cancel_tasks: bool) {
        self.exit.begin(&mut self.state.activity);
        self.stop_official_updates();
        if cancel_tasks {
            self.cancel_all_ai();
        }
        for session in self.live.values() {
            session.drain_for_app_exit();
            if cancel_tasks {
                for task in session
                    .snapshot()
                    .executions
                    .into_iter()
                    .filter(|e| e.state.active())
                {
                    // 不支持安全取消的任务仍按等待策略收尾。
                    let _ = session.cancel(&task.id);
                }
            }
        }
    }

    fn exit_sessions(&self) -> impl Iterator<Item = (&String, bool, &Session)> {
        self.live
            .iter()
            .map(|(id, session)| (id, false, session))
            .chain(self.upgrades.iter().filter_map(|(id, flow)| {
                flow.candidate.as_ref().map(|session| (id, true, session))
            }))
    }

    pub(super) fn advance_exit(&mut self, ui_closed: bool) -> bool {
        let begin = self.exit.is_choosing()
            && self.state.ai_running == 0
            && !self.live.values().any(Session::has_active_execution);
        if begin {
            self.begin_exit(false);
        }
        let ExitPhase::Draining { since } = self.exit.phase else {
            return false;
        };
        let show_force = since.elapsed() >= EXIT_GRACE;
        let mut targets = Vec::new();
        let mut ready = self.state.ai_running == 0
            && !self.upgrades.values().any(UpgradeFlow::has_pending_storage);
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
                            && (!self.history.retry_pending(plugin)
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
        let barrier = ready.then_some(self.completion.sequence());
        let changed = self.exit.settle(
            &mut self.state.activity,
            &mut self.feedback_receipts,
            barrier,
            ui_closed,
            show_force,
            targets,
        );
        begin || changed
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
            self.exit.confirm_history(activity, expected)?;
            return Ok(lesportal_ui::zh!("host.task.exitWithoutHistory").into());
        }
        self.history.retry_exit(
            catalog,
            &self.state.sessions,
            &mut activity.exit_history_errors.sessions,
        );
        self.feedback_receipts
            .flush(catalog, &mut activity.exit_history_errors.receipts, false)
            .map_err(|error| error.to_string())?;
        Ok(lesportal_ui::zh!("host.task.retryExitHistory").into())
    }

    pub(super) fn force_exit_process(&mut self, target: ExitTarget) -> Result<String, String> {
        if !self.exit.is_draining() || !self.state.activity.exit_targets.contains(&target) {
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
        self.exit.system_ending(&mut self.state.activity);
        self.publish_system_exit(updates);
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
        library.completion = CompletionTracker::with_sequence(8);
        library.advance_exit(false);
        assert_eq!(library.state.activity.exit_feedback_barrier, Some(8));
        assert!(!library.state.activity.exit_ready);

        library.feedback_receipts.record(
            "run".into(),
            FeedbackChannel::Window,
            crate::catalog::activity::FeedbackStatus::Retryable,
            &mut library.state.activity.exit_history_errors.receipts,
        );
        library
            .exit
            .acknowledge_feedback(&library.state.activity, 8);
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

        library.feedback_receipts.discard_confirmed();
        library.state.activity.exit_history_errors.receipts = None;
        library.advance_exit(false);
        assert!(library.state.activity.exit_ready);
    }
}
