use std::collections::VecDeque;

// Regular callbacks always pass. Only the exceptional standalone UP needs an
// exact outstanding registration until the hook sees it, even if it arrives late.
const MAX_REPAIRS: usize = 16;
const TRACED_CLICKS: usize = 64;

#[derive(Clone, Copy)]
struct Repair {
    token: u32,
    gesture: usize,
    trace: usize,
    generation: usize,
    move_activity: Option<usize>,
    up_seen: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ButtonRoute {
    Forward,
    Suppress,
    Superseded(usize),
}

pub(super) struct Tags {
    ordinary: u32,
    traced: VecDeque<(u32, usize)>,
    repairs: Vec<Repair>,
}

impl Default for Tags {
    fn default() -> Self {
        Self {
            ordinary: candidate(),
            traced: VecDeque::new(),
            repairs: Vec::new(),
        }
    }
}

fn candidate() -> u32 {
    loop {
        let token = uuid::Uuid::new_v4().as_fields().0;
        if token != 0 && token & 0xffff_ff00 != 0xff51_5700 {
            return token;
        }
    }
}

impl Tags {
    fn unused(&self) -> u32 {
        loop {
            let token = candidate();
            if self.trace_id(token).is_none() {
                return token;
            }
        }
    }

    pub(super) fn normal(&mut self, trace: usize) -> u32 {
        if trace == 0 {
            return self.ordinary;
        }
        let token = self.unused();
        if self.traced.len() == TRACED_CLICKS {
            self.traced.pop_front();
        }
        self.traced.push_back((token, trace));
        token
    }

    pub(super) fn repair(
        &mut self,
        gesture: usize,
        trace: usize,
        generation: usize,
        move_activity: Option<usize>,
    ) -> Option<u32> {
        if self.repairs.len() == MAX_REPAIRS {
            return None;
        }
        let token = self.unused();
        self.repairs.push(Repair {
            token,
            gesture,
            trace,
            generation,
            move_activity,
            up_seen: false,
        });
        Some(token)
    }

    pub(super) fn trace_id(&self, token: u32) -> Option<usize> {
        if token == self.ordinary {
            return Some(0);
        }
        self.repairs
            .iter()
            .find(|p| p.token == token)
            .map(|p| p.trace)
            .or_else(|| self.traced.iter().find(|p| p.0 == token).map(|p| p.1))
    }

    pub(super) fn allow_move(&mut self, token: u32, generation: usize, activity: usize) -> bool {
        let Some(index) = self.repairs.iter().position(|p| p.token == token) else {
            return true;
        };
        let repair = &mut self.repairs[index];
        let expected = repair.move_activity.take();
        let allow = repair.generation == generation && expected == Some(activity);
        if repair.up_seen {
            self.repairs.swap_remove(index);
        }
        allow
    }

    pub(super) fn route(&mut self, token: u32, down: bool, generation: usize) -> ButtonRoute {
        let Some(index) = self.repairs.iter().position(|p| p.token == token) else {
            return ButtonRoute::Forward;
        };
        let repair = &mut self.repairs[index];
        if down || repair.up_seen {
            return ButtonRoute::Suppress;
        }
        let route = if repair.generation == generation {
            ButtonRoute::Forward
        } else {
            ButtonRoute::Superseded(repair.gesture)
        };
        repair.up_seen = true;
        if repair.move_activity.is_none() {
            self.repairs.swap_remove(index);
        }
        route
    }

    pub(super) fn cancel_repair(&mut self, token: u32) {
        self.repairs.retain(|p| p.token != token);
    }
}
