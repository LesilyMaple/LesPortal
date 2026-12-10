mod draft;

use super::*;
use crate::catalog::wheel::{WheelBinding, app_key};
use crate::library::{PanelEntry, WheelCommand};
use draft::{Draft, DropChoice, DropPlan};
use gpui_kit::component::input::InputEvent;
use gpui_kit::{UniformListScrollHandle, WindowBounds, WindowOptions, px, size, uniform_list};
use lesportal_ui::{ScrollContainer, zh};

impl LibraryWindow {
    pub(super) fn open_wheel_editor(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.state.activity.closing || !self.state.writable {
            return;
        }
        if let Some((handle, _)) = &self.wheel_editor
            && handle.update(cx, |_, w, _| w.activate_window()).is_ok()
        {
            return;
        }
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(size(px(1056.), px(674.)), cx)),
            window_min_size: Some(size(px(710.), px(450.))),
            ..Default::default()
        };
        match lesportal_ui::open_window(zh!("wheel.editor"), options, cx, |w, app| {
            app.new(|cx| {
                WheelEditor::new(
                    self.state.clone(),
                    self.commands.clone(),
                    self.preview_scope.clone(),
                    self.preview_slot,
                    w,
                    cx,
                )
            })
        }) {
            Ok((handle, view)) => self.wheel_editor = Some((handle, view.downgrade())),
            Err(error) => {
                self.local_error = Some(format!(zh!("wheel.openError"), error));
                cx.notify();
            }
        }
    }

    pub(super) fn sync_wheel_editor(&mut self, cx: &mut Context<Self>) {
        if self.state.activity.closing {
            if let Some((handle, _)) = self.wheel_editor.take() {
                let _ = handle.update(cx, |_, w, _| w.remove_window());
            }
            return;
        }
        if let Some((_, view)) = &self.wheel_editor
            && view
                .update(cx, |v, cx| v.sync(self.state.clone(), cx))
                .is_err()
        {
            self.wheel_editor = None;
        }
    }
}

pub(super) struct WheelEditor {
    state: Arc<LibraryState>,
    commands: Sender<Command>,
    draft: Draft,
    scope: String,
    app_name: Entity<InputState>,
    search: Entity<InputState>,
    candidates: Vec<PanelEntry>,
    matches: Vec<usize>,
    choices_scroll: UniformListScrollHandle,
    selected: u8,
    drop_plan: Option<DropPlan>,
    saving: bool,
    error: Option<String>,
}

#[derive(Clone)]
struct Dragged {
    scope: String,
    from: u8,
    binding: WheelBinding,
    label: String,
}
impl Render for Dragged {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .rounded_md()
            .p_2()
            .bg(cx.theme().popover)
            .text_color(cx.theme().popover_foreground)
            .border_1()
            .border_color(cx.theme().border)
            .child(Label::new(self.label.clone()))
    }
}

const RINGS: [&str; 3] = [zh!("wheel.inner"), zh!("wheel.outer"), zh!("wheel.hidden")];
const DIRECTIONS: [&str; 8] = [
    zh!("wheel.up"),
    zh!("wheel.upRight"),
    zh!("wheel.right"),
    zh!("wheel.downRight"),
    zh!("wheel.down"),
    zh!("wheel.downLeft"),
    zh!("wheel.left"),
    zh!("wheel.upLeft"),
];

pub(super) fn position(slot: u8) -> String {
    format!(
        zh!("wheel.position"),
        RINGS[(slot / 8) as usize],
        slot % 8 + 1,
        DIRECTIONS[(slot % 8) as usize]
    )
}
pub(super) fn scope_name(scope: &str) -> &str {
    if scope.is_empty() {
        zh!("wheel.scopeGlobal")
    } else {
        scope
    }
}
pub(super) fn entry_title(e: &PanelEntry) -> String {
    if e.target.config.is_some() {
        format!(zh!("wheel.actionConfig"), e.action_title, e.title)
    } else {
        e.action_title.clone()
    }
}

pub(super) fn unavailable_title(state: &LibraryState, binding: &WheelBinding) -> String {
    let target = &binding.target;
    let pkg = state
        .packages
        .iter()
        .chain(&state.retained)
        .find(|p| p.manifest.plugin_id == target.plugin);
    let action = pkg
        .and_then(|p| {
            p.manifest
                .actions
                .iter()
                .find(|a| a.action_id == target.action)
                .map(|a| p.manifest.action_title(a))
        })
        .unwrap_or(&target.action);
    let Some(config_id) = target.config.as_deref() else {
        return action.into();
    };
    let config = pkg
        .and_then(|p| {
            p.named_configs
                .iter()
                .find(|c| c.id == config_id && c.action == target.action)
        })
        .map(|c| c.name.as_str())
        .unwrap_or(config_id);
    format!(zh!("wheel.actionConfig"), action, config)
}

impl WheelEditor {
    fn new(
        state: Arc<LibraryState>,
        commands: Sender<Command>,
        scope: String,
        selected: u8,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let app_name = cx.new(|cx| InputState::new(w, cx).placeholder(zh!("wheel.appField")));
        let search = cx.new(|cx| InputState::new(w, cx).placeholder(zh!("wheel.targetFilter")));
        cx.subscribe_in(&search, w, |v, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                v.filter(cx);
                cx.notify();
            }
        })
        .detach();
        let candidates = state.entries_for(lesportal_protocol::ActionEntrypoint::Wheel);
        let matches = (0..candidates.len()).collect();
        Self {
            draft: Draft::new(&state.wheel),
            state,
            commands,
            scope,
            selected,
            app_name,
            search,
            candidates,
            matches,
            choices_scroll: UniformListScrollHandle::new(),
            drop_plan: None,
            saving: false,
            error: None,
        }
    }

    fn sync(&mut self, state: Arc<LibraryState>, cx: &mut Context<Self>) {
        if state.panel_index_changed(&self.state) {
            self.candidates = state.entries_for(lesportal_protocol::ActionEntrypoint::Wheel);
            self.filter(cx);
        }
        if !self.saving && state.wheel.revision > self.draft.saved.revision {
            if self.draft.dirty() {
                self.error = Some(zh!("wheel.changed").into());
            } else {
                self.draft = Draft::new(&state.wheel);
                self.drop_plan = None;
            }
        }
        self.state = state;
        cx.notify();
    }

    fn filter(&mut self, cx: &gpui_kit::App) {
        let needle = self.search.read(cx).value().trim().to_lowercase();
        self.matches = self
            .candidates
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                needle.is_empty()
                    || [
                        &e.title,
                        &e.action_title,
                        &e.plugin_name,
                        &e.target.plugin,
                        &e.target.action,
                    ]
                    .iter()
                    .any(|s| s.to_lowercase().contains(&needle))
            })
            .map(|(i, _)| i)
            .collect();
    }

    fn busy(&self) -> bool {
        self.saving || self.drop_plan.is_some() || !self.state.writable
    }

    fn switch_scope(&mut self, scope: String, cx: &mut Context<Self>) {
        if !self.busy() {
            self.scope = scope;
            self.error = None;
            cx.notify();
        }
    }

    fn open_app(&mut self, cx: &mut Context<Self>) {
        let raw = self.app_name.read(cx).value();
        let raw = raw.trim();
        let app = app_key(raw);
        if raw
            .chars()
            .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
            || app.is_empty()
            || app == "."
            || app == ".."
            || app.encode_utf16().count() > 255
        {
            self.error = Some(zh!("wheel.appInvalid").into());
            cx.notify();
            return;
        }
        self.switch_scope(app, cx);
    }

    fn save(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy() || !self.draft.dirty() {
            return;
        }
        let (reply, rx) = async_channel::bounded(1);
        let draft = self.draft.layout.clone();
        if self
            .commands
            .send(Command::Wheel(WheelCommand::Save { draft, reply }))
            .is_err()
        {
            self.error = Some(zh!("wheel.ended").into());
            cx.notify();
            return;
        }
        self.error = None;
        self.saving = true;
        cx.notify();
        cx.spawn_in(w, async move |view, cx| {
            let result = rx
                .recv()
                .await
                .unwrap_or_else(|_| Err(zh!("wheel.ended").into()));
            let _ = view.update(cx, |v, cx| {
                v.saving = false;
                match result {
                    Ok(revision) => {
                        v.draft.layout.revision = revision;
                        v.draft = if v.state.wheel.revision >= revision {
                            Draft::new(&v.state.wheel)
                        } else {
                            Draft::new(&v.draft.layout)
                        };
                    }
                    Err(e) => v.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let dirty = self.draft.dirty();
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                Label::new(format!(zh!("wheel.currentScope"), scope_name(&self.scope)))
                    .text_lg()
                    .truncate(),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Label::new(if self.saving {
                            zh!("wheel.saving")
                        } else if dirty {
                            zh!("wheel.unsaved")
                        } else {
                            zh!("wheel.saved")
                        })
                        .text_size(lesportal_ui::SECONDARY_TEXT_SIZE)
                        .text_color(cx.theme().muted_foreground),
                    )
                    .child(
                        Button::new("discard-wheel")
                            .outline()
                            .label(zh!("wheel.discard"))
                            .disabled(self.saving || !dirty)
                            .on_click(cx.listener(|v, _, _, cx| {
                                // The DB snapshot can be one notification behind a successful save.
                                v.draft = if v.state.wheel.revision > v.draft.saved.revision {
                                    Draft::new(&v.state.wheel)
                                } else {
                                    Draft::new(&v.draft.saved)
                                };
                                v.error = None;
                                v.drop_plan = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("save-wheel")
                            .primary()
                            .label(zh!("wheel.save"))
                            .disabled(
                                !dirty
                                    || self.busy()
                                    || self.state.wheel.revision > self.draft.saved.revision,
                            )
                            .on_click(cx.listener(|v, _, w, cx| v.save(w, cx))),
                    ),
            )
    }

    fn scope_bar(&self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let mut bar = div().flex().flex_col().gap_1().child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    Button::new("wheel-global")
                        .outline()
                        .label(zh!("wheel.scopeGlobal"))
                        .disabled(self.busy())
                        .selected(self.scope.is_empty())
                        .toggled(self.scope.is_empty())
                        .on_click(cx.listener(|v, _, _, cx| v.switch_scope(String::new(), cx))),
                )
                .child(
                    div()
                        .flex_1()
                        .child(Input::new(&self.app_name).aria_label(zh!("wheel.appField"))),
                )
                .child(
                    Button::new("wheel-app")
                        .outline()
                        .label(zh!("wheel.appOpen"))
                        .disabled(self.busy())
                        .on_click(cx.listener(|v, _, _, cx| v.open_app(cx))),
                ),
        );
        let mut apps = div().id("wheel-saved-apps").flex().min_w_0().gap_1();
        let mut count = 0;
        for (i, app) in self
            .draft
            .layout
            .slots
            .keys()
            .filter(|s| !s.is_empty())
            .enumerate()
        {
            let app = app.clone();
            apps = apps.child(
                Button::new(("wheel-saved-app", i))
                    .ghost()
                    .flex_none()
                    .label(app.clone())
                    .selected(app == self.scope)
                    .toggled(app == self.scope)
                    .disabled(self.busy())
                    .on_click(cx.listener(move |v, _, _, cx| v.switch_scope(app.clone(), cx))),
            );
            count += 1;
        }
        if count > 0 {
            bar = bar.child(ScrollContainer::horizontal(apps).vertical_wheel_as_horizontal());
        }
        bar
    }

    fn source_label(&self, local: bool) -> &'static str {
        if self.scope.is_empty() {
            zh!("wheel.scopeGlobal")
        } else if local {
            zh!("wheel.scopeLocal")
        } else {
            zh!("wheel.scopeInherited")
        }
    }

    fn cell(&self, slot: u8, cx: &mut Context<Self>) -> impl IntoElement {
        let (binding, local) = self.draft.layout.effective(&self.scope, slot);
        let resolved = binding.map(|b| self.state.wheel_entry(b));
        let title = match (binding, &resolved) {
            (_, Some(Ok(e))) => entry_title(e),
            (Some(b), _) => format!(zh!("wheel.unavailable"), unavailable_title(&self.state, b)),
            _ => zh!("wheel.empty").into(),
        };
        let style = cx.theme();
        let border = if self.selected == slot {
            style.primary
        } else {
            style.border
        };
        let title_color = if matches!(resolved, Some(Err(_))) {
            style.danger
        } else {
            style.foreground
        };
        let mut cell = div()
            .id(("wheel-cell", slot as usize))
            .flex_1()
            .min_w(px(0.))
            .h(px(47.))
            .flex()
            .flex_col()
            .justify_center()
            .px_2()
            .rounded_md()
            .border_1()
            .border_color(border)
            .when(self.selected == slot, |s| s.bg(style.accent))
            .cursor_pointer()
            .tab_index(slot as isize)
            .aria_label(format!(
                "{} · {} · {}",
                position(slot),
                title,
                self.source_label(local)
            ))
            .focus(|s| s.border_color(style.primary))
            .child(
                Label::new(title.clone())
                    .truncate()
                    .text_size(lesportal_ui::SECONDARY_TEXT_SIZE)
                    .text_color(title_color),
            )
            .child(
                Label::new(self.source_label(local))
                    .text_xs()
                    .text_color(style.muted_foreground),
            )
            .on_click(cx.listener(move |v, _, _, cx| {
                if !v.busy() {
                    v.selected = slot;
                    v.error = None;
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(move |v, e: &gpui_kit::KeyDownEvent, _, cx| {
                if !v.busy() && matches!(e.keystroke.key.as_str(), "enter" | "space") {
                    v.selected = slot;
                    v.error = None;
                    cx.stop_propagation();
                    cx.notify();
                }
            }));
        if !self.busy() {
            cell = cell
                .drag_over::<Dragged>(|s, _, _, cx| {
                    s.bg(cx.theme().accent).border_color(cx.theme().primary)
                })
                .on_drop(cx.listener(move |v, d: &Dragged, _, cx| {
                    if v.scope == d.scope && !v.busy() {
                        v.drop_plan = v.draft.plan(&v.scope, d.from, slot, &d.binding);
                        v.error = None;
                        cx.notify();
                    }
                }));
            if let Some(b) = binding {
                let dragged = Dragged {
                    scope: self.scope.clone(),
                    from: slot,
                    binding: b.clone(),
                    label: title,
                };
                cell = cell.on_drag(dragged, |d, _, _, cx| cx.new(|_| d.clone()));
            }
        }
        cell
    }

    fn board(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut labels = div().flex().gap_1().child(div().w(px(66.)));
        for ring in RINGS {
            labels = labels.child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(Label::new(ring).text_size(lesportal_ui::SECONDARY_TEXT_SIZE)),
            );
        }
        let mut rows = div()
            .id("wheel-slots")
            .flex_1()
            .min_w(px(0.))
            .tab_group()
            .child(div().flex().flex_col().gap_1().child(labels));
        for d in 0..8u8 {
            let mut row = div().flex().gap_1().mt_1().items_center().child(
                div().w(px(66.)).child(
                    Label::new(format!("{} {}", d + 1, DIRECTIONS[d as usize]))
                        .text_size(lesportal_ui::SECONDARY_TEXT_SIZE),
                ),
            );
            for ring in 0..3 {
                row = row.child(self.cell(ring * 8 + d, cx));
            }
            rows = rows.child(row);
        }
        ScrollContainer::vertical(rows)
    }

    fn drop_menu(&self, p: &DropPlan, cx: &mut Context<Self>) -> gpui_kit::Div {
        let choices = if p.replaced.is_some() {
            [
                (zh!("wheel.overwrite"), DropChoice::Overwrite),
                (zh!("wheel.swap"), DropChoice::Swap),
            ]
        } else {
            [
                (zh!("wheel.move"), DropChoice::Move),
                (zh!("wheel.copy"), DropChoice::Copy),
            ]
        };
        let mut menu = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(Label::new(format!(
                zh!("wheel.dropTitle"),
                position(p.from),
                position(p.to)
            )))
            .child(
                Label::new(if p.replaced.is_some() {
                    zh!("wheel.dropOccupied")
                } else {
                    zh!("wheel.dropEmpty")
                })
                .text_size(lesportal_ui::SECONDARY_TEXT_SIZE),
            );
        for (index, (label, choice)) in choices.into_iter().enumerate() {
            menu = menu.child(
                Button::new(("wheel-drop-choice", index))
                    .outline()
                    .label(label)
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if let Some(plan) = v.drop_plan.take() {
                            v.draft.apply(&plan, choice);
                            v.selected = plan.to;
                        }
                        cx.notify();
                    })),
            );
        }
        menu.child(
            Button::new("wheel-cancel-drop")
                .ghost()
                .label(zh!("wheel.cancelDrop"))
                .on_click(cx.listener(|v, _, _, cx| {
                    v.drop_plan = None;
                    cx.notify();
                })),
        )
    }

    fn bind_choice(&mut self, binding: &WheelBinding, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        match self.state.wheel_entry(binding) {
            Ok(_) => {
                self.draft
                    .set(&self.scope, self.selected, Some(binding.clone()));
                self.error = None;
            }
            Err(reason) => self.error = Some(reason),
        }
        cx.notify();
    }

    fn choices(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let render = cx.processor(|v, range: std::ops::Range<usize>, _, cx| {
            range
                .map(|i| {
                    let e = &v.candidates[v.matches[i]];
                    let binding = e.wheel_binding();
                    let active = v.draft.layout.effective(&v.scope, v.selected).0 == Some(&binding);
                    let title = entry_title(e);
                    let key_binding = binding.clone();
                    let sub = format!(
                        "{} · {}",
                        e.plugin_name,
                        if e.target.config.is_none() {
                            zh!("wheel.rawAction")
                        } else {
                            e.target.config.as_deref().unwrap_or_default()
                        }
                    );
                    div()
                        .id(format!("wheel-choice-{:?}", binding.target))
                        .tab_index(i as isize)
                        .aria_label(title.clone())
                        .focus(|s| s.border_1().border_color(cx.theme().primary))
                        .h(px(48.))
                        .px_2()
                        .flex()
                        .flex_col()
                        .justify_center()
                        .when(active, |s| s.bg(cx.theme().accent))
                        .cursor_pointer()
                        .hover(|s| s.bg(cx.theme().muted))
                        .child(
                            Label::new(title)
                                .truncate()
                                .text_size(lesportal_ui::SECONDARY_TEXT_SIZE),
                        )
                        .child(
                            Label::new(sub)
                                .truncate()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground),
                        )
                        .on_key_down(cx.listener(move |v, e: &gpui_kit::KeyDownEvent, _, cx| {
                            if matches!(e.keystroke.key.as_str(), "enter" | "space") {
                                v.bind_choice(&key_binding, cx);
                                cx.stop_propagation();
                            }
                        }))
                        .on_click(cx.listener(move |v, _, _, cx| v.bind_choice(&binding, cx)))
                })
                .collect::<Vec<_>>()
        });
        let list = uniform_list("wheel-targets", self.matches.len(), render)
            .flex_1()
            .min_h(px(0.));
        ScrollContainer::uniform_list(list, &self.choices_scroll)
    }

    fn inspector(&self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let (binding, local) = self.draft.layout.effective(&self.scope, self.selected);
        let mut pane = div()
            .w(px(275.))
            .min_h(px(0.))
            .flex()
            .flex_col()
            .gap_2()
            .pl_3()
            .border_l_1()
            .border_color(cx.theme().border);
        if let Some(ref plan) = self.drop_plan {
            return pane.child(self.drop_menu(plan, cx));
        }
        pane = pane
            .child(Label::new(position(self.selected)).text_lg())
            .child(
                Label::new(self.source_label(local))
                    .text_size(lesportal_ui::SECONDARY_TEXT_SIZE)
                    .text_color(cx.theme().muted_foreground),
            );
        if let Some(b) = binding {
            match self.state.wheel_entry(b) {
                Ok(e) => pane = pane.child(Label::new(entry_title(&e))),
                Err(reason) => {
                    pane = pane
                        .child(
                            Label::new(unavailable_title(&self.state, b))
                                .text_size(lesportal_ui::SECONDARY_TEXT_SIZE),
                        )
                        .child(
                            Label::new(reason)
                                .text_size(lesportal_ui::SECONDARY_TEXT_SIZE)
                                .text_color(cx.theme().danger),
                        )
                }
            }
        }
        let mut edits = div().flex().gap_1().flex_wrap().child(
            Button::new("wheel-clear")
                .outline()
                .label(zh!("wheel.clear"))
                .disabled(self.busy() || binding.is_none())
                .on_click(cx.listener(|v, _, _, cx| {
                    v.draft.set(&v.scope, v.selected, None);
                    v.error = None;
                    cx.notify();
                })),
        );
        if !self.scope.is_empty() {
            if !local {
                pane = pane.child(
                    Label::new(zh!("wheel.inheritedEdit"))
                        .text_size(lesportal_ui::SECONDARY_TEXT_SIZE),
                );
            }
            edits = edits
                .child(
                    Button::new("wheel-restore")
                        .outline()
                        .label(zh!("wheel.restore"))
                        .disabled(self.busy() || !local)
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.draft.restore(&v.scope, v.selected);
                            v.error = None;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("wheel-upstream")
                        .ghost()
                        .label(zh!("wheel.upstream"))
                        .disabled(self.busy())
                        .on_click(cx.listener(|v, _, _, cx| v.switch_scope(String::new(), cx))),
                );
        }
        pane = pane
            .child(edits)
            .child(Label::new(zh!("wheel.bindToSlot")).text_size(lesportal_ui::SECONDARY_TEXT_SIZE))
            .child(Input::new(&self.search).aria_label(zh!("wheel.targetFilter")));
        if self.matches.is_empty() {
            pane.child(
                Label::new(if self.candidates.is_empty() {
                    zh!("wheel.noCandidates")
                } else {
                    zh!("wheel.noMatches")
                })
                .text_size(lesportal_ui::SECONDARY_TEXT_SIZE),
            )
        } else {
            pane.child(self.choices(cx))
        }
    }
}
impl Render for WheelEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut root = div()
            .id("wheel-editor")
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .font_family("Microsoft YaHei UI")
            .text_color(cx.theme().foreground)
            .child(self.toolbar(cx))
            .child(self.scope_bar(cx));
        let conflict = self.state.wheel.revision > self.draft.saved.revision
            && self.draft.dirty()
            && !self.saving;
        if let Some(error) = if conflict {
            Some(zh!("wheel.changed"))
        } else {
            self.error.as_deref()
        } {
            root = root.child(
                Label::new(error.to_owned())
                    .text_size(lesportal_ui::SECONDARY_TEXT_SIZE)
                    .text_color(cx.theme().danger),
            );
        }
        root.child(
            div()
                .flex()
                .flex_1()
                .min_h(px(0.))
                .gap_3()
                .child(self.board(cx))
                .child(self.inspector(cx)),
        )
    }
}
