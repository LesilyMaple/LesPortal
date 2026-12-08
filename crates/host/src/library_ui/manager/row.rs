use super::*;
use crate::library::GovernanceCommand;

impl LibraryWindow {
    pub(super) fn manager_row(
        &self,
        package: &InstalledPackage,
        summary: &Summary,
        index: usize,
        previous: Option<String>,
        next: Option<String>,
        cx: &mut Context<Self>,
    ) -> Div {
        let m = &package.manifest;
        let id = &m.plugin_id;
        let focus = &self.manager.rows[id];
        let open_id = id.clone();
        let key_id = id.clone();
        let mut status = if package.enabled {
            format!(zh!("manager.enabledStatus"), summary.text)
        } else if summary.text == zh!("manager.disabled") {
            summary.text.clone()
        } else {
            format!(zh!("manager.disabledStatus"), summary.text)
        };
        if let Some(note) = summary.note {
            status.push_str(" · ");
            status.push_str(note);
        }
        let label = match summary.action {
            RowAction::Disable => zh!("manager.disable"),
            RowAction::Enable => zh!("manager.enable"),
            RowAction::Inspect => zh!("manager.seeReason"),
            RowAction::Details => zh!("manager.seeDetails"),
        };
        let duplicate_name = self
            .state
            .packages
            .iter()
            .any(|p| p.manifest.name == m.name && p.manifest.plugin_id != *id);
        let mut text = div().flex().flex_col().min_w_0().gap_1().child(
            Label::new(m.name.clone())
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(BODY),
        );
        if duplicate_name {
            text = text.child(
                Label::new(id.clone())
                    .text_size(AUXILIARY)
                    .text_color(cx.theme().muted_foreground),
            );
        }
        let name = ListItem::new(format!("manager-row-{id}"))
            .track_focus(&focus.name)
            .min_w_0()
            .flex_1()
            .min_h(ROW_MIN_HEIGHT)
            .px_2()
            .rounded(CONTROL_RADIUS)
            .cursor_pointer()
            .border_2()
            .border_color(cx.theme().transparent)
            .focus(|s| s.border_color(cx.theme().ring))
            .accessibility_label(format!(zh!("manager.openRow"), m.name, status))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap_2()
                    .child(text)
                    .child(
                        div()
                            .rounded(STATUS_RADIUS)
                            .bg(self.surfaces.badge)
                            .px_2()
                            .py_0p5()
                            .child(Label::new(status).text_size(AUXILIARY)),
                    ),
            )
            .on_click(
                cx.listener(move |v, _, win, cx| v.open_manager_detail(open_id.clone(), win, cx)),
            )
            .on_key_down(cx.listener(move |v, e: &KeyDownEvent, win, cx| {
                if e.keystroke.modifiers != Default::default() {
                    return;
                }
                match e.keystroke.key.as_str() {
                    "enter" | "space" => v.open_manager_detail(key_id.clone(), win, cx),
                    "up" | "down" => {
                        let target = if e.keystroke.key == "up" {
                            previous.as_ref()
                        } else {
                            next.as_ref()
                        };
                        if let Some(target) = target {
                            v.focus_manager_row(target, win, cx);
                        }
                    }
                    _ => return,
                }
                cx.stop_propagation();
                win.prevent_default();
            }));
        let action = summary.action;
        let action_id = id.clone();
        let action_button = main_style::button(format!("manager-action-{id}"))
            .track_focus(&focus.action)
            .outline()
            .label(label)
            .accessibility_label(format!(zh!("manager.rowAction"), m.name, label))
            .disabled(
                matches!(action, RowAction::Enable | RowAction::Disable)
                    && (!self.state.writable || self.pending.is_some()),
            )
            .on_click(cx.listener(move |view, _, win, cx| {
                let Some(current) = view
                    .state
                    .packages
                    .iter()
                    .find(|p| p.manifest.plugin_id == action_id)
                else {
                    return;
                };
                if view.manager_summary(current).action != action {
                    return;
                }
                if matches!(action, RowAction::Enable | RowAction::Disable)
                    && (!view.state.writable || view.pending.is_some())
                {
                    return;
                }
                match action {
                    RowAction::Disable => {
                        view.send(Command::Disable(action_id.clone()), cx);
                        view.track_manager_toggle(&action_id, index, false, win, cx);
                    }
                    RowAction::Enable => {
                        view.manager.trust = Some((
                            action_id.clone(),
                            current.content_hash.clone(),
                            current.source.clone(),
                        ));
                        cx.notify();
                    }
                    RowAction::Inspect | RowAction::Details => {
                        view.open_manager_detail(action_id.clone(), win, cx)
                    }
                }
            }));
        let mut row = div()
            .flex()
            .flex_col()
            .min_w_0()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_h(ROW_MIN_HEIGHT)
                    .child(name)
                    .child(action_button),
            );
        if action == RowAction::Enable
            && self
                .manager
                .trust
                .as_ref()
                .is_some_and(|(current, hash, source)| {
                    current == id && hash == &package.content_hash && source == &package.source
                })
        {
            row = row.child(self.manager_trust_review(package, index, cx));
        }
        row
    }

    fn manager_trust_review(
        &self,
        package: &InstalledPackage,
        index: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let m = &package.manifest;
        let plugin = m.plugin_id.clone();
        let hash = package.content_hash.clone();
        let source = package.source.clone();
        let permissions = if m.requested_permissions.is_empty() {
            zh!("host.library.none").to_owned()
        } else {
            m.requested_permissions.join("、")
        };
        let secondary = |text: String| {
            Label::new(text)
                .text_size(AUXILIARY)
                .text_color(cx.theme().muted_foreground)
        };
        let mut review = div()
            .flex()
            .flex_col()
            .gap_2()
            .px_2()
            .py_2()
            .child(
                Label::new(format!(zh!("manager.trustTitle"), m.name, m.version))
                    .text_size(BODY)
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(secondary(format!(
                zh!("host.library.pluginIdentifier"),
                plugin
            )))
            .child(secondary(format!(
                zh!("host.library.publisher"),
                m.publisher.name
            )))
            .child(secondary(format!(zh!("host.library.source"), source)))
            .child(secondary(format!(zh!("library.fingerprint"), hash)))
            .child(secondary(format!(
                zh!("host.library.permissions"),
                permissions = permissions
            )));
        for line in self.state.dependency_details(m) {
            review = review.child(secondary(line));
        }
        review
            .child(Label::new(zh!("library.trustDetails")).text_size(AUXILIARY))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        main_style::button("manager-trust-confirm")
                            .track_focus(&self.manager.confirm_focus)
                            .outline()
                            .label(zh!("library.trust"))
                            .disabled(self.pending.is_some() || !self.state.writable)
                            .on_click(cx.listener(move |v, _, win, cx| {
                                if v.pending.is_some()
                                    || !v.state.writable
                                    || !v.state.packages.iter().any(|p| {
                                        !p.enabled
                                            && p.manifest.plugin_id == plugin
                                            && p.content_hash == hash
                                            && p.source == source
                                    })
                                {
                                    return;
                                }
                                v.manager.trust = None;
                                v.send(
                                    Command::Governance(GovernanceCommand::Trust {
                                        plugin: plugin.clone(),
                                        hash: hash.clone(),
                                        source: source.clone(),
                                    }),
                                    cx,
                                );
                                v.track_manager_toggle(&plugin, index, true, win, cx);
                            })),
                    )
                    .child(
                        main_style::button("manager-trust-cancel")
                            .outline()
                            .label(zh!("library.cancel"))
                            .on_click(cx.listener(|v, _, win, cx| {
                                if let Some((id, _, _)) = v.manager.trust.take() {
                                    v.focus_manager_row(&id, win, cx);
                                }
                                cx.notify();
                            })),
                    ),
            )
    }
}
