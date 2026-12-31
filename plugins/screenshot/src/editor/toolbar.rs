use super::*;
use crate::toolbar_icons::ToolbarIcon;
use gpui_kit::{
    assets::IconName,
    component::{Icon, Selectable},
};
use lesportal_ui::design::{
    self, Disableable,
    media::{divider, swatch},
};

fn button(id: &'static str, tip: &'static str) -> Button {
    design::media::toolbar_button(id, design::ANNOTATION_BUTTON_WIDTH, tip).tooltip(tip)
}

fn panel(cx: &App) -> Div {
    design::floating_toolbar(div().occlude(), cx)
        .flex_wrap()
        .gap(design::space::XXS)
        .max_w_full()
}

impl Overlay {
    fn tool_button(
        id: &'static str,
        hint: &'static str,
        icon: ToolbarIcon,
        tool: Tool,
        active: bool,
        cx: &mut Context<Self>,
    ) -> Button {
        button(id, hint)
            .child(icon.icon())
            .selected(active)
            .toggled(active)
            .on_click(cx.listener(move |view, _, window, cx| {
                let mut model = view.model.borrow_mut();
                if model.busy {
                    return;
                }
                let next = if active { Tool::Select } else { tool };
                if matches!(tool, Tool::Rect | Tool::Ellipse) {
                    model.last_shape = tool;
                }
                if matches!(next, Tool::Select | Tool::Mosaic) {
                    model.palette_open = false;
                }
                model.tool = next;
                window.focus(&view.focus, cx);
                cx.refresh_windows();
            }))
    }

    fn command_button(
        command: &'static str,
        hint: &'static str,
        icon: Icon,
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> Button {
        let glyph = match command {
            "取消" => icon.text_color(cx.theme().danger),
            "确认" => icon.text_color(cx.theme().success),
            _ => icon,
        };
        button(command, hint)
            .child(glyph)
            .disabled(disabled)
            .on_click(cx.listener(move |v, _, w, cx| v.cmd(command, w, cx)))
    }

    pub(super) fn toolbar(
        &self,
        m: &Model,
        selection: Bounds<Pixels>,
        available: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        use ToolbarIcon as I;
        let shape = matches!(m.tool, Tool::Rect | Tool::Ellipse);
        let mut tools = panel(cx).child(
            Self::tool_button(
                "shape",
                "形状（矩形/椭圆）",
                I::Shapes,
                m.last_shape,
                shape,
                cx,
            )
            .disabled(m.busy),
        );
        for (tool, icon) in [
            (Tool::Arrow, I::Arrow),
            (Tool::Pen, I::Pen),
            (Tool::Text, I::Text),
            (Tool::Badge, I::Badge),
            (Tool::Mosaic, I::Mosaic),
        ] {
            tools = tools.child(
                Self::tool_button(tool.label(), tool.label(), icon, tool, m.tool == tool, cx)
                    .disabled(m.busy),
            );
        }

        tools = tools
            .child(divider(design::COMPACT_INSET, cx))
            .child(Self::command_button(
                "撤销",
                "撤销（Ctrl+Z）",
                I::Undo.icon(),
                m.busy || m.marks.is_empty(),
                cx,
            ))
            .child(Self::command_button(
                "重做",
                "重做（Ctrl+Shift+Z）",
                I::Redo.icon(),
                m.busy || m.redo.is_empty(),
                cx,
            ));
        if m.run.ticket.phase >= 2 {
            tools = tools.child(divider(design::FIELD_GAP, cx));
            let qr = design::sized_icon(
                lesportal_ui::kit_icon(IconName::QrCode),
                design::TOOL_ICON_SIZE,
            );
            for (command, hint, icon, phase) in [
                ("录屏", "录屏", I::Record.icon(), 4),
                ("长截图", "长截图（滚动拼接）", I::Long.icon(), 3),
                ("文字识别", "文字识别", I::Ocr.icon(), 2),
                ("二维码", "识别二维码", qr, 2),
            ] {
                if m.run.ticket.phase >= phase {
                    tools = tools.child(Self::command_button(
                        command,
                        hint,
                        icon,
                        m.busy
                            || (m.recognizing.is_some()
                                && matches!(command, "文字识别" | "二维码")),
                        cx,
                    ));
                }
            }
        }

        tools = tools.child(divider(design::FIELD_GAP, cx));
        for (command, hint, icon) in [
            ("钉图", "钉图", I::Pin),
            ("另存", "保存到文件", I::Save),
            ("取消", "取消（Esc）", I::Cancel),
            ("确认", "确认并复制（Enter）", I::Check),
        ] {
            tools = tools.child(Self::command_button(
                command,
                hint,
                icon.icon(),
                m.busy && command != "取消",
                cx,
            ));
        }

        let mut stack = design::compact_field()
            .items_start()
            .max_w(available)
            .capture_any_mouse_down(cx.listener(|v, _: &MouseDownEvent, w, cx| {
                if v.model.borrow().typing.is_some() {
                    v.model.borrow_mut().commit_text(cx);
                    w.focus(&v.focus, cx);
                    cx.refresh_windows();
                }
            }))
            .child(tools);
        if !matches!(m.tool, Tool::Select | Tool::Mosaic) {
            let mut settings = panel(cx);
            if shape {
                for (tool, icon) in [(Tool::Rect, I::Square), (Tool::Ellipse, I::Circle)] {
                    settings = settings.child(Self::tool_button(
                        tool.label(),
                        tool.label(),
                        icon,
                        tool,
                        m.tool == tool,
                        cx,
                    ));
                }
                settings = settings.child(divider(design::COMPACT_INSET, cx));
            }
            settings = settings
                .child(
                    div()
                        .map(design::toolbar_text)
                        .mx(design::COMPACT_INSET)
                        .child("粗细"),
                )
                .child(div().w(px(96.)).child(design::slider_with_disabled(
                    &self.weight,
                    "标注粗细",
                    m.busy,
                )))
                .child(
                    div()
                        .map(design::toolbar_text)
                        .mx(design::COMPACT_INSET)
                        .map(design::monospaced)
                        .child(format!("{}", self.weight.read(cx).value().end().round())),
                );
            settings = settings.child(divider(design::COMPACT_INSET, cx)).child(
                button("palette", "选择标注颜色")
                    .disabled(m.busy)
                    .child(swatch(COLORS[m.color], cx))
                    .selected(m.palette_open)
                    .toggled(m.palette_open)
                    .on_click(cx.listener(|v, _, w, cx| {
                        let mut m = v.model.borrow_mut();
                        m.palette_open = !m.palette_open;
                        w.focus(&v.focus, cx);
                        cx.refresh_windows();
                    })),
            );
            stack = stack.child(settings);
            if m.palette_open {
                let mut palette = panel(cx);
                for (i, name) in [
                    (0, "红色"),
                    (1, "黄色"),
                    (2, "绿色"),
                    (3, "蓝色"),
                    (4, "黑色"),
                    (5, "白色"),
                ] {
                    palette = palette.child(
                        button(name, name)
                            .disabled(m.busy)
                            .child(swatch(COLORS[i], cx))
                            .selected(i == m.color)
                            .toggled(i == m.color)
                            .on_click(cx.listener(move |v, _, w, cx| {
                                v.model.borrow_mut().color = i;
                                w.focus(&v.focus, cx);
                                cx.refresh_windows();
                            })),
                    );
                }
                stack = stack.child(palette);
            }
        }
        if let Some(active) = &m.recognizing {
            stack = stack.child(design::auxiliary(panel(cx), 1.).child(active.progress));
        }
        if !m.notice.is_empty() {
            stack = stack.child(design::auxiliary(panel(cx), 1.).child(m.notice.clone()));
        }

        design::placed_overlay(stack.into_any_element(), move |bar, viewport| {
            let margin = design::COMPACT_INSET.pixels();
            // The 7 DIP resize handles extend 3.5 DIP past the selection edge.
            let gap = design::COMPACT_INSET.pixels();
            let left = (selection.right() - bar.width)
                .clamp(margin, (viewport.width - bar.width - margin).max(margin));
            let below = selection.bottom() + gap;
            let top = if below + bar.height <= viewport.height {
                below
            } else {
                // LesTool always switches above a blocked lower side, even
                // when that also needs to overlap the selection at the top.
                (selection.top() - gap - bar.height).max(margin)
            };
            point(left, top)
        })
    }
}
