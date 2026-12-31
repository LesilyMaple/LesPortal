//! The management thread pins results until history hands them off. Only the
//! presentation queue belongs to the published activity snapshot.
use super::{
    Execution, ExecutionState, InstalledPackage,
    activity::{ActivityState, FeedbackItem, FeedbackPlan},
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct CompletionTracker {
    pinned: BTreeSet<String>,
    // Only explicitly triggered root actions can require a passive failure hint.
    direct: BTreeSet<String>,
    frozen: BTreeMap<String, Option<FeedbackPlan>>,
    sequence: u64,
}

impl CompletionTracker {
    pub(super) fn at_capacity(&self, activity: &ActivityState) -> bool {
        self.pinned.len() + activity.feedback.len() >= 256
    }

    // The session must not evict these results when making room for a submission.
    pub(super) fn pinned(&self) -> &BTreeSet<String> {
        &self.pinned
    }

    pub(super) fn track(&mut self, execution: String) {
        self.pinned.insert(execution);
    }

    pub(super) fn mark_direct(&mut self, execution: &str) {
        self.direct.insert(execution.to_owned());
    }

    pub(super) fn sequence(&self) -> u64 {
        self.sequence
    }

    pub(super) fn freeze(
        &mut self,
        activity: &ActivityState,
        packages: &[InstalledPackage],
        plugin: &str,
        executions: &[Execution],
    ) {
        for execution in executions {
            if execution.state.active()
                || execution.state == ExecutionState::OutcomeUnknown
                || !self.pinned.contains(&execution.id)
                || self.frozen.contains_key(&execution.id)
            {
                continue;
            }
            if matches!(
                execution.state,
                ExecutionState::InteractionDismissed
                    | ExecutionState::Failed {
                        acknowledged: true,
                        ..
                    }
            ) {
                // The failure remains a failure in history. Only its automatic
                // presentation has already been handled at the source.
                self.frozen.insert(execution.id.clone(), None);
                continue;
            }
            let package = packages.iter().find(|p| p.manifest.plugin_id == plugin);
            let action = package.and_then(|p| {
                p.manifest
                    .actions
                    .iter()
                    .find(|a| a.action_id == execution.action_id)
            });
            let mode = activity.feedback_mode(plugin, action);
            let pref = activity.prefs.get(plugin);
            let notify = activity.notifications_enabled(plugin);
            let attention = self.direct.contains(&execution.id)
                && matches!(
                    execution.state,
                    ExecutionState::Failed { .. } | ExecutionState::Interrupted
                );
            let plan = (mode != "task" || notify || attention).then(|| FeedbackPlan {
                attention,
                permit: pref.map(|p| p.permit.clone()).unwrap_or_default(),
                package_scope: package.map(|p| (p.content_hash.clone(), p.source.clone())),
                mode,
                notify,
            });
            // Remember a task-only decision too: later settings cannot grant a new channel.
            self.frozen.insert(execution.id.clone(), plan);
        }
    }

    fn release(&mut self, execution: &str) {
        self.pinned.remove(execution);
        self.direct.remove(execution);
    }

    pub(super) fn handoff(
        &mut self,
        activity: &mut ActivityState,
        plugin: &str,
        executions: &[Execution],
    ) {
        for execution in executions {
            let Some(plan) = self.frozen.remove(&execution.id) else {
                continue;
            };
            self.release(&execution.id);
            if let Some(plan) = plan {
                self.sequence += 1;
                Arc::make_mut(&mut activity.feedback).push(FeedbackItem {
                    sequence: self.sequence,
                    plugin: plugin.to_owned(),
                    plan,
                    execution: execution.clone(),
                });
            }
        }
    }

    // OutcomeUnknown has no frozen plan. Only after successful retirement
    // can we release its tracking without losing a later force-stop result.
    pub(super) fn retire(
        &mut self,
        activity: &mut ActivityState,
        plugin: &str,
        executions: &[Execution],
    ) {
        self.handoff(activity, plugin, executions);
        for execution in executions {
            self.release(&execution.id);
        }
    }

    // Older results are still used to complete outstanding cross-plugin calls.
    pub(super) fn retain_archived(previous: &mut Vec<Execution>, executions: Vec<Execution>) {
        previous.extend(executions);
        if previous.len() > 100 {
            previous.drain(..previous.len() - 100);
        }
    }

    // Only IDs confirmed deleted by the catalog, never all candidates for a plugin.
    pub(super) fn discard_deleted(
        &mut self,
        activity: &mut ActivityState,
        deleted: &BTreeSet<String>,
    ) {
        for id in deleted {
            self.frozen.remove(id);
            self.release(id);
        }
        Arc::make_mut(&mut activity.feedback).retain(|f| !deleted.contains(&f.execution.id));
    }
}

#[cfg(test)]
impl CompletionTracker {
    pub(super) fn with_sequence(sequence: u64) -> Self {
        Self {
            sequence,
            ..Self::default()
        }
    }

    pub(super) fn has_frozen_plans(&self) -> bool {
        !self.frozen.is_empty()
    }
}
