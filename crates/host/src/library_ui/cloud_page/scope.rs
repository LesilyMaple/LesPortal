use super::*;
use crate::cloud::Row;

const PAGE_SIZE: usize = 20;

fn can_read_history(config: &Config, row: &Row) -> bool {
    row.has_history
        && !row.blocked
        && matches!(
            config.row_direction(row),
            Direction::Both | Direction::Download
        )
}

fn can_restore(view: &View, selected: &BTreeSet<String>) -> bool {
    view.restoring
        && !selected.is_empty()
        && (!view.versions || selected.len() == 1)
        && view
            .rows
            .iter()
            .filter(|row| !row.blocked && selected.contains(&row.key))
            .count()
            == selected.len()
}

impl Editor {
    fn selected(&self, row: &Row) -> bool {
        if row.blocked {
            return false;
        }
        if self.restoring {
            return self.restore.contains(&row.key);
        }
        self.config.row_direction(row) != Direction::Off
    }
}

impl LibraryWindow {
    fn cloud_rule(&self, e: &Editor, key: &str, label: &str, cx: &mut Context<Self>) -> Div {
        let current = e.config.rules.get(key).copied();
        let key = key.to_owned();
        self.cloud_choice(
            format!("cloud-rule-{key}"),
            label.to_owned(),
            current,
            &[
                (None, "沿用上级"),
                (Some(Direction::Off), "不同步"),
                (Some(Direction::Both), "双向"),
                (Some(Direction::Upload), "仅上传"),
                (Some(Direction::Download), "仅下载"),
            ],
            move |e, rule, _, _| {
                if let Some(direction) = rule {
                    e.config.rules.insert(key.clone(), direction);
                } else {
                    e.config.rules.remove(&key);
                }
            },
            cx,
        )
    }

    fn cloud_item(
        &self,
        e: &Editor,
        row: &Row,
        current: bool,
        dirty: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let key = row.key.clone();
        let selected = e.selected(row);
        let disabled = !e.restoring
            && [&row.owner, &row.group]
                .into_iter()
                .any(|id| e.config.rules.get(id) == Some(&Direction::Off));
        let mut item = design::field().child(self.cloud_check(
            format!("cloud-item-{}", row.key),
            row.label.clone(),
            selected,
            row.blocked || disabled,
            move |e, checked| {
                if e.restoring {
                    if checked {
                        e.restore.insert(key.clone());
                    } else {
                        e.restore.remove(&key);
                    }
                } else {
                    e.config.included.remove(&key);
                    e.config.excluded.remove(&key);
                    if checked {
                        e.config.included.insert(key.clone());
                    } else {
                        e.config.excluded.insert(key.clone());
                    }
                }
            },
            cx,
        ));
        if current || row.blocked || e.restoring {
            let status = if row.sensitive {
                format!("敏感数据 · {}", row.status)
            } else {
                row.status.clone()
            };
            item = item.child(self.platform_hint(status, cx));
        } else if row.sensitive {
            item = item.child(self.platform_hint("敏感数据，请确认后再选择。", cx));
        }
        if e.connected && !e.restoring && can_read_history(&e.config, row) {
            let key = row.key.clone();
            item = item.child(
                design::actions().child(
                    main_style::button(format!("cloud-history-{key}"))
                        .outline()
                        .label("查看云端历史")
                        .accessibility_label(format!("查看云端历史 · {}", row.label))
                        .disabled(self.cloud_busy() || dirty)
                        .on_click(cx.listener(move |v, _, _, cx| {
                            let view = &v.state.cloud;
                            if view.connected
                                && !view.restoring
                                && !v.cloud_busy()
                                && v.cloud_page.as_ref().is_some_and(|e| !e.dirty(cx))
                                && view.rows.iter().any(|row| {
                                    row.key == key && can_read_history(&view.config, row)
                                })
                            {
                                v.cloud_send(CloudAction::History(key.clone()), cx);
                            }
                        })),
                ),
            );
        }
        if row.conflict && current && selected && !e.restoring {
            let key = row.key.clone();
            let options: &'static [_] = match (e.config.row_direction(row), row.parallel) {
                (Direction::Download, true) => {
                    return item.child(self.platform_hint("有多个云端版本，仅下载时将跳过。", cx));
                }
                (Direction::Upload, _) | (_, true) => &[
                    (Resolution::Skip, "暂时跳过"),
                    (Resolution::Local, "用本机覆盖云端"),
                ],
                (Direction::Download, false) => &[
                    (Resolution::Skip, "暂时跳过"),
                    (Resolution::Remote, "用云端覆盖本机"),
                ],
                _ => &[
                    (Resolution::Skip, "暂时跳过"),
                    (Resolution::Local, "用本机覆盖云端"),
                    (Resolution::Remote, "用云端覆盖本机"),
                ],
            };
            item = item.child(self.cloud_choice(
                format!("cloud-conflict-{key}"),
                "本机与云端有冲突",
                e.resolutions.get(&key).copied().unwrap_or_default(),
                options,
                move |e, choice, _, _| {
                    if choice == Resolution::Skip {
                        e.resolutions.remove(&key);
                    } else {
                        e.resolutions.insert(key.clone(), choice);
                    }
                },
                cx,
            ));
        }
        item
    }

    fn cloud_versions(&self, e: &Editor, rows: &[&Row], cx: &mut Context<Self>) -> Div {
        if rows.is_empty() {
            return design::field().child(self.platform_hint("暂无可恢复的云端版本。", cx));
        }
        let busy = self.cloud_busy();
        let keys: Vec<_> = rows.iter().map(|row| row.key.clone()).collect();
        let choices = design::radio_group("cloud-versions")
            .selected_index(rows.iter().position(|row| e.selected(row)))
            .disabled(busy)
            .children(rows.iter().map(|row| {
                design::radio_with_disabled(
                    format!("cloud-version-{}", row.key),
                    format!("{} · {}", row.label, row.status),
                    self.manager.text_scale,
                    busy || row.blocked,
                )
                .w_full()
            }))
            .on_change(cx.listener(move |v, index: &usize, _, cx| {
                if !v.cloud_busy()
                    && v.state.cloud.versions
                    && v.state.cloud.restoring
                    && let Some(key) = keys.get(*index)
                    && v.state
                        .cloud
                        .rows
                        .iter()
                        .any(|row| &row.key == key && !row.blocked)
                    && let Some(e) = &mut v.cloud_page
                {
                    e.restore.clear();
                    e.restore.insert(key.clone());
                    cx.notify();
                }
            }));
        design::field()
            .child(self.platform_hint("选择一个版本恢复。", cx))
            .child(choices)
    }

    fn cloud_confirm(&self, e: &Editor, current: bool, cx: &mut Context<Self>) -> Div {
        let busy = self.cloud_busy();
        if e.restoring {
            let view = &self.state.cloud;
            let message = if view.versions {
                "云端历史 · 只在本机恢复，恢复后需重新预览同步"
            } else if view.connected {
                "只恢复所选设置的已有值，不会删除新增项。恢复后同步暂停，请重新预览。"
            } else {
                "仅替换勾选的本机设置，不会删除新增项。"
            };
            return design::group()
                .child(self.platform_hint(message, cx))
                .when(view.versions, |d| {
                    d.when_some(
                        view.rows.iter().find(|row| e.restore.contains(&row.key)),
                        |d, row| {
                            d.child(self.platform_hint(
                                format!("将恢复 {} · {}", row.label, row.status),
                                cx,
                            ))
                        },
                    )
                })
                .child(
                    design::actions()
                        .child(
                            main_style::button("cloud-restore-selected")
                                .primary()
                                .label(format!("确认恢复 {} 项", e.restore.len()))
                                .disabled(busy || !can_restore(view, &e.restore))
                                .on_click(cx.listener(|v, _, _, cx| {
                                    if let Some(e) = &v.cloud_page
                                        && e.restoring
                                        && can_restore(&v.state.cloud, &e.restore)
                                    {
                                        v.cloud_send(CloudAction::Restore(e.restore.clone()), cx);
                                    }
                                })),
                        )
                        .child(
                            main_style::button("cloud-cancel-restore")
                                .outline()
                                .label("取消恢复")
                                .disabled(busy)
                                .on_click(cx.listener(|v, _, _, cx| {
                                    if v.state.cloud.restoring && !v.cloud_busy() {
                                        v.cloud_send(CloudAction::Disconnect, cx)
                                    }
                                })),
                        ),
                );
        }
        let mut controls = design::group();
        let mut actions = design::actions().child(
            main_style::button("cloud-recheck")
                .outline()
                .label("重新预览")
                .disabled(busy)
                .on_click(cx.listener(|v, _, _, cx| v.cloud_connect(false, cx))),
        );
        if current {
            controls = controls.child(self.platform_hint(
                if e.config.remember {
                    "确认后按预览同步，并在此电脑保存凭据和解锁密钥。未处理的冲突会跳过。"
                } else {
                    "确认后按预览同步。本次不记住凭据和解锁密钥，未处理的冲突会跳过。"
                },
                cx,
            ));
            actions = actions.child(
                main_style::button("cloud-apply")
                    .primary()
                    .label("确认并开启同步")
                    .disabled(busy)
                    .on_click(cx.listener(|v, _, _, cx| {
                        if let Some(e) = &v.cloud_page
                            && v.state.cloud.preview
                            && let Some(config) = e.draft(cx)
                            && config == v.state.cloud.config
                        {
                            v.cloud_send(
                                CloudAction::Apply(Box::new(config), e.resolutions.clone()),
                                cx,
                            );
                        }
                    })),
            );
        } else {
            controls = controls
                .child(self.platform_hint("修改设置后请重新预览，核对每项的处理方式再确认。", cx));
        }
        controls.child(actions)
    }

    pub(super) fn cloud_scope(&self, e: &Editor, cx: &mut Context<Self>) -> Div {
        let view = &self.state.cloud;
        let current = view.preview && e.draft(cx).as_ref() == Some(&view.config);
        let dirty = e.dirty(cx);
        let mut rows: Vec<_> = view.rows.iter().collect();
        if !view.versions {
            rows.sort_by_key(|row| {
                (
                    Some(&row.owner) != e.first_owner.as_ref(),
                    &row.owner,
                    &row.group,
                )
            });
        }
        let pages = rows.len().div_ceil(PAGE_SIZE).max(1);
        let page = e.page.min(pages - 1);
        let selected = rows.iter().filter(|row| e.selected(row)).count();
        let blocked = rows.iter().filter(|row| row.blocked).count();
        let conflicts = rows
            .iter()
            .filter(|row| row.conflict && row.selected)
            .count();
        let mut list = design::group().child(self.platform_title(if view.versions {
            "云端历史"
        } else if e.restoring {
            "选择恢复内容"
        } else {
            "插件和数据范围"
        }));
        if !e.restoring {
            list = list.child(self.platform_hint(
                "单独设置插件或分类的方向。取消选择将停止同步此项，不会删除已有的云端副本。",
                cx,
            ));
        }
        if !e.restoring && rows.is_empty() && !view.preview {
            list = list.child(self.platform_hint("重新预览后可以选择插件、分类和单项。", cx));
        } else if !e.restoring && !current {
            list = list.child(self.platform_hint(
                format!(
                    "共 {} 项 · 已选 {selected} 项 · 不可同步 {blocked} 项。实际范围以重新预览为准。",
                    rows.len()
                ),
                cx,
            ));
        } else {
            let mut summary = format!(
                "共 {} 项 · 已选 {selected} 项 · 不可选 {blocked} 项",
                rows.len()
            );
            if !e.restoring {
                summary.push_str(&format!(" · 冲突 {conflicts} 项"));
            }
            list = list.child(self.platform_hint(summary, cx));
        }
        let mut previous: Option<&Row> = None;
        let visible = &rows[page * PAGE_SIZE..rows.len().min((page + 1) * PAGE_SIZE)];
        if view.versions {
            list = list.child(self.cloud_versions(e, visible, cx));
        } else {
            for &row in visible {
                if previous.is_none_or(|prev| row.owner != prev.owner) {
                    list = list.child(self.platform_title(row.owner_label.clone()));
                    if !e.restoring {
                        list = list.child(self.cloud_rule(e, &row.owner, "插件或平台", cx));
                    }
                }
                if previous.is_none_or(|prev| row.group != prev.group || row.owner != prev.owner) {
                    if e.restoring {
                        list = list.child(self.platform_hint(row.category.clone(), cx));
                    } else {
                        let group = row.group.clone();
                        list = list
                            .child(self.cloud_rule(e, &row.group, &row.category, cx))
                            .child(self.cloud_check(
                                format!("cloud-selected-only-{group}"),
                                "此分类仅同步我单独勾选的条目",
                                e.config.selected_only.contains(&group),
                                false,
                                move |e, on| {
                                    if on {
                                        e.config.selected_only.insert(group.clone());
                                    } else {
                                        e.config.selected_only.remove(&group);
                                    }
                                },
                                cx,
                            ));
                    }
                }
                list = list.child(self.cloud_item(e, row, current, dirty, cx));
                previous = Some(row);
            }
        }
        if pages > 1 {
            let mut controls = design::actions();
            for (id, label, target) in [
                ("cloud-prev", "上一页", page.checked_sub(1)),
                (
                    "cloud-next",
                    "下一页",
                    (page + 1 < pages).then_some(page + 1),
                ),
            ] {
                controls = controls.child(
                    main_style::button(id)
                        .outline()
                        .label(label)
                        .disabled(target.is_none() || self.cloud_busy())
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if let Some(e) = &mut v.cloud_page
                                && let Some(target) = target
                            {
                                e.page = target;
                                cx.notify();
                            }
                        })),
                );
            }
            list = list.child(
                controls.child(self.platform_hint(format!("第 {} / {pages} 页", page + 1), cx)),
            );
        }
        self.settings_card(cx)
            .child(list)
            .child(self.cloud_confirm(e, current, cx))
    }
}
