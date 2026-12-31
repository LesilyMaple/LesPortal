//! Automatic recovery is owned by the manager. A budget belongs to one
//! installed image, while a storage retry belongs to a specific generation.
use super::{
    Catalog, Duration, ForceStopState, InstalledPackage, Library, LibraryState, RuntimeState,
    SessionPhase, SessionSnapshot, host_log,
};
use std::{
    collections::{BTreeMap, VecDeque},
    time::Instant,
};

#[derive(Default)]
pub(in crate::library) struct RecoveryState {
    hashes: BTreeMap<String, String>,
    pub(super) attempts: BTreeMap<String, VecDeque<Instant>>,
    pub(super) retries: BTreeMap<String, RecoveryRetry>,
}

pub(super) struct RecoveryRetry {
    generation: u64,
    pub(super) at: Instant,
    pub(super) pause: bool,
}

const RECOVERY_WINDOW: Duration = Duration::from_secs(60);
const RESTART_LIMIT: usize = 2;

enum RecoveryDecision {
    Wait,
    Pause,
    Restart,
}

impl RecoveryState {
    fn bind_image(&mut self, id: &str, hash: &str) -> bool {
        if self.hashes.get(id).is_some_and(|current| current == hash) {
            return false;
        }
        self.forget(id);
        self.hashes.insert(id.to_owned(), hash.to_owned());
        true
    }

    fn exhausted(&self, id: &str, now: Instant) -> bool {
        self.attempts.get(id).is_some_and(|attempts| {
            attempts
                .iter()
                .rev()
                .take(RESTART_LIMIT)
                .filter(|t| now.saturating_duration_since(**t) < RECOVERY_WINDOW)
                .count()
                == RESTART_LIMIT
        })
    }

    fn decision(
        &mut self,
        id: &str,
        generation: u64,
        forced: bool,
        previous: Option<RecoveryRetry>,
        now: Instant,
    ) -> RecoveryDecision {
        let pending_pause = match previous.filter(|retry| retry.generation == generation) {
            Some(retry) if retry.at > now => {
                self.retries.insert(id.into(), retry);
                return RecoveryDecision::Wait;
            }
            Some(retry) => retry.pause,
            None => false,
        };
        self.attempts
            .entry(id.into())
            .or_default()
            .retain(|t| now.saturating_duration_since(*t) < RECOVERY_WINDOW);
        if pending_pause || forced || self.exhausted(id, now) {
            RecoveryDecision::Pause
        } else {
            RecoveryDecision::Restart
        }
    }

    fn charge_restart(&mut self, id: &str, now: Instant) -> usize {
        let attempts = self.attempts.entry(id.into()).or_default();
        attempts.push_back(now);
        attempts.len()
    }

    fn schedule(&mut self, id: &str, generation: u64, at: Instant, pause: bool) {
        self.retries.insert(
            id.to_owned(),
            RecoveryRetry {
                generation,
                at,
                pause,
            },
        );
    }

    pub(super) fn pending_pause(&self, id: &str, hash: &str, generation: u64) -> bool {
        self.hashes.get(id).is_some_and(|h| h == hash)
            && self
                .retries
                .get(id)
                .is_some_and(|retry| retry.pause && retry.generation == generation)
    }

    // Dependency retirement and upgrade registration precede ordinary recovery.
    // Leave the old generation intact until its pause has been dealt with.
    pub(in crate::library) fn defer_for_recovery(
        &mut self,
        state: &LibraryState,
        id: &str,
        snapshot: &SessionSnapshot,
        finished: bool,
        was_draining: bool,
    ) -> bool {
        let Some(package) = state
            .packages
            .iter()
            .find(|p| p.manifest.plugin_id == id && state.maintains_runtime(p))
        else {
            return false;
        };
        let hash = &package.content_hash;
        let generation = snapshot.generation;
        if self.pending_pause(id, hash, generation) || snapshot.entrypoint_rejected {
            return true;
        }
        let task_force = snapshot.task_force_result();
        let now = Instant::now();
        let exhausted =
            !was_draining && self.hashes.get(id) == Some(hash) && self.exhausted(id, now);
        if !finished {
            // A denied termination can leave the worker running. Keep the normal
            // upgrade and force-stop options available for a live process.
            return (exhausted
                && matches!(
                    snapshot.phase,
                    SessionPhase::Failed(_) | SessionPhase::Exited { .. }
                )
                && !snapshot.unresolved_process_alive)
                || matches!(
                    task_force,
                    Some(
                        ForceStopState::Requested
                            | ForceStopState::Stopped
                            | ForceStopState::Exited
                    )
                );
        }
        // An intentional dependency drain is not a failed restart.
        if task_force.is_none() && !exhausted {
            return false;
        }
        self.bind_image(id, hash);
        self.schedule(id, generation, now, true);
        true
    }

    pub(in crate::library) fn forget(&mut self, id: &str) {
        self.hashes.remove(id);
        self.attempts.remove(id);
        self.retries.remove(id);
    }

    pub(in crate::library) fn deadlines(&self) -> impl Iterator<Item = &Instant> {
        self.retries.values().map(|retry| &retry.at)
    }

    pub(in crate::library) fn refresh(
        &mut self,
        state: &mut RuntimeState,
        packages: &[InstalledPackage],
        choices: BTreeMap<(String, String), String>,
    ) {
        self.hashes.retain(|id, hash| {
            packages
                .iter()
                .any(|p| p.manifest.plugin_id == *id && p.content_hash == *hash)
        });
        self.attempts.retain(|id, _| self.hashes.contains_key(id));
        self.retries.retain(|id, _| self.hashes.contains_key(id));
        // A rejected entrypoint or non-retryable storage error may have no durable
        // pause flag. A settings refresh or rollback must not lift that block.
        state.blocked.retain(|id| self.hashes.contains_key(id));
        state
            .blocked
            .extend(choices.iter().filter_map(|((id, key), value)| {
                (key == "recoveryPaused" && value == "true").then(|| id.clone())
            }));
        state.choices = choices;
    }
}

impl Library {
    pub(in crate::library) fn reset_runtime_failures(
        &mut self,
        catalog: &Catalog,
        id: &str,
    ) -> Result<(), String> {
        if self.state.runtime.blocked.contains(id) {
            catalog.set_runtime_choice(id, "recoveryPaused", "false")?;
            self.state
                .runtime
                .choices
                .remove(&(id.into(), "recoveryPaused".into()));
        }
        self.recovery.forget(id);
        self.state.runtime.blocked.remove(id);
        self.state.issues.remove(id);
        self.state.runtime.force_review.remove(id);
        Ok(())
    }

    pub(super) fn advance_recovery(
        &mut self,
        catalog: &Catalog,
        failed: Vec<(String, String)>,
    ) -> bool {
        // Choosing exit suspends deadlines without cancelling a pause. On resume,
        // only the same eligible installation and generation can use its retry.
        if self.exit.is_choosing() {
            return false;
        }
        let mut changed = false;
        let mut retries = std::mem::take(&mut self.recovery.retries);
        for (id, hash) in failed {
            let previous = if self.recovery.bind_image(&id, &hash) {
                None
            } else {
                retries.remove(&id)
            };
            changed |= self.recover_runtime(catalog, &id, previous, Instant::now());
        }
        changed
    }

    fn recover_runtime(
        &mut self,
        catalog: &Catalog,
        id: &str,
        previous: Option<RecoveryRetry>,
        now: Instant,
    ) -> bool {
        if let Some(error) = self.live[id].inspect_exit(|s| match &s.phase {
            SessionPhase::Failed(reason) if s.entrypoint_rejected => Some(reason.clone()),
            _ => None,
        }) {
            self.state.runtime.blocked.insert(id.into());
            self.state.issues.insert(id.into(), error);
            return true;
        }
        let (generation, forced) =
            self.live[id].inspect_exit(|s| (s.generation, s.force_stop.is_some()));
        let pause = match self
            .recovery
            .decision(id, generation, forced, previous, now)
        {
            RecoveryDecision::Wait => return false,
            RecoveryDecision::Pause => true,
            RecoveryDecision::Restart => false,
        };
        let result = if pause {
            catalog
                .set_runtime_choice_with_timeout(id, "recoveryPaused", "true", Duration::ZERO)
                .map(|()| {
                    self.state.runtime.blocked.insert(id.into());
                    self.state
                        .runtime
                        .choices
                        .insert((id.into(), "recoveryPaused".into()), "true".into());
                    self.state.issues.insert(
                        id.into(),
                        "运行实例已停止，自动恢复已暂停。可重新启用以人工恢复。".into(),
                    );
                })
        } else {
            self.restart_after_archive(catalog, id, now)
        };
        if let Err(error) = result {
            if crate::catalog::storage_busy(error.as_ref()) {
                self.recovery
                    .schedule(id, generation, now + Duration::from_secs(1), pause);
                return false;
            }
            self.state.runtime.blocked.insert(id.into());
            self.state.issues.insert(id.into(), error.to_string());
        }
        true
    }

    fn restart_after_archive(
        &mut self,
        catalog: &Catalog,
        id: &str,
        now: Instant,
    ) -> crate::catalog::CatalogResult<()> {
        if let Some(issue) = self.state.dependency_issue(id) {
            return Err(issue.into());
        }
        // Complete both fallible storage operations before retiring the session or spending a restart.
        let package = self.archive_preparing(id, || catalog.prepare_session(id, Duration::ZERO))?;
        let attempt = self.recovery.charge_restart(id, now);
        host_log(format_args!(
            "event=runtime_restart plugin_id={id} attempt={}",
            attempt
        ));
        self.start_session(id, package)?;
        Ok(())
    }
}
