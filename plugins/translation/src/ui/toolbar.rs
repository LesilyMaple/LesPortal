use super::*;
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme,
        button::{Button, ButtonVariants},
    },
};
use lesportal_ui::{
    design::{self, Disableable},
    kit_icon,
};

const PREVIEW_ROWS: usize = 2;

fn preview_has_more(input: &TextareaState) -> bool {
    let rows = input.display_map().wrap_row_count();
    rows > PREVIEW_ROWS
        && input.line_height().is_some_and(|height| {
            input.scroll_offset().y + height * (rows - PREVIEW_ROWS) as f32 > Pixels::ZERO
        })
}

fn icon(id: &'static str, glyph: IconName, name: &'static str) -> Button {
    design::icon_button(id)
        .icon(kit_icon(glyph))
        .accessibility_label(name)
        .tooltip(name)
        .tab_stop(true)
}

impl TranslationWindow {
    fn window_actions(&self, w: &Window, cx: &mut Context<Self>) -> Div {
        let pin = if self.pinned {
            icon("pin", IconName::PinOff, "取消置顶")
        } else {
            icon("pin", IconName::Pin, "置顶")
        };
        let zoom = if w.is_maximized() {
            icon("zoom", IconName::Copy, "还原窗口")
        } else {
            icon("zoom", IconName::Square, "最大化")
        };
        design::inline_row()
            .gap(design::COMPACT_INSET)
            .flex_none()
            .child(
                design::filter_control(pin, self.pinned, cx).on_click(cx.listener(
                    |v, _, w, cx| {
                        let hwnd = lesportal_ui::foreground_window_handle(w);
                        let enabled = !v.pinned;
                        // Native z-order changes can re-enter window handling.
                        cx.spawn(async move |view, cx| {
                            let result =
                                lesportal_ui::set_window_temporarily_topmost(hwnd, enabled);
                            let _ = view.update(cx, |v, cx| {
                                v.window_error = match result {
                                    Ok(()) => {
                                        v.pinned = enabled;
                                        None
                                    }
                                    Err(code) => {
                                        v.report(&v.execution, "WINDOW_PIN_FAILED", code);
                                        Some("无法更改窗口置顶状态，请重试。")
                                    }
                                };
                                cx.notify();
                            });
                        })
                        .detach();
                    },
                )),
            )
            .child(
                icon("minimize", IconName::Minus, "最小化").on_click(|_, w, _| w.minimize_window()),
            )
            .child(zoom.on_click(|_, w, _| lesportal_ui::toggle_maximized(w)))
            .child(
                icon("close", IconName::Close, "关闭翻译  Esc").on_click(cx.listener(
                    |v, _, w, _| {
                        v.close();
                        w.remove_window();
                    },
                )),
            )
    }

    fn automatic_direction(&self) -> Option<(&'static str, &'static str)> {
        if self.direction != Direction::Auto {
            return None;
        }
        // The text services use the same local direction decision. AI returns
        // its own direction, which can differ for mixed-language selections.
        let text = Source::DIRECTIONAL
            .into_iter()
            .any(|s| matches!(self.panel(s).result, ResultView::Text(_)))
            .then(|| self.direction.targets_english(&self.source));
        let ai = match self.panel(Source::Ai).result {
            ResultView::Ready(Translation::ChineseToEnglish { .. }) => Some(true),
            ResultView::Ready(Translation::EnglishToChinese { .. }) => Some(false),
            _ => None,
        };
        if text.is_some() && ai.is_some() && text != ai {
            return None;
        }
        text.or(ai).map(|english| {
            if english {
                ("自动 · 中→英", "自动识别 · 中文 → 英文")
            } else {
                ("自动 · 英→中", "自动识别 · 英文 → 中文")
            }
        })
    }

    fn progress(&self) -> (String, String) {
        // Count only submitted, visible sources. Retries keep previous successes,
        // and a newly enabled source stays idle until explicitly submitted.
        let (mut pending, mut ready, mut failed) = (0, 0, 0);
        for source in self.list_sources() {
            match &self.panel(source).result {
                ResultView::Idle => {}
                ResultView::Loading => pending += 1,
                result if result.readable() => ready += 1,
                _ => failed += 1,
            }
        }
        let finished = ready + failed;
        let total = finished + pending;
        let label = if total <= 1 {
            "翻译中…".to_owned()
        } else if failed == 0 {
            format!("已完成 {finished}/{total}")
        } else {
            format!("已处理 {finished}/{total}")
        };
        let detail =
            format!("{ready} 个来源已返回译文，{pending} 个仍在翻译，{failed} 个未提供译文");
        (label, detail)
    }

    pub(super) fn toolbar(&self, measure: Pixels, w: &Window, cx: &mut Context<Self>) -> Div {
        let submission = self.submission();
        let show_direction = Source::DIRECTIONAL.into_iter().any(|s| self.selected(s));
        let (automatic, description) = self
            .automatic_direction()
            .unwrap_or(("自动识别", "自动识别翻译方向"));
        let gutter = ((w.viewport_size().width - measure) * 0.5 - design::CARD_PADDING.pixels())
            .max(Pixels::ZERO);
        let header = design::inline_row()
            .w_full()
            .max_w(measure)
            .when(show_direction, |row| {
                // Reserve the same space before and after a direction is known.
                let mut options = design::segmented("translation-direction", px(248.), false, cx);
                for (index, (direction, label)) in [
                    (Direction::Auto, automatic),
                    (Direction::EnglishToChinese, "英译中"),
                    (Direction::ChineseToEnglish, "中译英"),
                ]
                .into_iter()
                .enumerate()
                {
                    // Keep the detached window's Kit focus ring in the shared group.
                    let selected = self.direction == direction;
                    let auto = direction == Direction::Auto;
                    let button = design::window_button(("direction", index))
                        .flex_1()
                        .min_w_0()
                        .px(design::COMPACT_INSET)
                        .when(auto, |button| button.flex_grow(1.6))
                        .child(
                            design::caption(div(), 1.)
                                .text_color(if selected {
                                    cx.theme().primary
                                } else {
                                    cx.theme().muted_foreground
                                })
                                .child(label),
                        )
                        .accessibility_label(if auto {
                            description.to_owned()
                        } else {
                            format!("翻译方向 · {label}")
                        })
                        .when(auto, |button| button.tooltip(description))
                        .tab_stop(true);
                    let button = design::filter_control(button, selected, cx);
                    options = options.child(button.on_click(cx.listener(move |v, _, _, cx| {
                        if v.direction != direction {
                            v.direction = direction;
                            for provider in Source::DIRECTIONAL {
                                v.invalidate(provider);
                            }
                            cx.notify();
                        }
                    })));
                }

                row.child(options)
            });
        let button = design::window_button("translate");
        let action = match submission {
            Submission::Busy => {
                let (progress, detail) = self.progress();
                // The action is disabled while requests run, but its progress
                // is still useful at the usual secondary text contrast.
                button
                    .ghost()
                    .accessibility_label(format!("{progress}，{detail}"))
                    .child(design::hint(progress, cx))
                    .tooltip(detail)
            }
            Submission::Translate => button
                .primary()
                .icon(kit_icon(IconName::Languages))
                .label("翻译")
                .tooltip("翻译  Ctrl+Enter"),
            Submission::Retry => button
                .ghost()
                .icon(kit_icon(IconName::RotateCw))
                .label("重试失败项")
                .tooltip("仅重试可以恢复的失败来源  Ctrl+Enter"),
            Submission::TranslateAgain => button
                .ghost()
                .icon(kit_icon(IconName::RefreshCw))
                .label("重新翻译")
                .tooltip("重新翻译  Ctrl+Enter"),
        };
        let commands = header
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(lesportal_ui::floating_header(div(), w, cx)),
            )
            .child(
                action
                    .tab_stop(true)
                    .disabled(
                        self.selected == Sources::NONE
                            || submission == Submission::Busy
                            || self.input_error.is_some()
                            || self.source.trim().is_empty()
                            || self.opening(),
                    )
                    .on_click(cx.listener(|v, _, _, cx| v.submit(cx))),
            );
        // The command row shares the editor's left edge. Only the window
        // actions stay at the outer edge, even when maximized.
        design::inline_row()
            .gap(design::space::ZERO)
            .flex_none()
            .when(gutter > Pixels::ZERO, |row| {
                row.child(
                    div()
                        .w(gutter)
                        .flex_none()
                        .child(lesportal_ui::floating_header(div(), w, cx)),
                )
            })
            .child(commands)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(lesportal_ui::floating_header(div(), w, cx)),
            )
            .child(design::media::divider(design::GROUP_GAP, cx).flex_none())
            .child(self.window_actions(w, cx))
    }

    pub(super) fn preview_input(&mut self, cx: &mut Context<Self>) {
        if self.editor_mode == EditorMode::Editing {
            self.set_editor_mode(EditorMode::Preview, cx);
        }
    }

    pub(super) fn set_editor_mode(&mut self, mode: EditorMode, cx: &mut Context<Self>) {
        let (min, max) = match mode {
            EditorMode::Editing | EditorMode::Expanded => (2, 4),
            EditorMode::Preview => (1, PREVIEW_ROWS),
            EditorMode::Folded => (1, 1),
        };
        self.editor_mode = mode;
        self.input.update(cx, |input, cx| {
            input.set_auto_grow(min, max, cx);
            if mode == EditorMode::Preview {
                // Show the start without clearing the caret, selection or undo history.
                input.set_scroll_offset(Default::default(), cx);
            }
        });
        cx.notify();
    }

    pub(super) fn editor(&self, w: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let preview = self.editor_mode == EditorMode::Preview;
        let compact = self.editor_mode.compact();
        let fold = if compact {
            icon("fold-input", IconName::ChevronDown, "展开原文")
        } else {
            icon("fold-input", IconName::ChevronUp, "收起为单行原文")
        };
        let state = self.input.read(cx);
        let truncated = preview && preview_has_more(state);
        // A prefill retains focus for direct typing. Tab, clicks and edits
        // explicitly leave preview mode and restore the editing indicator.
        let editing = !preview && state.focus_handle(cx).is_focused(w);
        let colors = design::RowColors::new(cx);
        let surface = if editing {
            cx.theme().accent
        } else {
            cx.theme().muted
        };
        // Keep the native editor and IME. The shared query variant leaves its
        // frame to the surrounding row and already insets the text by 8 DIP.
        let input = design::body(design::query_textarea(&self.input, 1.), 1.)
            .text_color(if editing {
                self.reading_colors().heading.color()
            } else {
                self.reading_colors().source.color()
            })
            .aria_label("翻译原文");
        let editor = div()
            .flex_1()
            .min_w_0()
            .child(input)
            .when(preview, |editor| {
                let input = self.input.clone();
                editor
                    // Wrapping is only known after the first layout or a resize.
                    .on_children_prepainted(move |_, w, cx| {
                        if truncated != preview_has_more(input.read(cx)) {
                            w.request_animation_frame();
                        }
                    })
                    // Let the native textarea place the caret and handle selections first.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|v, _, _, cx| {
                            v.set_editor_mode(EditorMode::Editing, cx);
                        }),
                    )
            });
        design::inline_row()
            .id("translation-original")
            .on_hover(cx.listener(|v, inside: &bool, _, cx| {
                v.input_hovered = *inside;
                cx.notify();
            }))
            .relative()
            .flex_none()
            .items_start()
            .p(design::LIST_INSET)
            .rounded(design::CONTROL_RADIUS)
            .bg(surface)
            .when(!editing && self.input_hovered, |row| {
                row.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(design::CONTROL_RADIUS)
                        .bg(colors.hover),
                )
            })
            .child(editor)
            .when(
                matches!(self.editor_mode, EditorMode::Expanded | EditorMode::Folded),
                |row| {
                    row.child(
                        design::tool_button("restore-preview")
                            .ghost()
                            .child(design::hint("预览", cx))
                            .tooltip("恢复自动预览，最多两行")
                            .accessibility_label("恢复原文自动预览，最多两行")
                            .tab_stop(true)
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.set_editor_mode(EditorMode::Preview, cx);
                            })),
                    )
                },
            )
            .child(fold.on_click(cx.listener(move |v, _, _, cx| {
                let next = if compact {
                    EditorMode::Expanded
                } else {
                    EditorMode::Folded
                };
                v.set_editor_mode(next, cx);
            })))
            .when(truncated, |row| {
                // Use the disclosure gutter below the arrow so the ellipsis
                // never covers text or affects the editor's wrapping width.
                row.child(
                    design::body(div(), 1.)
                        .absolute()
                        .bottom(design::LIST_INSET)
                        .right(design::LIST_INSET)
                        .w(design::COMPACT_HEIGHT)
                        .text_center()
                        .text_color(self.reading_colors().source.color())
                        .child("…"),
                )
            })
            .when(editing, |row| {
                row.child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left(design::LIST_INSET)
                        .right(design::LIST_INSET)
                        .h(design::HAIRLINE)
                        .rounded_full()
                        .bg(colors.focus),
                )
            })
    }
}
