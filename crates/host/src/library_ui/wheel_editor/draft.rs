use crate::catalog::wheel::{WheelBinding, WheelLayout};

#[derive(Clone)]
pub(super) struct DropPlan {
    pub scope: String,
    pub from: u8,
    pub to: u8,
    pub binding: WheelBinding,
    pub replaced: Option<WheelBinding>,
}

#[derive(Clone, Copy)]
pub(super) enum DropChoice {
    Move,
    Copy,
    Overwrite,
    Swap,
}

pub(super) struct Draft {
    pub saved: WheelLayout,
    pub layout: WheelLayout,
}

impl Draft {
    pub fn new(layout: &WheelLayout) -> Self {
        Self {
            saved: layout.clone(),
            layout: layout.clone(),
        }
    }

    pub fn dirty(&self) -> bool {
        self.layout.slots != self.saved.slots
    }

    /// Count stored overrides and global records, including an explicit empty application slot.
    pub fn changed_counts(&self) -> (usize, usize) {
        let mut slots = 0;
        let mut scopes = 0;
        let sources = self
            .saved
            .slots
            .keys()
            .chain(self.layout.slots.keys())
            .collect::<std::collections::BTreeSet<_>>();
        for scope in sources {
            let saved = self.saved.slots.get(scope);
            let working = self.layout.slots.get(scope);
            let count = (0..24)
                .filter(|slot| {
                    saved.and_then(|rows| rows.get(slot)) != working.and_then(|rows| rows.get(slot))
                })
                .count();
            slots += count;
            scopes += usize::from(count > 0);
        }
        (slots, scopes)
    }

    fn remove(&mut self, scope: &str, slot: u8) {
        if let Some(slots) = self.layout.slots.get_mut(scope) {
            slots.remove(&slot);
            if slots.is_empty() {
                self.layout.slots.remove(scope);
            }
        }
    }

    pub fn restore(&mut self, scope: &str, slot: u8) {
        if !scope.is_empty() {
            self.remove(scope, slot);
        }
    }

    pub fn set(&mut self, scope: &str, slot: u8, binding: Option<WheelBinding>) {
        if scope.is_empty() && binding.is_none() {
            self.remove(scope, slot);
        } else {
            // A local empty slot masks the global slot until the override is revoked.
            self.layout
                .slots
                .entry(scope.to_owned())
                .or_default()
                .insert(slot, binding);
        }
    }

    pub fn plan(&self, scope: &str, from: u8, to: u8, dragged: &WheelBinding) -> Option<DropPlan> {
        if from == to || self.layout.effective(scope, from).0 != Some(dragged) {
            return None;
        }
        Some(DropPlan {
            scope: scope.into(),
            from,
            to,
            binding: dragged.clone(),
            replaced: self.layout.effective(scope, to).0.cloned(),
        })
    }

    pub fn apply(&mut self, plan: &DropPlan, choice: DropChoice) {
        if self.layout.effective(&plan.scope, plan.from).0 != Some(&plan.binding)
            || self.layout.effective(&plan.scope, plan.to).0 != plan.replaced.as_ref()
        {
            return;
        }
        match (choice, &plan.replaced) {
            (DropChoice::Move, None) | (DropChoice::Overwrite, Some(_)) => {
                self.set(&plan.scope, plan.from, None)
            }
            (DropChoice::Copy, None) => {}
            (DropChoice::Swap, Some(old)) => self.set(&plan.scope, plan.from, Some(old.clone())),
            _ => return,
        }
        self.set(&plan.scope, plan.to, Some(plan.binding.clone()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::TargetId;

    fn config(id: &str) -> WheelBinding {
        WheelBinding {
            target: TargetId {
                plugin: "demo".into(),
                action: "echo".into(),
                config: Some(id.into()),
            },
            contract: "1".into(),
        }
    }

    #[test]
    fn wheel_draft_counts_stored_overrides_even_when_the_command_is_inherited() {
        let mut global = Draft::new(&WheelLayout::default());
        global.set("", 2, Some(config("first")));
        let mut draft = Draft::new(&global.layout);
        draft.set("edge.exe", 2, Some(config("first")));
        assert_eq!(draft.changed_counts(), (1, 1));
        draft.set("editor.exe", 3, None);
        assert_eq!(draft.changed_counts(), (2, 2));
        draft.restore("edge.exe", 2);
        draft.restore("editor.exe", 3);
        assert_eq!(draft.changed_counts(), (0, 0));
        draft.set("", 2, Some(config("second")));
        assert_eq!(draft.changed_counts(), (1, 1));
    }

    #[test]
    fn m4_editor_drop_and_discard_are_local_until_save() {
        let a = config("alpha");
        let b = config("beta");
        let mut initial = Draft::new(&WheelLayout::default());
        initial.set("", 0, Some(a.clone()));
        initial.set("", 23, Some(b.clone()));
        let saved = initial.layout;
        let mut draft = Draft::new(&saved);
        let scope = "notepad.exe";
        let plan = draft.plan(scope, 0, 8, &a).unwrap();
        assert!(!draft.dirty()); // cancelling a pending drop does not write
        draft.apply(&plan, DropChoice::Move);
        assert_eq!(draft.layout.effective(scope, 0).0, None);
        assert_eq!(draft.layout.effective(scope, 8).0, Some(&a));
        assert_eq!(draft.layout.effective("mspaint.exe", 0).0, Some(&a));
        draft.restore(scope, 0);
        assert_eq!(draft.layout.effective(scope, 0).0, Some(&a));
        assert_eq!(draft.layout.effective("", 8).0, None);
        let mut draft = Draft::new(&saved);
        draft.apply(&plan, DropChoice::Copy);
        assert_eq!(draft.layout.effective(scope, 0).0, Some(&a));
        assert_eq!(draft.layout.effective(scope, 8).0, Some(&a));
        let occupied = draft.plan(scope, 8, 23, &a).unwrap();
        draft.apply(&occupied, DropChoice::Swap);
        assert_eq!(draft.layout.effective(scope, 8).0, Some(&b));
        assert_eq!(draft.layout.effective(scope, 23).0, Some(&a));
        let overwrite = draft.plan(scope, 23, 8, &a).unwrap();
        draft.apply(&overwrite, DropChoice::Overwrite);
        assert_eq!(draft.layout.effective(scope, 23).0, None);
        assert_eq!(draft.layout.effective(scope, 8).0, Some(&a));
        assert_eq!(saved.effective(scope, 0).0, Some(&a));
        assert_eq!(saved.effective(scope, 8).0, None);
        assert_eq!(saved.effective(scope, 23).0, Some(&b));
        eprintln!(
            "M4 editor: cancelled=unchanged; move, copy, swap, overwrite and discard retained global and second application"
        );
    }
}
