//! Shared process-name search, multi-select and native icons for settings dialogs.
mod apps;

use super::*;
use crate::{catalog::wheel::WheelApp, main_style};
use gpui_kit::{App, Div, component::input::InputEvent, px};
use lesportal_ui::{
    design::{self, app_icon},
    zh,
};
use std::collections::BTreeMap;

struct Candidate {
    app: WheelApp,
    icon: Option<lesportal_ui::application_icon::ApplicationIcon>,
}

/// The list and its dialog can display the same icons without loading them twice.
pub(super) struct AppCatalog {
    candidates: BTreeMap<String, Candidate>,
    loading: bool,
}

impl AppCatalog {
    pub(super) fn load<T: 'static>(
        known: impl Iterator<Item = WheelApp>,
        w: &mut Window,
        cx: &mut Context<T>,
    ) -> Entity<Self> {
        let catalog = cx.new(|cx: &mut Context<Self>| {
            let load = cx.background_executor().spawn(async { apps::discover() });
            cx.spawn(async move |view, cx| {
                let found = load.await;
                let _ = view.update(cx, |v, cx| {
                    for candidate in found {
                        match v.candidates.entry(candidate.app.exe.clone()) {
                            // A stored selection keeps the application name shown when it was saved.
                            std::collections::btree_map::Entry::Occupied(mut old) => {
                                old.get_mut().icon = candidate.icon
                            }
                            std::collections::btree_map::Entry::Vacant(new) => {
                                new.insert(candidate);
                            }
                        }
                    }
                    v.loading = false;
                    cx.notify();
                });
            })
            .detach();
            cx.on_release_in(w, |v, w, cx| {
                for candidate in v.candidates.values_mut() {
                    if let Some(icon) = candidate.icon.take() {
                        cx.drop_image(icon.into_image(), Some(w));
                    }
                }
            })
            .detach();

            Self {
                candidates: known
                    .map(|app| (app.exe.clone(), Candidate { app, icon: None }))
                    .collect(),
                loading: true,
            }
        });
        cx.observe(&catalog, |_, _, cx| cx.notify()).detach();
        catalog
    }

    pub(super) fn icon(&self, exe: &str) -> impl IntoElement + use<> {
        app_icon(self.candidates.get(exe).and_then(|item| item.icon.clone()))
    }
}

pub(super) struct AppPicker {
    catalog: Entity<AppCatalog>,
    filter: Entity<InputState>,
    pub(super) selected: Vec<WheelApp>,
}

impl AppPicker {
    pub(super) fn new<T: 'static>(
        catalog: Entity<AppCatalog>,
        selected: Vec<WheelApp>,
        w: &mut Window,
        cx: &mut Context<T>,
    ) -> Self {
        let filter = cx.new(|cx| InputState::new(w, cx).placeholder(zh!("host.wheelScene.filter")));
        cx.subscribe_in(&filter, w, |_, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        Self {
            catalog,
            filter,
            selected,
        }
    }

    pub(super) fn toggle(&mut self, app: &WheelApp, checked: bool, cx: &mut App) {
        if checked {
            if !self.selected.iter().any(|a| a.exe == app.exe) {
                self.selected.push(app.clone());
            }
            self.catalog.update(cx, |catalog, _| {
                catalog
                    .candidates
                    .entry(app.exe.clone())
                    .or_insert_with(|| Candidate {
                        app: app.clone(),
                        icon: None,
                    });
            });
        } else {
            self.selected.retain(|a| a.exe != app.exe);
        }
    }

    pub(super) fn render<T: 'static>(
        &self,
        saving: bool,
        existing: Option<&BTreeMap<String, crate::desktop::AppRule>>,
        w: &Window,
        cx: &mut Context<T>,
        toggle: fn(&mut T, &WheelApp, bool, &mut Context<T>),
    ) -> Div {
        let scale = lesportal_ui::system_text_scale();
        let filter = self.filter.read(cx).value();
        let query = filter.trim().to_lowercase();
        let catalog = self.catalog.read(cx);
        let mut visible = catalog
            .candidates
            .values()
            .filter(|item| {
                item.app.exe.contains(&query) || item.app.name.to_lowercase().contains(&query)
            })
            .collect::<Vec<_>>();
        visible.sort_by_cached_key(|item| item.app.name.to_lowercase());
        // A portable or currently closed, unregistered executable is still selectable.
        let typed;
        if crate::desktop::AppRule::valid_exe(&query) && !catalog.candidates.contains_key(&query) {
            typed = Candidate {
                app: WheelApp {
                    exe: query.clone(),
                    name: filter.trim().to_owned(),
                },
                icon: None,
            };
            visible.push(&typed);
        }
        let mut list = design::field()
            .id("pick-app-options")
            .size_full()
            .gap(design::ROW_GAP);
        if visible.is_empty() {
            list = list.child(
                design::muted(
                    if catalog.loading {
                        zh!("host.wheelScene.loading")
                    } else {
                        zh!("host.wheelScene.noMatches")
                    },
                    scale,
                    cx,
                )
                .p(design::FIELD_GAP),
            );
        }
        for item in visible {
            let app = item.app.clone();
            let added = existing.is_some_and(|saved| saved.contains_key(&app.exe));
            let checked = added || self.selected.iter().any(|s| s.exe == app.exe);
            let accessible = if added {
                format!(
                    "{} · {} · {}",
                    app.name,
                    app.exe,
                    zh!("host.blacklist.added")
                )
            } else {
                format!("{} · {}", app.name, app.exe)
            };
            list = list.child(
                design::check_surface(
                    format!("pick-app-{}", app.exe),
                    checked,
                    saving || added,
                    design::CheckLayout::Scrolled(scale),
                    cx,
                )
                .accessibility_label(accessible.clone())
                .tooltip(accessible)
                .child(
                    design::inline_row()
                        .flex_1()
                        .child(app_icon(item.icon.clone()))
                        .child(
                            design::field()
                                .flex_1()
                                .gap_0()
                                .child(
                                    Label::new(app.name.clone())
                                        .map(|text| design::body(text, scale))
                                        .truncate(),
                                )
                                .when(existing.is_some() && app.name != app.exe, |name| {
                                    name.child(
                                        Label::new(app.exe.clone())
                                            .truncate()
                                            .text_color(cx.theme().muted_foreground)
                                            .map(|text| design::auxiliary(text, scale)),
                                    )
                                }),
                        )
                        .when(added, |row| {
                            row.child(
                                Label::new(zh!("host.blacklist.added"))
                                    .map(|text| design::auxiliary(text, scale)),
                            )
                        }),
                )
                .on_change(cx.listener(move |v, checked, _, cx| toggle(v, &app, *checked, cx))),
            );
        }
        // Even at larger Windows text sizes, keep a complete two-line row visible.
        let first_row = (design::BODY_LINE_HEIGHT + design::AUXILIARY_LINE_HEIGHT) * scale
            + (design::ROW_PADDING_Y.pixels() + design::LIST_INSET.pixels() + px(1.)) * 2.;
        let list_height = (w.viewport_size().height * 0.30)
            .min(px(240.))
            .max(first_row);
        let rows = design::list_surface(w, cx)
            .h(list_height)
            .w_full()
            .flex_shrink_0()
            .child(ScrollContainer::vertical(list).with_scrollbar());
        design::field()
            .w_full()
            .child(
                main_style::input(&self.filter)
                    .aria_label(zh!("host.wheelScene.filter"))
                    .cleanable(true)
                    .disabled(saving),
            )
            .child(rows)
    }
}
