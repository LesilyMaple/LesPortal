use super::{Action, Entry, IconHistoryDraft, editor::Editor};
use crate::model::{Script, Source};
use gpui_kit::{
    component::button::{Button, ButtonVariants},
    prelude::*,
    *,
};
use lesportal_ui::design::Disableable;
use lesportal_ui::{
    IconAppearance, IconChoice, IconEvent, IconPicker, IconSurface, IconView, ScriptIcon,
    ScriptIconChange, ScriptIconSnapshot, design,
};
use std::path::Path;

#[derive(Default)]
pub(super) struct Icons {
    pub ready: bool,
    pub loading: bool,
    pub snapshot: ScriptIconSnapshot,
    pub conflict: bool,
    pub baseline: ScriptIcon,
    pub draft: ScriptIcon,
    pub history: IconHistoryDraft,
    pub picker: Option<Entity<IconPicker>>,
    path: Option<String>,
    lookup: u64,
}

impl Editor {
    pub(super) fn supports_icons(&self) -> bool {
        self.embedded
            .as_ref()
            .is_none_or(|e| e.hooks.supports_icons)
    }

    pub(super) fn waiting_for_icons(&self) -> bool {
        self.supports_icons() && !self.icons.ready
    }

    pub(super) fn supports_icon_style(&self) -> bool {
        self.embedded
            .as_ref()
            .is_none_or(|e| e.hooks.supports_icon_style)
    }

    fn appearance(
        &self,
        mut icon: ScriptIcon,
        source: Source,
        parent: &IconAppearance,
    ) -> IconAppearance {
        icon.source_icon = self.supports_icon_style().then(|| source.icon().into());
        icon.appearance(parent)
    }

    pub(super) fn render_icon(
        &self,
        icon: ScriptIcon,
        source: Source,
        surface: IconSurface,
        parent: &IconAppearance,
        cx: &App,
    ) -> AnyElement {
        let appearance = self.appearance(icon, source, parent);
        if self.supports_icon_style() {
            IconView::styled(&appearance, surface, cx)
        } else {
            IconView::render(
                &appearance.choice,
                design::ACTION_ICON_SIZE,
                design::ColorToken::ink(cx),
            )
        }
    }

    pub(super) fn list_icon(&self, id: &str, source: Source, cx: &App) -> AnyElement {
        let icon = self
            .icons
            .snapshot
            .icons
            .get(id)
            .cloned()
            .unwrap_or_default();
        self.render_icon(
            icon,
            source,
            IconSurface::List,
            &self.icons.snapshot.parent,
            cx,
        )
    }

    pub(super) fn reset_icon(&mut self, entry: Option<&Entry>) {
        let icon = entry
            .and_then(|e| self.icons.snapshot.icons.get(&e.id))
            .cloned()
            .unwrap_or_default();
        self.icons.baseline = icon.clone();
        self.icons.draft = icon;
        self.icons.path = entry.map(|e| e.script.path.clone());
        self.icons.picker = None;
        self.icons.loading = false;
        self.icons.history = IconHistoryDraft::default();
        self.icons.lookup = self.icons.lookup.wrapping_add(1);
    }

    pub(super) fn receive_icons(
        &mut self,
        mut snapshot: ScriptIconSnapshot,
        conflict: bool,
        cx: &mut Context<Self>,
    ) {
        self.icons.ready = true;
        if self.icons.snapshot.history != snapshot.history {
            snapshot.history.normalize();
            self.icons.history.rebase(&snapshot.history);
            if let Some(picker) = &self.icons.picker {
                let history = self.icons.history.effective(&snapshot.history);
                picker.update(cx, |p, cx| p.sync_history(history, cx));
            }
        }
        self.icons.snapshot = snapshot;
        self.icons.conflict = conflict;
        if !self.icons.loading
            && self.icons.picker.is_none()
            && self.icons.baseline == self.icons.draft
            && let Some(id) = &self.selected
        {
            self.icons.draft = self
                .icons
                .snapshot
                .icons
                .get(id)
                .cloned()
                .unwrap_or_default();
            self.icons.baseline = self.icons.draft.clone();
        }
    }

    fn draft_icon(&self, source: Source, path: &str) -> ScriptIcon {
        let mut after = self.icons.draft.clone();
        if source != Source::Program || self.icons.path.as_deref() != Some(path) {
            after.automatic = None;
        }
        after
    }

    pub(super) fn icon_change(&self, script: &Script) -> Option<ScriptIconChange> {
        let after = self.draft_icon(script.source, &script.path);
        let before = self.icons.baseline.clone();
        (before != after).then_some(ScriptIconChange { before, after })
    }

    // Only an explicit Browse result can start a shell probe, never an imported path.
    pub(super) fn load_program_icon(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.icons.lookup = self.icons.lookup.wrapping_add(1);
        let lookup = self.icons.lookup;
        self.icons.draft.automatic = None;
        self.icons.loading = false;
        self.icons.path = Some(path.to_string_lossy().into_owned());
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        {
            return;
        }
        self.icons.loading = true;
        let path = path.to_owned();
        let task = cx.background_executor().spawn(async move {
            crate::local_path::probe_allowed(&path, &[]).then(|| IconChoice::from_program(&path))
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |v, cx| {
                if v.icons.lookup != lookup || v.closed {
                    return;
                }
                v.icons.loading = false;
                if v.pending() {
                    return;
                }
                match result {
                    Some(Ok(bytes)) => v.icons.draft.automatic = Some(bytes),
                    Some(Err(_)) => {
                        let _ = v.tx.send(Action::Report(
                            v.execution.clone(),
                            "SCRIPT_PROGRAM_ICON".into(),
                            None,
                        ));
                    }
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn icon_button(
        &self,
        focus: Option<(&FocusHandle, &Window)>,
        cx: &mut Context<Self>,
    ) -> Button {
        let label = if self.supports_icon_style() {
            "更换图标或配色"
        } else {
            "更换动作图标"
        };
        let disabled = self.pending()
            || self.read_only_record()
            || self.waiting_for_icons()
            || self.icons.loading;
        let mut icon = self.render_icon(
            self.draft_icon(self.fields.source, &self.fields.path.read(cx).value()),
            self.fields.source,
            IconSurface::Detail,
            &self.icons.snapshot.parent,
            cx,
        );
        if let Some((handle, window)) = focus
            && !disabled
        {
            icon = IconView::editable(icon, handle, window, cx);
        }
        self.button("script-icon")
            .ghost()
            .p_0()
            .size(design::TARGET_HEIGHT)
            .flex_shrink_0()
            .tab_stop(true)
            .when_some(focus, |button, (handle, _)| button.track_focus(handle))
            .accessibility_label(label)
            .tooltip(label)
            .disabled(disabled)
            .child(icon)
            .on_click(cx.listener(|v, _, w, cx| v.pick_icon(w, cx)))
    }

    fn pick_icon(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.recording = None;
        let observed = self
            .selected
            .as_ref()
            .and_then(|id| self.icons.snapshot.icons.get(id))
            .cloned()
            .unwrap_or_default();
        let current = self.icons.draft.manual();
        let mut defaults = self.draft_icon(self.fields.source, &self.fields.path.read(cx).value());
        defaults.apply_appearance(&IconAppearance::default());
        let inherited = self.appearance(defaults, self.fields.source, &self.icons.snapshot.parent);
        let history = self.icons.history.effective(&self.icons.snapshot.history);
        let main = self.embedded.is_some();
        let styled = self.supports_icon_style();
        let picker = cx.new(|cx| {
            if styled {
                IconPicker::new_styled(current, inherited, "恢复默认外观", history, main, w, cx)
            } else {
                IconPicker::new(
                    current.choice,
                    inherited.choice,
                    "恢复默认图标",
                    history,
                    main,
                    w,
                    cx,
                )
            }
        });
        cx.subscribe_in(&picker, w, move |v, picker, event: &IconEvent, w, cx| {
            if v.closed || v.icons.picker.as_ref() != Some(picker) {
                return;
            }
            match event {
                IconEvent::Apply(choice) => {
                    v.icons.baseline = observed.clone();
                    if *choice != v.icons.draft.manual().choice {
                        if v.embedded.is_some() && *choice == observed.manual().choice {
                            // Undo the implicit recent-icon update, but keep explicit favorites.
                            // A restored builtin also needs its original fallback image.
                            v.icons.history.undo_recent();
                            v.icons.draft.choice.clone_from(&observed.choice);
                            v.icons.draft.fallback.clone_from(&observed.fallback);
                        } else {
                            v.icons.history.remember(&v.icons.snapshot.history, choice);
                        }
                    }
                    v.icons
                        .draft
                        .apply_appearance(&picker.read(cx).appearance());
                }
                IconEvent::Cancel => {
                    if v.icons.draft == v.icons.baseline {
                        v.icons.draft = v
                            .selected
                            .as_ref()
                            .and_then(|id| v.icons.snapshot.icons.get(id))
                            .cloned()
                            .unwrap_or_default();
                        v.icons.baseline = v.icons.draft.clone();
                    }
                }
                IconEvent::History(history) => {
                    let base = &v.icons.snapshot.history;
                    if !v.icons.history.toggle(base, &history.favorites) {
                        let current = v.icons.history.effective(base);
                        picker.update(cx, |p, cx| p.sync_history(current, cx));
                    }
                    cx.notify();
                    return;
                }
                IconEvent::Failed(step, code) => {
                    let _ = v.tx.send(Action::Report(
                        v.execution.clone(),
                        (*step).into(),
                        code.map(|c| c as u32),
                    ));
                    return;
                }
            }
            v.icons.picker = None;
            v.fields.name.focus_handle(cx).focus(w, cx);
            cx.notify();
        })
        .detach();
        picker.update(cx, |picker, cx| picker.focus(w, cx));
        self.icons.picker = Some(picker);
        cx.notify();
    }
}
