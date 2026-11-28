use super::{MouseRecipient, RightOwner};

pub(super) type ReleasePost = Box<dyn FnOnce() -> bool + Send>;

pub(super) const MAX_OUTSTANDING: usize = 16;

pub(super) struct NativePair {
    pub token: u32,
    pub trace_id: usize,
    pub recipient: MouseRecipient,
    pub down: Option<bool>,
    pub forwarded_down: bool,
    pub up: Option<bool>,
}

impl NativePair {
    pub fn awaiting_down_ack(&self) -> bool {
        self.down == Some(true) && !self.forwarded_down
    }
}

struct LatePair {
    token: u32,
    trace_id: usize,
    recipient: MouseRecipient,
    missing_down: bool,
    missing_up: bool,
    awaiting_down_ack: bool,
    forwarded_down: bool,
    release: Option<ReleasePost>,
}

#[derive(Default)]
pub(super) struct NativeQueue {
    pub active: Option<NativePair>,
    late: Vec<LatePair>,
}

impl NativeQueue {
    // An accepted event can outlive the hook wait. Keep its tag reserved until
    // every outstanding endpoint arrives; a full queue uses directed delivery.
    pub fn can_insert(&self) -> bool {
        self.active.is_none() && self.late.len() < MAX_OUTSTANDING
    }

    pub fn trace_id(&self, token: u32) -> Option<usize> {
        if let Some(pair) = &self.active
            && pair.token == token
        {
            return Some(pair.trace_id);
        }
        self.late
            .iter()
            .find(|p| p.token == token)
            .map(|p| p.trace_id)
    }

    pub fn retire(
        &mut self,
        inserted: u32,
        up_queued: bool,
        release: &mut Option<ReleasePost>,
    ) -> NativePair {
        let pair = self.active.take().expect("active native replay");
        let missing_down = inserted > 0 && pair.down.is_none();
        let missing_up = up_queued && pair.up.is_none();
        let awaiting_down_ack = pair.awaiting_down_ack();
        if missing_down || missing_up || awaiting_down_ack {
            self.late.push(LatePair {
                token: pair.token,
                trace_id: pair.trace_id,
                recipient: pair.recipient,
                missing_down,
                missing_up,
                awaiting_down_ack,
                forwarded_down: pair.forwarded_down,
                release: release.take(),
            });
        }
        pair
    }

    pub fn route_late(
        &mut self,
        token: u32,
        down: bool,
        recipient: Option<MouseRecipient>,
        owner: &mut RightOwner,
    ) -> bool {
        let Some(index) = self.late.iter().position(|p| p.token == token) else {
            return false;
        };
        let pair = &mut self.late[index];
        let missing = if down {
            &mut pair.missing_down
        } else {
            &mut pair.missing_up
        };
        let expected = std::mem::take(missing);
        let allowed = expected
            && !down
            && pair.forwarded_down
            && recipient == Some(pair.recipient)
            && *owner == RightOwner::Replay(token, pair.recipient);
        if allowed {
            *owner = RightOwner::Released;
            pair.release = None;
        }
        self.finish_late(index, owner);
        allowed
    }

    pub fn acknowledge_late(&mut self, token: u32, forwarded: bool, owner: &mut RightOwner) {
        if let Some(index) = self
            .late
            .iter()
            .position(|p| p.token == token && p.awaiting_down_ack)
        {
            self.late[index].awaiting_down_ack = false;
            self.late[index].forwarded_down = forwarded;
            self.finish_late(index, owner);
        }
    }

    fn finish_late(&mut self, index: usize, owner: &mut RightOwner) {
        let pair = &self.late[index];
        if pair.missing_down || pair.missing_up || pair.awaiting_down_ack {
            return;
        }
        let pair = self.late.swap_remove(index);
        if pair.forwarded_down
            && *owner == RightOwner::Replay(pair.token, pair.recipient)
            && let Some(post) = pair.release
        {
            // Hit testing was prepared on the worker; this only posts the validated UP.
            post();
            *owner = RightOwner::Released;
        }
    }
}
