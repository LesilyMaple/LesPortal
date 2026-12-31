use super::*;

impl Unlocker {
    fn report(&self, code: &'static str) {
        let _ = self.replies.send(Reply::Issue(self.id.clone(), code));
    }
    pub(super) fn check(&mut self, admin: bool, cx: &mut Context<Self>) {
        if !self.idle() || self.pending.is_some() || self.edit.is_some() || (admin && !self.allowed)
        {
            return;
        }
        let Some(target) = self.target.clone() else {
            return;
        };
        let stop = Arc::new(AtomicBool::new(false));
        self.cancel = Some(stop.clone());
        self.issue = None;
        self.recheck_on_return = false;
        cx.notify();
        cx.spawn(async move |weak, cx| {
            let token = stop.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    if admin {
                        crate::elevation::inspect(&target, &token)
                    } else {
                        scan::scan(&target, &token)
                    }
                })
                .await;
            let _ = weak.update(cx, |v, cx| {
                if !v
                    .cancel
                    .as_ref()
                    .is_some_and(|flag| Arc::ptr_eq(flag, &stop))
                    || !v.live.load(Ordering::Acquire)
                {
                    return;
                }
                v.cancel = None;
                match result {
                    Ok(data) => v.scanned(data, cx),
                    Err(message) => {
                        v.report("INSPECTION_FAILED");
                        v.issue = Some(message);
                        if !admin {
                            v.selected = None;
                            v.data = None;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn scanned(&mut self, data: Scan, cx: &mut Context<Self>) {
        let old = self.data.as_ref();
        let prev = old.and_then(|s| self.selected.and_then(|i| s.locks.get(i)));
        let initial = old.is_none();
        if initial {
            let processes = data.locks.iter().map(instance).collect::<HashSet<_>>();
            let deep = data.locks.iter().any(|l| {
                l.path
                    .strip_prefix(&data.target)
                    .is_ok_and(|p| p.components().count() > 1)
            });
            let mut seen = HashSet::new();
            self.map =
                deep || processes.len() >= 3 || data.locks.iter().any(|l| !seen.insert(&l.path));
        }
        if !data.issues.is_empty() {
            self.report("INSPECTION_INCOMPLETE")
        }
        if old.is_some_and(|s| s.identity != data.identity) {
            self.issue = Some("原位置的对象已更换。以下为重新检查的新对象。".into());
        } else if old.is_some_and(|s| s.locks.is_empty() && s.issues.is_empty())
            && !data.locks.is_empty()
        {
            self.issue = Some("占用再次出现，请核对本次关联。".into());
        }
        self.selected = prev.and_then(|p| {
            let same_resource = |l: &Lock| l.path == p.path && l.identity == p.identity;
            data.locks
                .iter()
                .position(|l| same_resource(l) && instance(l) == instance(p) && l.kind == p.kind)
                .or_else(|| {
                    // A node can persist after a single edge disappears. Never
                    // retarget an edge or action to a different process.
                    if self.scope == Scope::File && p.identity.1 != 0 {
                        data.locks.iter().position(same_resource)
                    } else {
                        None
                    }
                })
        });
        let lost = prev.is_some() && self.selected.is_none();
        self.target = Some(data.target.clone());
        self.data = Some(data);
        self.filter.subset = None;
        self.refilter(cx);
        // Do not transfer the inspector to an unrelated row on refresh.
        if lost {
            self.selected = None;
        }
    }

    pub(super) fn form(&mut self, edit: Edit, w: &mut Window, cx: &mut Context<Self>) {
        if !self.allowed || !self.idle() {
            return;
        }
        let Some(data) = &self.data else { return };
        let initial = if edit == Edit::Rename {
            name(&data.target)
        } else {
            String::new()
        };
        self.value.update(cx, |i, cx| i.set_value(initial, w, cx));
        self.issue = None;
        self.notice = None;
        self.edit = Some(edit);
        if edit == Edit::Recycle {
            self.prepare_file(w, cx)
        } else {
            cx.notify()
        }
    }
    pub(super) fn prepare_file(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.edit else { return };
        if !self.idle() || !self.allowed {
            return;
        }
        let raw = self.value.read(cx).value().to_string();
        let action = match edit {
            Edit::Rename if !raw.trim().is_empty() => FileAction::Rename(raw),
            Edit::Move if parse(&raw).is_absolute() => FileAction::Move(parse(&raw)),
            Edit::Copy if parse(&raw).is_absolute() => FileAction::Copy(parse(&raw)),
            Edit::Recycle => {
                self.edit = None;
                FileAction::Recycle
            }
            _ => {
                self.issue = Some("请填写新名称或完整的目标目录。".into());
                cx.notify();
                return;
            }
        };
        self.prepare(Intent::Original(edit, action), w, cx);
    }
    pub(super) fn prepare(&mut self, intent: Intent, w: &mut Window, cx: &mut Context<Self>) {
        if !self.idle() || self.pending.is_some() {
            return;
        }
        let direct = matches!(
            intent,
            Intent::Program(Action::Switch, _) | Intent::Reveal(_)
        );
        if !direct && !self.allowed {
            return;
        }
        self.issue = None;
        self.notice = None;
        self.recheck_on_return = false;
        self.focus.focus(w, cx);
        if direct || matches!(intent, Intent::Admin) {
            self.pending = Some(intent);
            if direct {
                self.submit(w, cx)
            } else {
                cx.notify()
            }
            return;
        }
        let Some(data) = &self.data else { return };
        let original = data.target.clone();
        let identity = data.identity;
        let live = self.live.clone();
        self.acting = true;
        cx.notify();
        cx.spawn(async move |weak, cx| {
            let request = intent.clone();
            let verified = cx
                .background_executor()
                .spawn(async move {
                    if !live.load(Ordering::Acquire) || scan::identity(&original) != Some(identity)
                    {
                        return Err("原目标已更换或不可访问，请重新检查。".into());
                    }
                    if let Intent::Program(a, item) = request {
                        actions::probe(a, &item, &live)?;
                    }
                    Ok::<(), String>(())
                })
                .await;
            let _ = weak.update(cx, |v, cx| {
                v.acting = false;
                if !v.live.load(Ordering::Acquire) {
                    return;
                }
                match verified {
                    Ok(()) => v.pending = Some(intent),
                    Err(message) => {
                        v.issue = Some(message);
                        v.report("ACTION_CHANGED");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn submit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.idle() {
            return;
        }
        let Some(intent) = self.pending.take() else {
            return;
        };
        if !self.allowed
            && !matches!(
                intent,
                Intent::Program(Action::Switch, _) | Intent::Reveal(_)
            )
        {
            return;
        }
        if matches!(intent, Intent::Admin) {
            self.check(true, cx);
            return;
        }
        let Some(data) = &self.data else { return };
        let original = data.target.clone();
        let identity = data.identity;
        let live = self.live.clone();
        self.acting = true;
        self.issue = None;
        self.notice = None;
        cx.notify();
        cx.spawn_in(w, async move |weak, cx| {
            let work = intent.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    if !live.load(Ordering::Acquire) {
                        return Err("本次授权已失效。".into());
                    }
                    match work {
                        Intent::Reveal(path) => actions::reveal(&path),
                        Intent::Program(a, l) => {
                            if scan::identity(&original) != Some(identity) {
                                return Err("原目标已更换或不可访问。".into());
                            }
                            actions::process(a, &l, &live)
                        }
                        Intent::Original(_, a) => files::execute(&original, identity, a, &live),
                        Intent::Admin => unreachable!(),
                    }
                })
                .await;
            let _ = weak.update_in(cx, |v, w, cx| {
                v.acting = false;
                if !v.live.load(Ordering::Acquire) {
                    return;
                }
                match result {
                    Err(message) => {
                        v.issue = Some(message);
                        v.report("ACTION_NOT_CONFIRMED");
                    }
                    Ok(message) => {
                        v.edit = None;
                        match intent {
                            Intent::Original(Edit::Rename | Edit::Move | Edit::Recycle, _) => {
                                v.home(w, cx)
                            }
                            Intent::Program(Action::Switch, _) => {
                                v.recheck_on_return = true;
                            }
                            Intent::Program(a, _) => {
                                let wait = a == Action::Close;
                                v.check(false, cx);
                                if wait && !w.is_window_active() {
                                    v.recheck_on_return = true;
                                }
                            }
                            Intent::Original(Edit::Copy, _) => v.check(false, cx),
                            _ => {}
                        }
                        v.notice = Some((Tone::Information, message));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
