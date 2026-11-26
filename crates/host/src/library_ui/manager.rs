use super::*;

impl LibraryWindow {
    pub(super) fn manager_view(&self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let mut body = div().flex().flex_col().gap_4();
        let muted = cx.theme().muted_foreground;
        if self.state.packages.is_empty() {
            let (title, description) = if self.state.writable {
                (
                    lesportal_ui::zh!("library.empty"),
                    lesportal_ui::zh!("library.emptyHint"),
                )
            } else if self.state.notice.is_some() {
                (
                    lesportal_ui::zh!("library.readFailed"),
                    lesportal_ui::zh!("library.readHelp"),
                )
            } else {
                (
                    lesportal_ui::zh!("library.loading"),
                    lesportal_ui::zh!("library.loadingHint"),
                )
            };
            let mut empty = Empty::new().header(
                EmptyHeader::new()
                    .title(EmptyTitle::new().text_2xl().child(Label::new(title)))
                    .description(EmptyDescription::new().child(Label::new(description))),
            );
            if self.state.writable {
                empty = empty.content(
                    EmptyContent::new()
                        .child(self.package_picker(None, cx).primary())
                        .child(self.pick_source(None, true, cx).outline()),
                );
            }
            body = body.child(empty);
        } else {
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(Label::new(lesportal_ui::zh!("library.heading")).text_lg())
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(self.package_picker(None, cx).outline())
                            .child(self.pick_source(None, true, cx).outline()),
                    ),
            );
            body = body.child(self.package_filters(cx));
            if self.state.packages.len() > 1 {
                let mut nav = div().flex().flex_wrap().gap_2();
                for (index, package) in self.state.packages.iter().enumerate() {
                    if !self.matches_filter(package) {
                        continue;
                    }
                    let id = package.manifest.plugin_id.clone();
                    nav = nav.child(
                        Button::new(("package", index))
                            .outline()
                            .selected(id == self.selected)
                            .toggled(id == self.selected)
                            .label(package.manifest.name.clone())
                            .tooltip(package.manifest.plugin_id.clone())
                            .on_click(cx.listener(move |v, _, win, cx| {
                                v.select(id.clone(), win, cx);
                            })),
                    );
                }
                body = body.child(nav);
            }
            if let Some(package) = self.package().filter(|p| self.matches_filter(p)) {
                body = body.child(self.details(package, cx));
            } else if !self.state.packages.iter().any(|p| self.matches_filter(p)) {
                body = body.child(
                    Label::new(lesportal_ui::zh!("host.library.emptyFilter"))
                        .text_size(lesportal_ui::SECONDARY_TEXT_SIZE),
                );
            }
        }
        for (id, progress) in &self.state.upgrades {
            if progress.phase == UpgradePhase::RecoveryFailed
                && !self
                    .state
                    .packages
                    .iter()
                    .any(|p| &p.manifest.plugin_id == id)
            {
                body = body.child(self.upgrade_panel(id, progress, cx));
            }
        }
        if !self.state.force_uninstalls.is_empty() {
            body = body.child(self.force_records(cx));
        }
        let previous = self
            .state
            .previous
            .get(&self.selected)
            .into_iter()
            .flatten();
        let current = self
            .state
            .sessions
            .get(&self.selected)
            .into_iter()
            .flat_map(|s| &s.executions);
        if let Some(latest) = self
            .state
            .sessions
            .get(&self.selected)
            .and_then(|s| s.executions.last())
            && latest.result_current()
            && let ExecutionState::Succeeded(value) = &latest.state
        {
            body = body.child(
                div()
                    .id("latest-action-result")
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        Label::new(lesportal_ui::zh!("host.library.latestResult"))
                            .text_size(lesportal_ui::SECONDARY_TEXT_SIZE),
                    )
                    .child(Label::new(value.to_string())),
            );
        }
        let mut records = previous.chain(current).rev().peekable();
        if records.peek().is_some() {
            body =
                body.child(Label::new(lesportal_ui::zh!("host.library.sessionRecords")).text_lg());
        }
        for (index, record) in records.take(100).enumerate() {
            let status = match &record.state {
                ExecutionState::Failed { code, .. } if !record.result_current() => {
                    format!(lesportal_ui::zh!("feedback.errorCode"), code = code)
                }
                state => state.label(),
            };
            body = body.child(
                div()
                    .id(("record", index))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .py_2()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(Label::new(status))
                    .child(
                        Label::new(format!("{}  ·  {}", record.action_id, record.id))
                            .text_size(lesportal_ui::SECONDARY_TEXT_SIZE)
                            .text_color(muted),
                    ),
            );
        }
        if !self.state.retained.is_empty() {
            body = body.child(Label::new(lesportal_ui::zh!("host.library.retainedData")).text_lg());
            for package in &self.state.retained {
                let mut entry = div()
                    .id(format!("retained-{}", package.manifest.plugin_id))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .py_2()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(Label::new(package.manifest.name.clone()))
                    .child(
                        Label::new(format!(
                            lesportal_ui::zh!("host.library.retainedArchive"),
                            package.manifest.plugin_id
                        ))
                        .text_size(lesportal_ui::SECONDARY_TEXT_SIZE)
                        .text_color(muted),
                    );
                if let Some(saved) = self.saved_parameters(package, true, cx) {
                    entry = entry.child(saved);
                }
                for (i, b) in self
                    .state
                    .activity
                    .bindings
                    .iter()
                    .filter(|b| b.plugin == package.manifest.plugin_id)
                    .enumerate()
                {
                    entry = entry.child(
                        div()
                            .id(("retained-binding", i))
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                Label::new(format!(
                                    lesportal_ui::zh!("host.library.retainedBinding"),
                                    b.key, b.action
                                ))
                                .text_size(lesportal_ui::SECONDARY_TEXT_SIZE),
                            )
                            .child(self.remove_saved_binding(b, cx)),
                    );
                }
                body = body.child(entry);
            }
        }
        body
    }
}
