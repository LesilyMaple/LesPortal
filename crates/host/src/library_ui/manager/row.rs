use super::*;
use crate::library::GovernanceCommand;
use gpui_kit::{component::Icon, relative};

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
        let status = summary.row_text(package.enabled);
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
        let scale = self.manager.text_scale;
        let line_height = px(20.) * scale;
        let mut text = div().flex().flex_col().min_w_0().gap_1().child(
            div()
                .flex()
                .items_center()
                .min_w_0()
                .gap(px(8.))
                .child(
                    Label::new(m.name.clone())
                        .min_w_0()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(BODY * scale)
                        .line_height(line_height),
                )
                .child(
                    Icon::default()
                        .path("icons/chevron-right.svg")
                        .size_4()
                        .flex_shrink_0()
                        .text_color(cx.theme().muted_foreground),
                ),
        );
        if duplicate_name {
            text = text.child(
                Label::new(id.clone())
                    .text_size(AUXILIARY * scale)
                    .line_height(line_height)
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
            .child(text)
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
        let disabled = matches!(action, RowAction::Enable | RowAction::Disable)
            && (!self.state.writable || self.pending.is_some());
        let on_action = cx.listener(move |view, _, win, cx| {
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
        });
        let action_button = compact_button(
            format!("manager-action-{id}"),
            label,
            CompactButtonStyle::Outline,
            disabled,
            self.manager.control_size(),
            cx,
            |button| {
                button
                    .w_full()
                    .track_focus(&focus.action)
                    .accessibility_label(format!(zh!("manager.rowAction"), m.name, label))
                    .on_click(on_action)
            },
        )
        .w(px(96.) * scale)
        .flex_shrink_0();
        let status_id = id.clone();
        let status = div()
            .id(format!("manager-status-area-{id}"))
            .cursor_pointer()
            .on_click(cx.listener(move |view, _, win, cx| {
                view.open_manager_detail(status_id.clone(), win, cx);
            }))
            .flex()
            .items_center()
            .min_w_0()
            .child(
                div()
                    .min_w_0()
                    .max_w_full()
                    .rounded(STATUS_RADIUS)
                    .bg(self.surfaces.badge)
                    .px_2()
                    .py_0p5()
                    .child(
                        Label::new(status)
                            .id(format!("manager-status-{id}"))
                            .text_size(AUXILIARY * scale)
                            .line_height(line_height),
                    ),
            );
        let controls = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .min_w_0()
            .min_h(ROW_MIN_HEIGHT)
            .child(name);
        let content = if self.manager.wide_rows {
            controls
                .child(status.w(relative(0.4)).flex_shrink_0().self_stretch())
                .child(action_button)
        } else {
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .gap(px(8.))
                .pb_2()
                .child(controls.child(action_button))
                // Match the name's focus border so both text lines start together.
                .child(status.ml(px(2.)))
        };
        let mut row = div()
            .flex()
            .flex_col()
            .min_w_0()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(content);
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
        let size = self.manager.control_size();
        let secondary = |text: String| {
            Label::new(text)
                .text_size(size.text_size())
                .line_height(size.line_height())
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
                    .text_size(BODY * self.manager.text_scale)
                    .line_height(size.line_height())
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
        let on_confirm = cx.listener(move |v, _, win, cx| {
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
        });
        review
            .child(secondary(zh!("library.trustDetails").into()))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(compact_button(
                        "manager-trust-confirm",
                        zh!("library.trust"),
                        CompactButtonStyle::Outline,
                        self.pending.is_some() || !self.state.writable,
                        size,
                        cx,
                        |button| {
                            button
                                .track_focus(&self.manager.confirm_focus)
                                .on_click(on_confirm)
                        },
                    ))
                    .child(compact_button(
                        "manager-trust-cancel",
                        zh!("library.cancel"),
                        CompactButtonStyle::Outline,
                        false,
                        size,
                        cx,
                        |button| {
                            button.on_click(cx.listener(|v, _, win, cx| {
                                if let Some((id, _, _)) = v.manager.trust.take() {
                                    v.focus_manager_row(&id, win, cx);
                                }
                                cx.notify();
                            }))
                        },
                    )),
            )
    }
}
