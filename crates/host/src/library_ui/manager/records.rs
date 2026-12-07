use super::*;

impl LibraryWindow {
    pub(in crate::library_ui) fn manager_history(
        &self,
        package: &InstalledPackage,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut body = div().flex().flex_col().gap_2();
        let muted = cx.theme().muted_foreground;
        let id = &package.manifest.plugin_id;
        let previous = self.state.previous.get(id).into_iter().flatten();
        let current = self
            .state
            .sessions
            .get(id)
            .into_iter()
            .flat_map(|s| &s.executions);
        if let Some(latest) = self
            .state
            .sessions
            .get(id)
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
                            .text_size(AUXILIARY),
                    )
                    .child(Label::new(value.to_string())),
            );
        }
        let mut records = previous.chain(current).rev().peekable();
        if records.peek().is_some() {
            body = body.child(
                Label::new(lesportal_ui::zh!("host.library.sessionRecords")).text_size(CARD_TITLE),
            );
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
                            .text_size(AUXILIARY)
                            .text_color(muted),
                    ),
            );
        }
        body
    }

    pub(super) fn manager_retained(&self, cx: &mut Context<Self>) -> Div {
        let mut body = div().flex().flex_col().gap_2();
        let muted = cx.theme().muted_foreground;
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
                    .text_size(AUXILIARY)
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
                            .text_size(AUXILIARY),
                        )
                        .child(self.remove_saved_binding(b, cx)),
                );
            }
            body = body.child(entry);
        }
        body
    }
}
