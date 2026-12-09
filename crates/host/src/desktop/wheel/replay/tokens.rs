const MAX_REPAIRS: usize = 16;

#[derive(Clone, Copy)]
struct Pair {
    time: u32,
    gesture: usize,
    trace: usize,
    generation: usize,
    activity: usize,
}

#[derive(Clone, Copy)]
struct Repair {
    token: u32,
    gesture: usize,
    trace: usize,
    generation: usize,
    move_activity: Option<usize>,
    up_seen: bool,
    up_allowed: bool,
    pair_time: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ButtonRoute {
    Forward,
    Suppress,
    Superseded(usize),
    PairSuperseded(usize),
}

pub(super) struct Tags {
    ordinary: u32,
    issued: u64,
    pending: Option<Pair>,
    admitted: Option<Pair>,
    repairs: Vec<Repair>,
}

impl Default for Tags {
    fn default() -> Self {
        Self {
            ordinary: candidate(),
            issued: 0,
            pending: None,
            admitted: None,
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
            if self.trace_id(token, 0).is_none() {
                return token;
            }
        }
    }

    pub(super) fn normal(
        &mut self,
        gesture: usize,
        trace: usize,
        generation: usize,
        activity: usize,
        now_ms: u64,
    ) -> (u32, u32) {
        // MOUSEINPUT.time and MSLLHOOKSTRUCT.time describe the same event.
        // Disambiguate submissions within one clock tick. Zero requests a
        // system-chosen timestamp and must be skipped, including at rollover.
        self.issued = now_ms.max(self.issued + 1);
        if self.issued as u32 == 0 {
            self.issued += 1;
        }
        let time = self.issued as u32;
        self.pending = Some(Pair {
            time,
            gesture,
            trace,
            generation,
            activity,
        });
        (self.ordinary, time)
    }

    pub(super) fn repair(
        &mut self,
        gesture: usize,
        trace: usize,
        generation: usize,
        move_activity: Option<usize>,
        pair_time: u32,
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
            up_allowed: false,
            pair_time,
        });
        Some(token)
    }

    pub(super) fn trace_id(&self, token: u32, time: u32) -> Option<usize> {
        if token == self.ordinary {
            // Even a retired submission must remain recognizable so its late
            // events are swallowed instead of being treated as foreign input.
            return Some(
                self.pending
                    .filter(|pair| pair.time == time)
                    .or_else(|| self.admitted.filter(|pair| pair.time == time))
                    .map_or(0, |pair| pair.trace),
            );
        }
        self.repairs
            .iter()
            .find(|p| p.token == token)
            .map(|p| p.trace)
    }

    fn admit(&mut self, time: u32, generation: usize, activity: usize) -> ButtonRoute {
        let Some(pair) = self.pending.filter(|pair| pair.time == time) else {
            return ButtonRoute::Suppress;
        };
        if pair.generation != generation || pair.activity != activity {
            self.pending = None;
            return ButtonRoute::PairSuperseded(pair.gesture);
        }
        ButtonRoute::Forward
    }

    pub(super) fn move_route(
        &mut self,
        token: u32,
        time: u32,
        generation: usize,
        activity: usize,
    ) -> ButtonRoute {
        if token == self.ordinary {
            return self.admit(time, generation, activity);
        }
        let Some(index) = self.repairs.iter().position(|p| p.token == token) else {
            return ButtonRoute::Suppress;
        };
        let repair = &mut self.repairs[index];
        let expected = repair.move_activity.take();
        let allow = repair.generation == generation
            && expected == Some(activity)
            && (repair.up_allowed
                || self
                    .admitted
                    .is_some_and(|pair| pair.time == repair.pair_time));
        if repair.up_seen {
            self.repairs.swap_remove(index);
        }
        if allow {
            ButtonRoute::Forward
        } else {
            ButtonRoute::Suppress
        }
    }

    pub(super) fn route(
        &mut self,
        token: u32,
        down: bool,
        time: u32,
        generation: usize,
        activity: usize,
    ) -> ButtonRoute {
        if token == self.ordinary {
            if down {
                let result = self.admit(time, generation, activity);
                if result == ButtonRoute::Forward {
                    self.admitted = self.pending;
                }
                return result;
            }
            // Capture and foreground may change as a result of DOWN. Finish
            // its UP even if the pending submission has since been replaced.
            return if self.admitted.is_some_and(|pair| pair.time == time) {
                self.admitted = None;
                ButtonRoute::Forward
            } else {
                ButtonRoute::Suppress
            };
        }
        let Some(index) = self.repairs.iter().position(|p| p.token == token) else {
            return ButtonRoute::Suppress;
        };
        let repair = &mut self.repairs[index];
        if down || repair.up_seen {
            return ButtonRoute::Suppress;
        }
        let route = if repair.generation == generation
            && self
                .admitted
                .is_some_and(|pair| pair.time == repair.pair_time)
        {
            self.admitted = None;
            ButtonRoute::Forward
        } else if repair.generation == generation {
            // Its corresponding DOWN was not admitted. Discard both the
            // compensating UP and any MOVE bundled with it.
            ButtonRoute::Suppress
        } else {
            ButtonRoute::Superseded(repair.gesture)
        };
        repair.up_seen = true;
        repair.up_allowed = route == ButtonRoute::Forward;
        if repair.move_activity.is_none() {
            self.repairs.swap_remove(index);
        }
        route
    }

    pub(super) fn cancel_repair(&mut self, token: u32) {
        self.repairs.retain(|p| p.token != token);
    }
}
