use super::*;

impl LibraryWindow {
    pub(super) fn manager_retained(&self, cx: &mut Context<Self>) -> Div {
        let scale = self.manager.text_scale;
        let actions = design::actions()
            .id("retained-actions")
            .child(self.manager_import_menu(cx));
        let mut body = design::field()
            .child(design::muted(zh!("manager.reinstallHint"), scale, cx))
            .child(actions);
        for package in &self.state.retained {
            let mut entry = design::compact_field()
                .id(format!("retained-{}", package.manifest.plugin_id))
                .py(design::ROW_PADDING_Y)
                .border_t(design::HAIRLINE.pixels())
                .border_color(cx.theme().border)
                .child(
                    design::body(Label::new(package.manifest.name.clone()), scale)
                        .whitespace_normal(),
                )
                .child(design::muted(
                    format!(
                        zh!("host.library.retainedArchive"),
                        package.manifest.plugin_id
                    ),
                    scale,
                    cx,
                ));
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
                    design::form_row()
                        .id(("retained-binding", i))
                        .flex_wrap()
                        .child(
                            design::auxiliary(
                                Label::new(format!(
                                    zh!("host.library.retainedBinding"),
                                    b.key, b.action
                                )),
                                scale,
                            )
                            .whitespace_normal(),
                        )
                        .child(self.remove_saved_binding(b, cx)),
                );
            }
            body = body.child(entry);
        }
        body
    }
}
