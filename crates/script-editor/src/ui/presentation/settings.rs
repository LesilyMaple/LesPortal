//! The embedded editor shares controls and draft state with the standalone
//! window. Give each source its own working area inside the Host settings page.
use super::*;
use crate::ui::embedded::Embedded;

use lesportal_ui::design::SCROLL_GUTTER;
const SELECT_WIDTH: Pixels = px(200.);

// Align selectors across cards. Top alignment keeps validation text below a path
// or interpreter from moving its neighboring control.
fn paired_fields(primary: Div, selector: Div, wide: bool, scale: f32) -> Div {
    let selector = selector.flex_none().w(SELECT_WIDTH * scale).max_w_full();
    if wide {
        row()
            .items_start()
            .gap(design::space::LG)
            .child(primary.flex_1())
            .child(selector)
    } else {
        design::group().child(primary).child(selector)
    }
}

impl Editor {
    pub(in crate::ui) fn settings_editor(
        &self,
        e: &Embedded,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let scale = e.text_scale;
        let width = (e.hooks.content_width)(w);
        let wide = width >= px(600.) * scale;
        let short = w.viewport_size().height < px(580.) * scale || width < px(440.) * scale;
        let back = row()
            .flex_none()
            .child(
                div().flex_none().child(
                    self.back_button("script-back", "返回我的动作")
                        .disabled(self.is_busy())
                        .on_click(cx.listener(|v, _, w, cx| v.navigate(Navigation::List, w, cx))),
                ),
            )
            .child(self.editing_title(cx));
        let footer = self.footer(cx);
        // Share half of the host's 24 DIP top padding with the text button's hit area.
        // Move the whole page so the button also stays visible in the short viewport.
        let mut page = column().flex_1().min_h_0().mt(-design::PAGE_PADDING * 0.5);
        let mut viewport = column()
            .flex_1()
            .min_h_0()
            .gap(design::space::LG)
            // Put the scroll track in the host's 24 DIP page padding.
            .mr(-SCROLL_GUTTER)
            .pr(SCROLL_GUTTER)
            .pb(design::COMPACT_INSET)
            .id("embedded-script-form");
        if short {
            viewport = viewport.child(back);
        } else {
            page = page.child(back);
        }
        viewport = viewport.child(self.settings_groups(e, wide, w, cx).flex_none());
        if short {
            page.child(ScrollContainer::vertical(viewport.child(footer)).with_subtle_scrollbar())
        } else {
            page.child(ScrollContainer::vertical(viewport).with_subtle_scrollbar())
                .child(footer)
        }
    }

    fn settings_groups(
        &self,
        e: &Embedded,
        wide: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let scale = e.text_scale;
        let mut groups = column().gap(design::CARD_GAP);
        if self.read_only_record() {
            return groups.child(hint(crate::ui::embedded::READ_ONLY_HINT, cx));
        }
        let saved = self
            .selected
            .as_ref()
            .and_then(|id| self.entries.iter().find(|entry| &entry.id == id));
        if let Some(entry) = saved.filter(|entry| !entry.pending.is_empty()) {
            groups = groups.child(design::error(
                format!("待配置 · {}", entry.pending.join("；")),
                scale,
                cx,
            ));
        }
        let identity = row()
            .gap(design::GROUP_GAP)
            .when(self.supports_icons(), |line| {
                // Center the 44 px hit area on the 36 px name control.
                let icon = row()
                    .w(design::TARGET_HEIGHT)
                    .h(design::CONTROL_HEIGHT)
                    .child(self.icon_button(Some((&e.icon_focus, w)), cx));
                line.child(icon.flex_none())
            })
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child(self.input(&self.fields.name, "动作名称")),
            );
        let identity = design::compact_field()
            .child(identity)
            .children(self.field_issue(IssueField::Name, cx));
        let info = paired_fields(identity, self.source_field(cx), wide, scale);
        groups = groups.child(
            design::group_card(w, cx)
                .gap(design::FIELD_GAP)
                .child(design::card_title(Label::new("基本信息"), scale))
                .child(info),
        );
        groups = groups.child(self.action_settings(wide, scale, w, cx));
        if self.fields.source != Source::Shortcut
            && let Some(result) = self.result(cx)
        {
            groups = groups.child(design::group_card(w, cx).child(result));
        }
        groups
    }

    fn action_settings(&self, wide: bool, scale: f32, w: &Window, cx: &mut Context<Self>) -> Div {
        let f = &self.fields;
        let mut group = design::group_card(w, cx)
            .child(design::card_title(Label::new(f.source.label()), scale));
        if f.source == Source::Shortcut {
            return group.child(self.shortcut_form(cx));
        }
        group = group.gap(design::space::LG);
        let mode = self.mode_field(cx);
        if f.source == Source::Program {
            group = group
                .child(paired_fields(self.action_content(cx), mode, wide, scale))
                .child(self.arguments(false, cx));
        } else {
            let runtime = paired_fields(
                self.environment(cx),
                mode,
                wide && f.interpreter != Interpreter::Custom,
                scale,
            );
            if f.source == Source::File {
                group = group.child(self.action_content(cx)).child(runtime);
            } else {
                let write = column()
                    .child(self.action_content(cx))
                    .children(self.example(cx));
                // A custom interpreter has a multi-field profile. Keep it below the script.
                group = if f.interpreter == Interpreter::Custom {
                    group.child(write).child(runtime)
                } else {
                    group.child(runtime).child(write)
                };
            }
        }

        group
            .child(self.options_toggle(cx))
            .children(self.collapsed_issues(cx))
            .when(!self.settings, |group| {
                group.when_some(
                    self.location_issue(PathField::Directory, cx),
                    |group, reason| group.child(design::error(reason.to_owned(), scale, cx)),
                )
            })
            .when(self.settings, |group| group.child(self.options(cx)))
    }
}
