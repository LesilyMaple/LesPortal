mod add;

use super::{
    app_picker::{AppCatalog, AppPicker},
    page_edits::Field,
    *,
};
use crate::{
    catalog::wheel::WheelApp,
    desktop::{AppRule, BlacklistChange, BlacklistField, BlockedEntries},
    library::ActivityCommand,
    main_style,
};
use gpui_kit::{
    Anchor, Div, Focusable, Pixels,
    assets::IconName,
    component::{input::InputEvent, menu::DropdownMenu},
    px,
};
use lesportal_ui::{design, zh};
use std::collections::BTreeMap;

type Rules = BTreeMap<String, AppRule>;
const ENTRIES: [(&str, BlacklistField); 3] = [
    (zh!("host.blacklist.shortcut"), BlacklistField::Shortcuts),
    (zh!("library.palette"), BlacklistField::Panel),
    (zh!("host.shell.wheel"), BlacklistField::Wheel),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum RuleScope {
    All,
    Enabled,
    Paused,
}

impl RuleScope {
    fn includes(self, blocked: BlockedEntries) -> bool {
        let paused = blocked == BlockedEntries::default();
        match self {
            Self::All => true,
            Self::Enabled => !paused,
            Self::Paused => paused,
        }
    }
}

pub(super) struct BlacklistPage {
    scope: RuleScope,
    search: Entity<InputState>,
    catalog: Entity<AppCatalog>,
}

impl BlacklistPage {
    fn new(rules: &Rules, window: &mut Window, cx: &mut Context<LibraryWindow>) -> Self {
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder(zh!("host.blacklist.search")));
        cx.subscribe_in(&search, window, |_, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        let known = rules.iter().map(|(exe, rule)| WheelApp {
            exe: exe.clone(),
            name: rule.name.clone(),
        });
        Self {
            scope: RuleScope::All,
            search,
            catalog: AppCatalog::load(known, window, cx),
        }
    }

    fn reset(&mut self, window: &mut Window, cx: &mut Context<LibraryWindow>) {
        self.scope = RuleScope::All;
        self.search.update(cx, |q, cx| q.set_value("", window, cx));
        cx.notify();
    }
}

fn rule_summary(blocked: BlockedEntries) -> String {
    let count = [blocked.shortcuts, blocked.panel, blocked.wheel]
        .into_iter()
        .filter(|enabled| *enabled)
        .count();
    if count == 0 {
        zh!("host.catalog.paused").into()
    } else if blocked == BlockedEntries::ALL {
        zh!("host.blacklist.all").into()
    } else {
        format!(zh!("host.blacklist.partial"), count)
    }
}

// The same three fields drive the modal, compact rows and desktop column headers.
fn choices<T: 'static>(
    exe: &str,
    mut blocked: BlockedEntries,
    column: Option<Pixels>,
    disabled: impl Fn(BlacklistField) -> bool,
    scale: f32,
    cx: &Context<T>,
    change: impl Fn(&mut T, BlacklistField, bool, &mut Context<T>) + Clone + 'static,
) -> Div {
    let mut row = if column.is_some() {
        design::inline_row().gap_0()
    } else {
        design::actions()
    };
    for (label, field) in ENTRIES {
        let change = change.clone();
        let name = if exe.is_empty() {
            label.to_owned()
        } else {
            format!(zh!("host.blacklist.choice"), exe, label)
        };
        let target = design::check_surface(
            format!("block-{exe}-{label}"),
            *blocked.field_mut(field),
            disabled(field),
            design::CheckLayout::Rule {
                scale,
                label: column.is_none().then_some(label),
            },
            cx,
        )
        .accessibility_label(name.clone())
        .tooltip(name)
        .on_change(
            cx.listener(move |view, checked: &bool, _, cx| change(view, field, *checked, cx)),
        );
        row = if let Some(width) = column {
            row.child(
                div()
                    .w(width - design::FIELD_GAP.pixels())
                    .mx(design::COMPACT_INSET)
                    .child(target),
            )
        } else {
            row.child(target)
        };
    }
    row
}

impl LibraryWindow {
    fn blacklist_editable(&self) -> bool {
        self.page == ShellPage::AppBlacklist
            && self.state.writable
            && self.pending.is_none()
            && !self.state.activity.closing
    }

    fn save_blacklist(&mut self, change: BlacklistChange, cx: &mut Context<Self>) {
        if !self.blacklist_editable() {
            return;
        }
        let (exe, field) = match &change {
            // Additions belong to the picker dialog.
            BlacklistChange::Add(_) => return,
            BlacklistChange::SetEntry { exe, field, .. } => (exe, Some(*field)),
            BlacklistChange::SetRule { exe, .. } => (exe, None),
        };
        if !self.state.activity.desktop.app_blacklist.contains_key(exe) {
            return;
        }
        self.save_edit(
            Field::Blacklist(exe.clone(), field),
            Command::Activity(ActivityCommand::Blacklist(change)),
            cx,
        );
    }

    fn blacklist_menu(&self, exe: &str, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let owner = cx.weak_entity();
        let target = exe.to_owned();
        main_style::button(format!("blacklist-menu-{exe}"))
            .ghost()
            .w(main_style::CONTROL_HEIGHT)
            .icon(palette::kit_icon(IconName::Ellipsis))
            .accessibility_label(format!("{} · {}", exe, zh!("palette.more")))
            .tooltip(zh!("palette.more"))
            .disabled(
                !self.blacklist_editable()
                    || self
                        .page_edits
                        .saving(&Field::Blacklist(exe.to_owned(), None)),
            )
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                let item = |label: &'static str, next: Option<BlockedEntries>| {
                    let owner = owner.clone();
                    let exe = target.clone();
                    design::menu_item(label).on_click(move |_, _, app| {
                        let _ = owner.update(app, |view, cx| {
                            view.save_blacklist(
                                BlacklistChange::SetRule {
                                    exe: exe.clone(),
                                    blocked: next,
                                },
                                cx,
                            )
                        });
                    })
                };
                menu.item(item(zh!("host.blacklist.all"), Some(BlockedEntries::ALL)))
                    .item(item(
                        zh!("host.blacklist.none"),
                        Some(BlockedEntries::default()),
                    ))
                    .separator()
                    .item(item(zh!("host.blacklist.remove"), None))
            })
    }

    pub(super) fn blacklist_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let rules = &self.state.activity.desktop.app_blacklist;
        if self.app_blacklist.is_none() {
            self.app_blacklist = Some(BlacklistPage::new(rules, window, cx));
        }
        let page = self.app_blacklist.as_ref().unwrap();
        let scale = self.manager.text_scale;
        let width = window.viewport_size().width
            - shell::sidebar_layout(window).1
            - main_style::PAGE_PADDING * 2.;
        let inner = width - (design::LIST_INSET.pixels() + design::HAIRLINE.pixels()) * 2.;
        let column = (inner >= px(560.) * scale).then_some(px(98.) * scale);
        let muted = cx.theme().muted_foreground;
        let busy = !self.blacklist_editable();
        let add = main_style::button("blacklist-add")
            .primary()
            .icon(palette::kit_icon(IconName::Plus))
            .label(zh!("host.blacklist.add"))
            .disabled(busy)
            .on_click(cx.listener(|view, event, window, cx| {
                view.add_blacklist_apps(modal::origin(event), window, cx)
            }));
        let mut body = design::group()
            .map(|text| design::body(text, scale))
            .when(!self.state.writable, |v| {
                v.child(design::muted(zh!("host.shell.settingsReadOnly"), scale, cx))
            });
        let help = design::compact_field()
            .child(
                design::body(Label::new(zh!("host.blacklist.description")), scale)
                    .whitespace_normal(),
            )
            .child(design::muted(zh!("host.blacklist.hint"), scale, cx));
        if rules.is_empty() {
            return body
                .child(
                    self.surfaces
                        .card(cx)
                        .child(design::card_title(
                            Label::new(zh!("host.blacklist.empty")),
                            scale,
                        ))
                        .child(help)
                        .child(design::actions().child(add)),
                )
                .children(self.blacklist_form_feedback(cx));
        }
        let query = page.search.read(cx).value().trim().to_lowercase();
        let mut rows = rules
            .iter()
            .filter(|(exe, rule)| exe.contains(&query) || rule.name.to_lowercase().contains(&query))
            .collect::<Vec<_>>();
        // Counts follow the query, before the state filter. Only use the confirmed
        // snapshot so a rejected write cannot make the affected row disappear.
        let total = rows.len();
        let paused = rows
            .iter()
            .filter(|(_, rule)| RuleScope::Paused.includes(rule.blocked))
            .count();
        let mut filters = design::filters();
        for (id, scope, title, count) in [
            (
                "blacklist-all",
                RuleScope::All,
                zh!("host.governance.filterAll"),
                total,
            ),
            (
                "blacklist-enabled",
                RuleScope::Enabled,
                zh!("host.blacklist.enabled"),
                total - paused,
            ),
            (
                "blacklist-paused",
                RuleScope::Paused,
                zh!("host.catalog.paused"),
                paused,
            ),
        ] {
            filters = filters.child(
                design::filter_button(id, page.scope == scope, cx)
                    .label(format!("{title} {count}"))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if let Some(page) = &mut view.app_blacklist {
                            page.scope = scope;
                            cx.notify();
                        }
                    })),
            );
        }
        rows.retain(|(_, rule)| page.scope.includes(rule.blocked));
        rows.sort_by_cached_key(|(_, rule)| rule.name.to_lowercase());
        let narrow = width < px(385.) * scale;
        body = body
            .child(
                design::field()
                    .child(
                        design::form_row()
                            .when(narrow, |v| v.flex_col().items_start())
                            .child(
                                div()
                                    .min_w_0()
                                    .when_else(narrow, |v| v.w_full(), |v| v.flex_1())
                                    .child(
                                        main_style::input(&page.search)
                                            .prefix(palette::kit_icon(IconName::Search))
                                            .cleanable(true)
                                            .aria_label(zh!("host.blacklist.search")),
                                    ),
                            )
                            .child(add),
                    )
                    .child(filters),
            )
            .children(self.blacklist_form_feedback(cx));
        if rows.is_empty() {
            return body.child(
                self.surfaces.card(cx).child(
                    design::form_row()
                        .flex_wrap()
                        .child(design::muted(zh!("host.wheelScene.noMatches"), scale, cx))
                        .child(
                            main_style::button("blacklist-reset")
                                .outline()
                                .label(zh!("host.task.resetFilters"))
                                .on_click(cx.listener(|view, _, w, cx| {
                                    if let Some(page) = &mut view.app_blacklist {
                                        page.reset(w, cx);
                                        page.search.focus_handle(cx).focus(w, cx);
                                    }
                                })),
                        ),
                ),
            );
        }
        body = body.child(help);
        // Cells provide the vertical inset so the first/last row and
        // divider share the same spacing. Only the checkbox and menu respond.
        let mut table = self
            .surfaces
            .card(cx)
            .gap_0()
            .px(design::LIST_INSET)
            .py_0()
            .flex_none();
        if let Some(width) = column {
            table = table.child(
                div()
                    .flex()
                    .items_center()
                    .py(design::ROW_PADDING_Y)
                    .text_color(muted)
                    .map(|text| design::auxiliary(text, scale))
                    .child(div().flex_1().child(zh!("host.blacklist.app")))
                    .children(
                        ENTRIES
                            .map(|(label, _)| div().flex().w(width).justify_center().child(label)),
                    )
                    .child(div().w(main_style::CONTROL_HEIGHT)),
            );
        }
        for (i, (exe, rule)) in rows.into_iter().enumerate() {
            let target = exe.clone();
            let controls = choices(
                exe,
                rule.blocked,
                column,
                |field| {
                    busy || self
                        .page_edits
                        .saving(&Field::Blacklist(exe.clone(), Some(field)))
                },
                scale,
                cx,
                move |v, field, checked, cx| {
                    v.save_blacklist(
                        BlacklistChange::SetEntry {
                            exe: target.clone(),
                            field,
                            blocked: checked,
                        },
                        cx,
                    )
                },
            );
            let status = rule_summary(rule.blocked);
            let description = format!("{} · {exe} · {status}", rule.name);
            let identity = design::inline_row()
                .id(format!("blacklist-name-{exe}"))
                .tooltip(move |w, cx| design::tooltip(description.clone(), w, cx))
                .flex_1()
                .child(page.catalog.read(cx).icon(exe))
                .child(
                    design::field()
                        .gap_0()
                        .min_w_0()
                        .flex_1()
                        .child(
                            Label::new(rule.name.clone())
                                .map(|text| design::body(text, scale))
                                .truncate(),
                        )
                        .child(
                            design::inline_row()
                                .gap(design::COMPACT_INSET)
                                .child(design::muted(status, scale, cx).flex_none())
                                .child(design::muted(exe.clone(), scale, cx).truncate().min_w_0()),
                        ),
                );
            let menu = self.blacklist_menu(exe, cx);
            let row = div()
                .id(format!("blacklist-row-{exe}"))
                .flex()
                .min_w_0()
                .py(design::ROW_PADDING_Y)
                .flex_none()
                .when(i > 0 || column.is_some(), |r| {
                    r.border_t(design::HAIRLINE.pixels())
                        .border_color(cx.theme().border)
                });
            table = table
                .child(if column.is_some() {
                    row.items_center()
                        .child(identity)
                        .child(controls)
                        .child(menu)
                } else {
                    row.flex_col()
                        .gap(design::FIELD_GAP)
                        .child(design::inline_row().child(identity).child(menu))
                        .child(controls)
                })
                .children(self.edit_feedback(&Field::Blacklist(exe.clone(), None), cx));
            for (label, field) in ENTRIES {
                if let Some(feedback) =
                    self.edit_feedback(&Field::Blacklist(exe.clone(), Some(field)), cx)
                {
                    table = table.child(
                        design::compact_field()
                            .child(design::muted(label, scale, cx))
                            .child(feedback),
                    );
                }
            }
        }
        body.child(table)
            .child(design::muted(zh!("host.blacklist.pausedHint"), scale, cx))
    }
}
