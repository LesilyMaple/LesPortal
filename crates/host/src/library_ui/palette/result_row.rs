use super::{Candidate, Palette, icons::action_tile};
use gpui_kit::{
    App, Pixels, Role,
    assets::IconName,
    component::{ActiveTheme, label::Label},
    prelude::*,
    relative,
};
use lesportal_ui::{design, kit_icon, zh};
use std::collections::HashMap;

/// Resolve names once across the entire catalog. Filtering, ranking and scrolling
/// must not change how a pair of otherwise identical commands is distinguished.
pub(super) fn prepare_titles(candidates: &mut [Candidate]) {
    for candidate in candidates.iter_mut() {
        candidate.display_title = candidate.row_title();
    }
    for level in 0..3 {
        let mut counts = HashMap::<_, usize>::new();
        for candidate in candidates.iter() {
            *counts.entry(candidate.display_title.clone()).or_default() += 1;
        }
        if counts.len() == candidates.len() {
            break;
        }
        for candidate in candidates.iter_mut() {
            if counts[&candidate.display_title] == 1 {
                continue;
            }
            let entry = &candidate.entry;
            let mut source = entry.plugin_name.clone();
            if level > 0 && entry.action_title != entry.title && entry.action_title != source {
                source.push_str(" · ");
                source.push_str(&entry.action_title);
            }
            if level == 2 {
                let id = format!("{:?}-{}", entry.target, candidate.use_query);
                source.push_str(&format!(" · {:08X}", crc32fast::hash(id.as_bytes())));
            }
            candidate.display_title = format!(
                zh!("palette.disambiguated"),
                title = candidate.row_title(),
                source = source,
            );
        }
    }
}

pub(in crate::library_ui) fn result_row_height(scale: f32) -> Pixels {
    design::panel_row_height(scale).pixels()
}

impl Candidate {
    /// Only explain matches on human-readable metadata. An explicit text
    /// route takes the query as input and need not match its name at all.
    fn match_source(&self, needle: &str) -> Option<&str> {
        let [title, action, plugin, ..] = self.search_fields();
        if self.use_query || needle.is_empty() || title.contains(needle) {
            return None;
        }
        if action.contains(needle) {
            return Some(&self.entry.action_title);
        }
        plugin.contains(needle).then_some(&self.entry.plugin_name)
    }

    pub(super) fn result_row(
        &self,
        panel: &Palette,
        selected: bool,
        lift: Option<Pixels>,
        cx: &App,
    ) -> design::ListRow {
        let state = &panel.state;
        let needle = panel.needle.as_str();
        let scale = panel.text_scale;
        let busy = panel.busy();
        let entry = &self.entry;
        let title = self.row_title();
        // Split only the suffix we added, never parentheses in a user's own
        // command. Confirmation, tooltips and the accessible name stay intact.
        let source = self
            .display_title
            .strip_prefix(title.as_str())
            .filter(|suffix| !suffix.is_empty())
            .or_else(|| self.match_source(needle));
        let mut detail = vec![self.display_title.as_str()];
        if self.display_title == title && self.display_title != entry.plugin_name {
            detail.push(&entry.plugin_name);
        }
        if (entry.target.config.is_some() || source == Some(entry.action_title.as_str()))
            && !detail.contains(&entry.action_title.as_str())
        {
            detail.push(&entry.action_title);
        }
        let favorite = state.favorites.contains(&entry.target);
        if favorite {
            detail.push(zh!("palette.favorite"));
        }
        if !self.use_query && entry.context_match(&panel.context) == Some(true) {
            detail.push(zh!("palette.contextual"));
        }
        let description = detail.join(" · ");
        let height = design::panel_row_height(scale);
        let highlight = !self.use_query && !needle.is_empty();
        let name = design::body(Label::new(title), scale)
            .min_w_0()
            .truncate()
            .when(highlight, |label| label.highlights(needle))
            .when(self.use_query, |label| label.text_ellipsis_middle());
        let content = design::panel_content(height, selected, lift, cx)
            .when(panel.menu_save.is_some(), |row| {
                row.text_color(cx.theme().foreground)
            })
            .child(action_tile(state, &entry.target, cx))
            .child(
                design::inline_row()
                    .flex_1()
                    .child(name)
                    .when(favorite, |group| {
                        group.child(
                            design::sized_icon(
                                kit_icon(IconName::StarFill),
                                design::INDICATOR_ICON_SIZE,
                            )
                            .text_color(cx.theme().warning),
                        )
                    }),
            )
            .when_some(source, |row, source| {
                // Keep the distinguishing action or short ID visible even
                // when both commands share a very long prefix.
                row.child(
                    design::text(
                        Label::new(source.to_owned())
                            .when(highlight, |label| label.highlights(needle)),
                        design::TYPE_RESULT_HINT,
                        scale,
                    )
                    .max_w(relative(0.45))
                    .min_w_0()
                    .flex_shrink_0()
                    .truncate()
                    .text_ellipsis_start()
                    .text_color(cx.theme().muted_foreground),
                )
            });
        design::panel_option(
            format!("target-{:?}-{}", entry.target, self.use_query),
            scale,
            busy,
            cx,
        )
        .role(Role::ListBoxOption)
        .aria_selected(selected)
        .accessibility_label(description.clone())
        .tooltip(move |window, cx| design::tooltip(description.clone(), window, cx))
        .child(design::panel_face(
            content,
            busy || selected || lift.is_some(),
        ))
    }
}
