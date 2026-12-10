use super::*;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};

impl WheelEditor {
    fn scope_bar(&self, cx: &mut Context<Self>) -> Div {
        let scopes: Vec<_> = self
            .draft
            .saved
            .slots
            .keys()
            .chain(self.draft.layout.slots.keys())
            .chain(std::iter::once(&self.scope))
            .filter(|scope| !scope.is_empty())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .cloned()
            .collect();
        let selected = self.scope.clone();
        let owner = cx.weak_entity();
        let menu = Button::new("wheel-edit-scope")
            .outline()
            .max_w(px(256.))
            .dropdown_caret(true)
            .label(scope_name(&self.scope).to_owned())
            .disabled(self.busy())
            .accessibility_label(format!(zh!("wheel.currentScope"), scope_name(&self.scope)))
            .dropdown_menu(move |mut menu, _, _| {
                for scope in std::iter::once(String::new()).chain(scopes.iter().cloned()) {
                    let owner = owner.clone();
                    let label = scope_name(&scope).to_owned();
                    menu = menu.item(
                        PopupMenuItem::new(label)
                            .checked(scope == selected)
                            .on_click(move |_, w, app| {
                                let _ = owner.update(app, |v, cx| {
                                    if !v.busy() {
                                        v.locate(scope.clone(), v.selected, w, cx);
                                    }
                                });
                            }),
                    );
                }
                let owner = owner.clone();
                menu.separator()
                    .item(PopupMenuItem::new(zh!("wheel.edit.otherApp")).on_click(
                        move |_, w, app| {
                            let _ = owner.update(app, |v, cx| {
                                if !v.busy() {
                                    v.adding_app = true;
                                    v.choosing = false;
                                    v.error = None;
                                    v.app_name.update(cx, |i, cx| {
                                        i.set_value("", w, cx);
                                        i.focus(w, cx);
                                    });
                                    cx.notify();
                                }
                            });
                        },
                    ))
            });
        let mut bar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(Label::new(zh!("wheel.edit.scope")))
            .child(menu);
        if self.adding_app {
            bar = bar
                .child(
                    div()
                        .min_w(px(168.))
                        .flex_1()
                        .child(Input::new(&self.app_name).aria_label(zh!("wheel.appField"))),
                )
                .child(
                    Button::new("edit-open-app")
                        .outline()
                        .label(zh!("wheel.appOpen"))
                        .disabled(self.busy())
                        .on_click(cx.listener(|v, _, w, cx| v.open_app(w, cx))),
                )
                .child(
                    Button::new("edit-cancel-app")
                        .ghost()
                        .label(zh!("wheel.edit.cancel"))
                        .disabled(self.busy())
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.adding_app = false;
                            v.error = None;
                            cx.notify();
                        })),
                );
        }
        bar
    }

    fn footer(&self, cx: &mut Context<Self>) -> Div {
        let (slots, scopes) = self.draft.changed_counts();
        let status = if self.saving {
            zh!("wheel.saving").to_owned()
        } else if slots == 0 {
            zh!("wheel.saved").to_owned()
        } else if scopes > 1 {
            format!(zh!("wheel.edit.dirtyScopes"), slots, scopes)
        } else {
            format!(zh!("wheel.edit.dirty"), slots)
        };
        let discard = if self.conflict() {
            zh!("wheel.edit.reload")
        } else {
            zh!("wheel.discard")
        };
        div()
            .flex()
            .flex_shrink_0()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .border_t_1()
            .border_color(cx.theme().border)
            .px_4()
            .py_2()
            .child(Label::new(status).text_color(cx.theme().muted_foreground))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("discard-wheel")
                            .outline()
                            .label(discard)
                            .disabled(self.busy() || slots == 0)
                            .on_click(cx.listener(|v, _, _, cx| v.discard(cx))),
                    )
                    .child(
                        Button::new("save-wheel")
                            .primary()
                            .label(zh!("wheel.save"))
                            .disabled(self.busy() || self.conflict() || slots == 0)
                            .on_click(cx.listener(|v, _, w, cx| v.save(w, cx))),
                    ),
            )
    }

    fn binding_summary(
        &self,
        info: &SlotInfo,
        label: &'static str,
        future: bool,
        scale: f32,
        w: &Window,
        cx: &App,
    ) -> Div {
        let origin = if info.local {
            format!(zh!("wheel.edit.localOrigin"), self.scope)
        } else {
            info.origin.to_owned()
        };
        let mut box_ = div()
            .flex()
            .flex_col()
            .min_w_0()
            .gap_1()
            .py_2()
            .px_3()
            .when(future, |s| {
                s.bg(ReadingSurface::Group.color(w, cx))
                    .border_l_2()
                    .border_color(cx.theme().primary)
                    .rounded_md()
            })
            .child(
                Label::new(label)
                    .text_size(px(14.) * scale)
                    .text_color(cx.theme().muted_foreground),
            )
            .child(
                Label::new(info.title.clone())
                    .text_size(px(20.) * scale)
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(
                Label::new(origin)
                    .text_size(px(14.) * scale)
                    .text_color(cx.theme().muted_foreground),
            );
        if let Some(reason) = &info.unavailable {
            box_ = box_.child(
                Label::new(format!(zh!("wheel.unavailable"), reason))
                    .text_color(cx.theme().danger)
                    .text_size(px(14.) * scale),
            );
        }
        box_
    }

    fn more_operations(&self, info: &SlotInfo, cx: &mut Context<Self>) -> Div {
        let clear = if self.scope.is_empty() {
            zh!("wheel.clear")
        } else {
            zh!("wheel.edit.clearApp")
        };
        let mut buttons = div().flex().flex_wrap().gap_1().child(
            Button::new("wheel-clear")
                .outline()
                .label(clear)
                .disabled(
                    self.busy()
                        || (info.binding.is_none() && (self.scope.is_empty() || info.local)),
                )
                .on_click(cx.listener(|v, _, _, cx| {
                    v.draft.set(&v.scope, v.selected, None);
                    v.error = None;
                    v.more = false;
                    cx.notify();
                })),
        );
        if !self.scope.is_empty() {
            buttons = buttons
                .child(
                    Button::new("wheel-restore")
                        .outline()
                        .label(zh!("wheel.edit.inherit"))
                        .disabled(self.busy() || !info.local)
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.draft.restore(&v.scope, v.selected);
                            v.error = None;
                            v.more = false;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("wheel-upstream")
                        .ghost()
                        .label(zh!("wheel.edit.upstream"))
                        .disabled(self.busy())
                        .on_click(
                            cx.listener(|v, _, w, cx| v.locate(String::new(), v.selected, w, cx)),
                        ),
                );
        }
        buttons
    }

    fn inspector(
        &self,
        info: &SlotInfo,
        narrow: bool,
        scale: f32,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut header = div().flex().flex_col().gap_1();
        if narrow && self.drop_plan.is_none() {
            header = header.child(
                Button::new("wheel-edit-back")
                    .ghost()
                    .label(zh!("wheel.edit.back"))
                    .disabled(self.busy())
                    .on_click(cx.listener(|v, _, w, cx| v.show_positions(w, cx))),
            );
        }
        let heading = format!(
            "{} · {}",
            RINGS[(info.slot / 8) as usize],
            DIRECTIONS[(info.slot % 8) as usize]
        );
        header = header.child(
            Label::new(heading)
                .text_size(px(26.) * scale)
                .font_weight(FontWeight::SEMIBOLD),
        );
        let pane = div()
            .size_full()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .child(header);
        if let Some(plan) = &self.drop_plan {
            return pane.child(
                ScrollContainer::vertical(
                    div()
                        .id("wheel-drop-scroll")
                        .flex_1()
                        .min_h_0()
                        .pr(SCROLLBAR_GUTTER)
                        .child(self.drop_menu(plan, cx)),
                )
                .with_scrollbar(),
            );
        }
        if self.choosing {
            return pane.child(self.search_pane(w, cx));
        }
        let committed = self.committed();
        let before = wheel_board::describe_slot(&self.state, committed, &self.scope, info.slot);
        let changed = before.binding != info.binding || before.local != info.local;
        let mut body = div()
            .id("wheel-detail-scroll")
            .min_w_0()
            .min_h_0()
            .flex_1()
            .flex()
            .flex_col()
            .gap_3()
            .pr(SCROLLBAR_GUTTER)
            .child(self.binding_summary(&before, zh!("wheel.edit.live"), false, scale, w, cx));
        if changed {
            body =
                body.child(self.binding_summary(info, zh!("wheel.edit.after"), true, scale, w, cx));
        } else if !self.scope.is_empty() && !info.local {
            body = body.child(
                Label::new(zh!("wheel.inheritedEdit"))
                    .text_size(px(14.) * scale)
                    .text_color(cx.theme().muted_foreground),
            );
        }
        let change = if info.binding.is_some() {
            zh!("wheel.edit.change")
        } else {
            zh!("wheel.edit.choose")
        };
        body = body.child(
            div()
                .flex()
                .flex_col()
                .items_start()
                .gap_2()
                .child(
                    Button::new("wheel-change-command")
                        .outline()
                        .label(change)
                        .track_focus(&self.change_focus)
                        .disabled(self.busy())
                        .on_click(cx.listener(|v, _, w, cx| v.start_search(w, cx))),
                )
                .child(
                    Button::new("wheel-more")
                        .ghost()
                        .label(zh!("wheel.edit.more"))
                        .dropdown_caret(true)
                        .selected(self.more)
                        .toggled(self.more)
                        .disabled(self.busy())
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.more = !v.more;
                            cx.notify();
                        })),
                ),
        );
        if self.more {
            body = body.child(self.more_operations(info, cx));
        }
        pane.child(ScrollContainer::vertical(body).with_scrollbar())
    }

    fn left_pane(
        &self,
        slots: &[SlotInfo],
        narrow: bool,
        scale: f32,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut pane = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .gap_2()
            .p_3();
        if !narrow {
            let buttons = div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    Button::new("wheel-board-view")
                        .outline()
                        .label(zh!("wheel.edit.board"))
                        .selected(!self.list_view)
                        .toggled(!self.list_view)
                        .disabled(self.busy())
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.list_view = false;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("wheel-list-view")
                        .outline()
                        .label(zh!("wheel.edit.positions"))
                        .selected(self.list_view)
                        .toggled(self.list_view)
                        .disabled(self.busy())
                        .on_click(cx.listener(|v, _, w, cx| v.show_positions(w, cx))),
                );
            pane = pane.child(buttons);
        }
        if self.list_view || narrow {
            return pane.child(
                div()
                    .min_h_0()
                    .flex_1()
                    .child(self.positions(slots, scale, cx)),
            );
        }
        let owner = cx.weak_entity();
        let room_width = w.viewport_size().width.as_f32() * 0.58 - 28.;
        let room_height = w.viewport_size().height.as_f32() - 255.;
        let radius = ((room_width.min(room_height) / 2.) - 44.).clamp(96., 170.);
        let board = wheel_board::render_board(
            slots,
            &self.scope,
            self.selected,
            radius,
            ReadingSurface::Group.color(w, cx),
            !self.busy(),
            w,
            cx,
            move |event, w, app| {
                let _ = owner.update(app, |v, cx| match event {
                    BoardEvent::Select(slot) if !v.busy() => v.locate(v.scope.clone(), slot, w, cx),
                    BoardEvent::Drop {
                        scope,
                        from,
                        to,
                        binding,
                    } => v.plan_drop(&scope, from, to, &binding, cx),
                    _ => {}
                });
            },
        );
        pane.child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .child(board),
        )
        .child(
            Label::new(zh!("wheel.edit.extensionHelp"))
                .text_color(cx.theme().muted_foreground)
                .text_size(px(14.) * scale),
        )
    }

    fn confirm_close(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .justify_center()
            .items_center()
            .gap_3()
            .child(Label::new(zh!("wheel.edit.closePrompt")).text_size(px(18.)))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Button::new("wheel-stay")
                            .primary()
                            .label(zh!("wheel.edit.stay"))
                            .on_click(cx.listener(|v, _, w, cx| {
                                v.close_prompt = false;
                                if v.drop_plan.is_none() {
                                    v.finish_location(w, cx);
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("wheel-close-now")
                            .outline()
                            .label(zh!("wheel.edit.close"))
                            .on_click(cx.listener(|_, _, w, _| w.remove_window())),
                    ),
            )
    }
}

impl Render for WheelEditor {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scale = lesportal_ui::system_text_scale();
        let size = w.viewport_size();
        let narrow = size.width < px(820.) * scale || size.height < px(540.) * scale;
        let mut root = div()
            .id("wheel-editor")
            .size_full()
            .flex()
            .flex_col()
            .min_w_0()
            .font_family("Microsoft YaHei UI")
            .text_size(px(14.) * scale)
            .text_color(cx.theme().foreground);
        if self.close_prompt {
            return root.child(self.confirm_close(cx));
        }
        root = root.child(
            div()
                .flex_shrink_0()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(self.scope_bar(cx)),
        );
        if let Some(message) = self.error.as_deref() {
            root = root.child(
                Label::new(message.to_owned())
                    .text_color(cx.theme().danger)
                    .px_4(),
            );
        }
        if self.conflict() {
            root = root.child(
                Label::new(zh!("wheel.changed"))
                    .text_color(cx.theme().danger)
                    .px_4(),
            );
        }
        let slots = wheel_board::describe_slots(&self.state, &self.draft.layout, &self.scope);
        let info = &slots[usize::from(self.selected)];
        let mut workspace = div().flex().flex_1().min_w_0().min_h_0().overflow_hidden();
        if !narrow || !self.narrow_detail {
            workspace = workspace.child(self.left_pane(&slots, narrow, scale, w, cx));
        }
        if !narrow || self.narrow_detail {
            let detail = self.inspector(info, narrow, scale, w, cx);
            workspace = workspace.child(
                div()
                    .min_h_0()
                    .min_w_0()
                    .when(narrow, |s| s.flex_1())
                    .when(!narrow, |s| {
                        s.w(gpui_kit::relative(0.42))
                            .flex_shrink_0()
                            .border_l_1()
                            .border_color(cx.theme().border)
                    })
                    .child(detail),
            );
        }
        root.child(workspace).child(self.footer(cx))
    }
}
