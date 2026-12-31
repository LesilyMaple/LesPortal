//! One visible action per connection. Keep edits and diagnostics on the owning row.
use super::*;
use gpui_kit::{Anchor, ClickEvent, Pixels, assets::IconName, component::menu::DropdownMenu, px};

#[derive(Clone, Copy)]
struct Layout {
    compact: bool,
    stacked: bool,
    key: Pixels,
    actions: Pixels,
}

impl Layout {
    fn new(window: &Window, scale: f32) -> Self {
        let inner = window.viewport_size().width
            - shell::sidebar_layout(window).1
            - main_style::PAGE_PADDING * 2.;
        Self {
            compact: inner < px(700.) * scale,
            stacked: inner < px(480.) * scale,
            key: px(100.) * scale,
            actions: px(148.) * scale,
        }
    }

    fn columns(&self) -> Div {
        design::inline_row().w_full().gap(design::GROUP_GAP)
    }

    fn heading(&self, scale: f32, cx: &App) -> Div {
        self.columns()
            .child(design::muted(zh!("host.ai.nameAddress"), scale, cx).flex_1())
            .child(design::muted(zh!("host.ai.model"), scale, cx).flex_1())
            .child(design::muted(zh!("host.ai.key"), scale, cx).w(self.key))
            .child(
                design::inline_row()
                    .w(self.actions)
                    .justify_end()
                    .child(design::muted(zh!("host.ai.actions"), scale, cx)),
            )
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Edit,
    SupplyKey,
    ReplaceKey,
    EnterModel,
    ChooseModel,
    Default,
    List,
    Verify,
    Delete,
}

impl Action {
    fn label(self) -> &'static str {
        match self {
            Self::Edit => zh!("host.ai.edit"),
            Self::SupplyKey => zh!("host.ai.supplyKey"),
            Self::ReplaceKey => zh!("host.ai.replaceKey"),
            Self::EnterModel => zh!("host.ai.enterModel"),
            Self::ChooseModel => zh!("host.ai.chooseModel"),
            Self::Default => zh!("host.ai.makeDefault"),
            Self::List => zh!("host.ai.listModels"),
            Self::Verify => zh!("host.ai.verify"),
            Self::Delete => zh!("host.ai.delete"),
        }
    }

    fn primary(view: &LibraryWindow, p: &AiConnection) -> Self {
        if !p.key_ready {
            if p.has_key {
                Self::ReplaceKey
            } else {
                Self::SupplyKey
            }
        } else if p.model.is_empty() {
            if Self::List.enabled(view, p) {
                Self::ChooseModel
            } else {
                Self::EnterModel
            }
        } else if view.state.ai.default_connection().is_none() {
            Self::Default
        } else {
            Self::Edit
        }
    }

    fn enabled(self, view: &LibraryWindow, p: &AiConnection) -> bool {
        if view.page != ShellPage::Ai
            || !view.state.writable
            || view.state.activity.closing
            || view.exit_requested
            || view.ai_editor.is_some()
        {
            return false;
        }
        match self {
            Self::Edit | Self::SupplyKey | Self::ReplaceKey | Self::EnterModel => true,
            Self::Default => {
                !p.is_default
                    && view.pending.is_none()
                    && !view.page_edits.saving(&Field::AiDefault(p.id.clone()))
            }
            Self::List | Self::ChooseModel | Self::Verify => {
                view.pending.is_none()
                    && view.state.ai.enabled
                    && p.key_ready
                    && (self != Self::Verify || !p.model.is_empty())
                    && !view.page_edits.saving(&Field::AiProbe(p.id.clone()))
                    && !view
                        .state
                        .ai_probe
                        .get(&p.id)
                        .is_some_and(|(_, _, result)| result.is_none())
            }
            Self::Delete => view.pending.is_none(),
        }
    }

    fn run(
        self,
        id: &str,
        revision: i64,
        view: &mut LibraryWindow,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<LibraryWindow>,
    ) {
        // The menu may have remained open across an asynchronous settings refresh.
        if view.page != ShellPage::Ai || view.ai_editor.is_some() {
            return;
        }
        let Some(p) = view
            .state
            .ai
            .connections
            .iter()
            .find(|p| p.id == id && p.revision == revision)
            .cloned()
        else {
            view.local_error = Some(zh!("host.ai.staleSelection").into());
            cx.notify();
            return;
        };
        if !self.enabled(view, &p) {
            return;
        }
        match self {
            Self::Edit | Self::SupplyKey | Self::ReplaceKey | Self::EnterModel => {
                let focus = match self {
                    Self::SupplyKey | Self::ReplaceKey => EditFocus::Key,
                    Self::EnterModel => EditFocus::Model,
                    _ => EditFocus::Name,
                };
                view.edit_ai(Some(&p), false, focus, None, window, cx);
            }
            Self::Default => view.save_edit(
                Field::AiDefault(p.id.clone()),
                Command::AiSettings(AiSettingsCommand::Default(p.id, revision)),
                cx,
            ),
            Self::List | Self::ChooseModel | Self::Verify => {
                view.ai_models_page = None;
                view.save_edit(
                    Field::AiProbe(p.id.clone()),
                    Command::AiSettings(AiSettingsCommand::Probe(
                        p.id,
                        revision,
                        self != Self::Verify,
                    )),
                    cx,
                )
            }
            Self::Delete => view.confirm_ai_delete(p, modal::origin(event), window, cx),
        }
    }
}

impl LibraryWindow {
    fn ai_row_actions(&self, p: &AiConnection, cx: &mut Context<Self>) -> Div {
        let primary = Action::primary(self, p);
        let id = p.id.clone();
        let revision = p.revision;
        let action = main_style::button(format!("ai-primary-{id}"))
            .outline()
            .label(primary.label())
            .accessibility_label(format!(zh!("manager.rowAction"), p.name, primary.label()))
            .disabled(!primary.enabled(self, p))
            .on_click(cx.listener(move |view, event, window, cx| {
                primary.run(&id, revision, view, event, window, cx);
            }));
        let owner = cx.weak_entity();
        let id = p.id.clone();
        let choices = [
            Action::Edit,
            Action::Default,
            Action::List,
            Action::Verify,
            Action::Delete,
        ]
        .into_iter()
        .filter(|a| {
            *a != primary
                && !(*a == Action::Default && p.is_default)
                && !(*a == Action::List && primary == Action::ChooseModel)
        })
        .map(|a| (a, a.enabled(self, p)))
        .collect::<Vec<_>>();
        let menu = main_style::button(format!("ai-more-{id}"))
            .ghost()
            .w(main_style::CONTROL_HEIGHT)
            .icon(palette::kit_icon(IconName::Ellipsis))
            .tooltip(zh!("palette.more"))
            .accessibility_label(format!(
                zh!("manager.rowAction"),
                p.name,
                zh!("palette.more")
            ))
            .disabled(!self.state.writable || self.state.activity.closing)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
                for &(action, enabled) in &choices {
                    if action == Action::Delete {
                        menu = menu.separator();
                    }
                    let id = id.clone();
                    let owner = owner.clone();
                    menu = menu.item(
                        design::menu_item(action.label())
                            .disabled(!enabled)
                            .on_click(move |event, window, app| {
                                let _ = owner.update(app, |view, cx| {
                                    action.run(&id, revision, view, event, window, cx);
                                });
                            }),
                    );
                }
                menu
            });
        design::actions().justify_end().child(action).child(menu)
    }

    fn ai_identity(&self, p: &AiConnection, cx: &App) -> impl IntoElement + use<> {
        let scale = self.manager.text_scale;
        let description = format!("{}\n{}", p.name, p.endpoint);
        design::compact_field()
            .child(
                design::inline_row()
                    .child(
                        design::section_title(p.name.clone(), scale)
                            .min_w_0()
                            .truncate(),
                    )
                    .when(p.is_default, |row| {
                        row.child(
                            design::inline_row()
                                .flex_none()
                                .gap(design::COMPACT_INSET)
                                .text_color(cx.theme().primary)
                                .child(palette::kit_icon(IconName::CircleCheck).size_4())
                                .child(design::emphasized_auxiliary(
                                    Label::new(zh!("host.ai.default")),
                                    scale,
                                )),
                        )
                    }),
            )
            .child(
                design::auxiliary(Label::new(p.endpoint.clone()), scale)
                    .min_w_0()
                    .truncate()
                    .text_color(cx.theme().muted_foreground),
            )
            .id(format!("ai-identity-{}", p.id))
            .tooltip(move |w, cx| design::tooltip(description.clone(), w, cx))
    }

    fn ai_profile(&self, p: &AiConnection, layout: Layout, cx: &mut Context<Self>) -> Div {
        let scale = self.manager.text_scale;
        let heading = self.ai_identity(p, cx);
        let mut model = design::inline_row().when(layout.compact, |row| {
            row.child(self.platform_hint(zh!("host.ai.model"), cx))
        });
        if p.model.is_empty() {
            model = model.child(
                self.platform_hint(zh!("host.ai.emptyModel"), cx)
                    .text_color(cx.theme().warning),
            );
        } else {
            let tooltip = p.model.clone();
            model = model.child(
                div()
                    .id(format!("ai-model-name-{}", p.id))
                    .min_w_0()
                    .child(
                        design::body(Label::new(p.model.clone()), scale)
                            .min_w_0()
                            .truncate(),
                    )
                    .tooltip(move |w, cx| design::tooltip(tooltip.clone(), w, cx)),
            );
        }
        let status = if p.key_ready {
            zh!("host.ai.keyReady")
        } else if p.has_key {
            zh!("host.ai.keyExpired")
        } else {
            zh!("host.ai.keyMissing")
        };
        let key = design::inline_row()
            .when(layout.compact, |row| {
                row.child(self.platform_hint(zh!("host.ai.key"), cx))
            })
            .when(!p.key_ready, |row| {
                row.child(
                    palette::kit_icon(IconName::CircleAlert)
                        .size_4()
                        .text_color(cx.theme().warning),
                )
            })
            .child(
                self.platform_hint(status, cx)
                    .when(!p.key_ready, |text| text.text_color(cx.theme().warning)),
            );
        let actions = self.ai_row_actions(p, cx);
        let row = if layout.compact {
            let info = design::compact_field()
                .child(heading)
                .child(model)
                .child(key);
            if layout.stacked {
                design::field().child(info).child(actions)
            } else {
                layout
                    .columns()
                    .child(info.flex_1())
                    .child(actions.flex_none())
            }
        } else {
            layout
                .columns()
                .child(div().min_w_0().flex_1().child(heading))
                .child(model.flex_1())
                .child(key.w(layout.key).flex_none())
                .child(actions.w(layout.actions).flex_none())
        };
        let probe = Field::AiProbe(p.id.clone());
        let feedback = self.edit_feedback(&probe, cx);
        // Never pair a failed or pending refresh with an older successful result.
        let show_probe = !self.page_edits.saving(&probe)
            && feedback.is_none()
            && self.state.ai_probe.contains_key(&p.id);
        design::field()
            .child(row)
            .when(!p.is_default, |d| {
                d.children(self.edit_feedback(&Field::AiDefault(p.id.clone()), cx))
            })
            .children(feedback)
            .when(show_probe, |d| d.child(self.ai_probe_results(p, cx)))
    }

    pub(super) fn ai_connections(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let layout = Layout::new(window, self.manager.text_scale);
        let title = self.platform_title(zh!("host.ai.connections"));
        let disabled = !self.state.writable || self.state.activity.closing;
        let presets = [
            (zh!("host.ai.addDeepSeek"), true),
            (zh!("host.ai.compatible"), false),
        ];
        let mut list = self.settings_card(cx);
        if self.state.ai.connections.is_empty() {
            let mut add = design::actions();
            for (label, preset) in presets {
                add = add.child(
                    main_style::button(label)
                        .when(preset, |b| b.primary())
                        .when(!preset, |b| b.outline())
                        .label(label)
                        .disabled(disabled)
                        .on_click(cx.listener(move |view, _, w, cx| {
                            view.edit_ai(None, preset, EditFocus::Name, None, w, cx);
                        })),
                );
            }
            return design::field().child(title).child(
                list.child(design::section_title(
                    zh!("host.ai.emptyTitle"),
                    self.manager.text_scale,
                ))
                .child(self.platform_hint(zh!("host.ai.emptyHint"), cx))
                .child(add),
            );
        }

        let owner = cx.weak_entity();
        let add = main_style::button("ai-add")
            .outline()
            .icon(palette::kit_icon(IconName::Plus))
            .label(zh!("host.ai.add"))
            .disabled(disabled)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
                for (label, preset) in presets {
                    let owner = owner.clone();
                    menu = menu.item(design::menu_item(label).on_click(move |_, w, app| {
                        let _ = owner.update(app, |view, cx| {
                            view.edit_ai(None, preset, EditFocus::Name, None, w, cx);
                        });
                    }));
                }
                menu
            });
        if !layout.compact {
            list = list.child(layout.heading(self.manager.text_scale, cx));
        }
        // Presentation order never changes the saved order or the command target.
        let profiles = &self.state.ai.connections;
        let ordered = profiles
            .iter()
            .filter(|p| p.is_default)
            .chain(profiles.iter().filter(|p| !p.is_default));
        for (index, p) in ordered.enumerate() {
            let group = if index == 0 && layout.compact {
                design::group()
            } else {
                design::divided_group(cx)
            };
            list = list.child(
                group
                    .id(format!("ai-connection-{}", p.id))
                    .child(self.ai_profile(p, layout, cx)),
            );
        }
        design::field()
            .child(design::actions().justify_between().child(title).child(add))
            .when(self.state.ai.default_connection().is_none(), |section| {
                section.child(design::feedback_row(
                    design::FeedbackTone::Warning,
                    zh!("host.ai.chooseDefault"),
                    self.manager.text_scale,
                    cx,
                ))
            })
            .child(list)
            .child(self.platform_hint(zh!("host.ai.modelHint"), cx))
    }
}
