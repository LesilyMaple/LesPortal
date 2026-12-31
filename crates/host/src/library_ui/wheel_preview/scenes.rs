use super::*;
use crate::catalog::wheel::WheelApp;

fn app_matches(app: &WheelApp, query: &str) -> bool {
    app.name.to_lowercase().contains(query) || app.exe.to_lowercase().contains(query)
}

pub(super) fn matches(scene: &WheelScene, query: &str) -> bool {
    query.is_empty()
        || scene.name().to_lowercase().contains(query)
        || scene.apps.iter().any(|app| app_matches(app, query))
}

fn summary(scene: &WheelScene, query: &str) -> Option<String> {
    let first = scene.apps.first()?;
    if !query.is_empty()
        && let Some(app) = scene.apps.iter().find(|app| app_matches(app, query))
    {
        return Some(format!("{} · {}", app.name, app.exe));
    }
    Some(match scene.apps.as_slice() {
        [one] => one.name.clone(),
        [one, two] => format!("{}、{}", one.name, two.name),
        apps => format!(zh!("host.wheelScene.appsSummary"), first.name, apps.len()),
    })
}

fn programs(scene: &WheelScene) -> String {
    scene
        .apps
        .iter()
        .map(|app| app.name.as_str())
        .collect::<Vec<_>>()
        .join("、")
}

impl LibraryWindow {
    pub(super) fn scene_list(
        &self,
        scenes: Vec<&WheelScene>,
        stacked: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let scale = self.manager.text_scale;
        let busy =
            !self.state.writable || self.state.activity.closing || self.wheel_overview.saving;
        let query = self.wheel_overview.query(cx);
        let mut list = div()
            .id("wheel-scene-list")
            .role(gpui_kit::Role::ListBox)
            .aria_label(zh!("wheel.scene.list"))
            .size_full();
        let mut category = None;
        for scene in scenes {
            let id = scene.id.clone();
            let active = self.preview_scope == id;
            let icon = match id.as_str() {
                "" => IconName::Globe,
                TASKBAR_SCENE => IconName::PanelBottom,
                DESKTOP_SCENE => IconName::Monitor,
                _ => IconName::AppWindow,
            };
            let detail = summary(scene, &query);
            let full = if scene.apps.is_empty() {
                scene.name().to_owned()
            } else {
                format!("{} · {}", scene.name(), programs(scene))
            };
            let row = design::list_row(format!("wheel-scene-{id}"), active, false, cx)
                .role(gpui_kit::Role::ListBoxOption)
                .aria_selected(active)
                .focusable()
                .tab_stop(true)
                .accessibility_label(full.clone())
                .tooltip(move |w, cx| design::tooltip(full.clone(), w, cx))
                .scene(scale)
                .child(
                    design::inline_row()
                        .w_full()
                        .child(lesportal_ui::kit_icon(icon).size_4().flex_shrink_0())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Label::new(scene.name().to_owned()).truncate().map(|text| {
                                    if active {
                                        design::medium_body(text, scale)
                                    } else {
                                        design::body(text, scale)
                                    }
                                }))
                                .when_some(detail, |el, text| {
                                    el.child(design::muted(text, scale, cx).truncate())
                                }),
                        ),
                )
                .on_click(cx.listener(move |v, _, _, cx| {
                    if v.page == ShellPage::Wheel
                        && let Some(scene) = v.state.wheel.scene(&id)
                        && matches(scene, &v.wheel_overview.query(cx))
                    {
                        v.preview_scope.clone_from(&id);
                        cx.notify();
                    }
                }));
            let builtin = scene.is_builtin();
            // Keep exactly one scroll target per scene, regardless of headings.
            let heading = query.is_empty() && category != Some(builtin);
            category = Some(builtin);
            list = list.child(
                div()
                    .when(heading, |el| {
                        el.child(
                            design::muted(
                                if builtin {
                                    zh!("host.wheelScene.system")
                                } else {
                                    zh!("host.wheelScene.custom")
                                },
                                scale,
                                cx,
                            )
                            .px(design::FIELD_GAP)
                            .py(design::COMPACT_INSET),
                        )
                    })
                    .child(row),
            );
        }
        if category.is_none() {
            list = list.child(design::muted(zh!("wheel.scene.noMatch"), scale, cx));
        } else if query.is_empty() && category == Some(true) {
            list = list.child(
                design::muted(zh!("host.wheelScene.noApps"), scale, cx)
                    .whitespace_normal()
                    .p(design::FIELD_GAP),
            );
        }
        let filter = main_style::input(&self.wheel_overview.filter)
            .prefix(
                lesportal_ui::kit_icon(IconName::Search)
                    .size_4()
                    .text_color(cx.theme().muted_foreground),
            )
            .cleanable(true)
            .aria_label(zh!("host.wheelScene.search"));
        let add = main_style::button("wheel-scene-add")
            .outline()
            .icon(lesportal_ui::kit_icon(IconName::Plus))
            .accessibility_label(zh!("host.wheelScene.add"))
            .disabled(busy)
            .on_click(cx.listener(|v, event: &ClickEvent, w, cx| {
                v.open_scene_form(false, modal::origin(event), w, cx)
            }));
        let rows = ScrollContainer::tracked_vertical(
            "wheel-scene-scroll",
            &self.wheel_overview.scroll,
            list,
            cx,
        )
        .with_scrollbar();
        if stacked {
            return design::field()
                .w_full()
                .flex_shrink_0()
                .child(
                    design::inline_row()
                        .w_full()
                        .child(div().min_w_0().flex_1().child(filter))
                        .child(add.tooltip(zh!("host.wheelScene.add"))),
                )
                .child(div().h(design::ROW_MIN_HEIGHT * (3. * scale)).child(rows));
        }
        design::field()
            .w(relative(SCENE_LIST_SHARE))
            .h_full()
            .flex_shrink_0()
            .pr(design::LIST_INSET)
            .border_r(design::HAIRLINE.pixels())
            .border_color(cx.theme().border)
            .child(filter)
            .child(div().flex_1().min_h_0().child(rows))
            .child(add.w_full().label(zh!("host.wheelScene.add")))
    }

    pub(super) fn scene_header(&self, scene: &WheelScene, cx: &mut Context<Self>) -> Div {
        let scale = self.manager.text_scale;
        let busy =
            !self.state.writable || self.state.activity.closing || self.wheel_overview.saving;
        let hint = if scene.id.is_empty() {
            zh!("host.wheelScene.globalHint").to_owned()
        } else if scene.is_builtin() {
            zh!("host.wheelScene.inheritHint").to_owned()
        } else {
            programs(scene)
        };
        let full = format!("{} · {}", scene.name(), hint);
        design::inline_row()
            .w_full()
            .flex_shrink_0()
            .child(
                div()
                    .id("wheel-current-scene")
                    .flex_1()
                    .min_w_0()
                    .child(design::card_title(
                        Label::new(scene.name().to_owned()).truncate(),
                        scale,
                    ))
                    .child(design::muted(hint, scale, cx).truncate())
                    .tooltip(move |w, cx| design::tooltip(full.clone(), w, cx)),
            )
            .when(!scene.is_builtin(), |el| {
                el.child(
                    design::actions()
                        .child(
                            main_style::button("wheel-scene-edit")
                                .outline()
                                .icon(lesportal_ui::kit_icon(IconName::Pencil))
                                .label(zh!("wheel.scene.edit"))
                                .disabled(busy)
                                .on_click(cx.listener(|v, event: &ClickEvent, w, cx| {
                                    v.open_scene_form(true, modal::origin(event), w, cx)
                                })),
                        )
                        .child(
                            main_style::button("wheel-scene-delete")
                                .ghost()
                                .icon(lesportal_ui::kit_icon(IconName::Trash))
                                .accessibility_label(zh!("host.wheelScene.delete"))
                                .tooltip(zh!("host.wheelScene.delete"))
                                .disabled(busy)
                                .on_click(cx.listener(|v, event: &ClickEvent, w, cx| {
                                    v.confirm_scene_removal(modal::origin(event), w, cx)
                                })),
                        ),
                )
            })
    }

    pub(super) fn empty_scenes(&self, cx: &mut Context<Self>) -> Div {
        let scale = self.manager.text_scale;
        design::group()
            .size_full()
            .justify_center()
            .items_center()
            .child(design::medium_body(
                Label::new(zh!("host.wheelScene.noResults")),
                scale,
            ))
            .child(design::muted(zh!("host.wheelScene.searchHint"), scale, cx))
            .child(
                main_style::button("wheel-reset-filter")
                    .outline()
                    .label(zh!("host.wheelScene.clearSearch"))
                    .on_click(cx.listener(|v, _, w, cx| {
                        v.wheel_overview
                            .filter
                            .update(cx, |s, cx| s.set_value("", w, cx));
                        v.select_visible_scene(cx);
                        cx.notify();
                    })),
            )
    }
}
