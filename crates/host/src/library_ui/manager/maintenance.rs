use super::*;

impl LibraryWindow {
    pub(in crate::library_ui) fn maintenance_entries(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let mut body = Vec::new();
        // A failed recovery can leave no installed row from which to retry.
        for (id, progress) in &self.state.upgrades {
            if progress.phase == UpgradePhase::RecoveryFailed
                && !self
                    .state
                    .packages
                    .iter()
                    .any(|p| &p.manifest.plugin_id == id)
            {
                body.push(
                    self.surfaces
                        .card(cx)
                        .child(
                            design::card_title(
                                Label::new(format!(zh!("manager.recovery"), id)),
                                self.manager.text_scale,
                            )
                            .whitespace_normal(),
                        )
                        .child(
                            div()
                                .id(format!("manager-recovery-{id}"))
                                .child(self.upgrade_panel(id, progress, cx)),
                        ),
                );
            }
        }
        let records = self.state.force_uninstalls.len();
        let retained = self.state.retained.len();
        if body.is_empty() && records == 0 && retained == 0 {
            return body;
        }

        let mut heading = design::actions().child(
            div()
                .flex_grow(1.)
                .map(|v| design::card_title(v, self.manager.text_scale))
                .child(zh!("manager.maintenance")),
        );
        if records > 0 {
            let open = self.manager.force_open;
            heading = heading.child(
                main_style::button("manager-force-records")
                    .outline()
                    .label(format!(zh!("manager.forceRecords"), records))
                    .selected(open)
                    .toggled(open)
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.manager.force_open = !v.manager.force_open;
                        cx.notify();
                    })),
            );
            if open {
                body.push(self.surfaces.card(cx).child(self.force_records(cx)));
            }
        }
        if retained > 0 {
            let open = self.manager.retained_open;
            heading = heading.child(
                main_style::button("manager-retained")
                    .outline()
                    .label(format!(zh!("manager.retained"), retained))
                    .selected(open)
                    .toggled(open)
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.manager.retained_open = !v.manager.retained_open;
                        cx.notify();
                    })),
            );
            if open {
                body.push(self.surfaces.card(cx).child(self.manager_retained(cx)));
            }
        }
        body.insert(0, heading);
        body
    }
}
