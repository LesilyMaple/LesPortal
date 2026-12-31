use super::{LibraryState, SelectionTrigger};
use std::{
    sync::{Arc, Condvar, Mutex, Weak},
    time::Instant,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Ready,
    Updating,
    Revoked,
}

#[derive(Debug)]
struct Gate {
    phase: Mutex<Phase>,
    settled: Condvar,
}

impl Gate {
    fn set(&self, next: Phase) {
        let mut phase = self.phase.lock().unwrap();
        if *phase != Phase::Revoked && *phase != next {
            *phase = next;
            self.settled.notify_all();
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SelectionPermit(Arc<Gate>);

impl SelectionPermit {
    // This local check is the start of the authorized read. The manager never
    // holds this mutex across a state change, nor does the reader hold it in UIA.
    pub(crate) fn ready_now(&self) -> bool {
        self.0
            .phase
            .try_lock()
            .is_ok_and(|phase| *phase == Phase::Ready)
    }

    pub(crate) fn wait_ready(&self, deadline: Instant) -> Result<bool, String> {
        let phase = self.0.phase.lock().unwrap();
        let (phase, _) = self
            .0
            .settled
            .wait_timeout_while(
                phase,
                deadline.saturating_duration_since(Instant::now()),
                |phase| *phase == Phase::Updating,
            )
            .unwrap();
        if Instant::now() >= deadline {
            return Err(lesportal_ui::zh!("context.timedOut").into());
        }
        Ok(*phase == Phase::Ready)
    }
}

#[derive(Default)]
pub(super) struct SelectionPermits(Vec<(SelectionTrigger, Weak<Gate>)>);

impl SelectionPermits {
    pub fn issue(
        &mut self,
        state: &LibraryState,
        trigger: SelectionTrigger,
    ) -> Result<Option<SelectionPermit>, String> {
        if !trigger.selection_needed(state)? {
            return Ok(None);
        }
        self.0.retain(|(_, gate)| gate.strong_count() != 0);
        let gate = Arc::new(Gate {
            phase: Mutex::new(Phase::Ready),
            settled: Condvar::new(),
        });
        self.0.push((trigger, Arc::downgrade(&gate)));
        Ok(Some(SelectionPermit(gate)))
    }

    pub fn suspend(&mut self) {
        self.0.retain(|(_, gate)| {
            let Some(gate) = gate.upgrade() else {
                return false;
            };
            gate.set(Phase::Updating);
            true
        });
    }

    pub fn revalidate(&mut self, state: &LibraryState) {
        self.0.retain(|(trigger, gate)| {
            let Some(gate) = gate.upgrade() else {
                return false;
            };
            if trigger.selection_needed(state) == Ok(true) {
                gate.set(Phase::Ready);
                true
            } else {
                gate.set(Phase::Revoked);
                false
            }
        });
    }
}

impl Drop for SelectionPermits {
    fn drop(&mut self) {
        for (_, gate) in &self.0 {
            if let Some(gate) = gate.upgrade() {
                gate.set(Phase::Revoked);
            }
        }
    }
}
