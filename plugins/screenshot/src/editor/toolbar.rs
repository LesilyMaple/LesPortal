use super::*;
use crate::toolbar_icons::ToolbarIcon;
use gpui_kit::component::{Disableable, Selectable};

fn button(id: &'static str, tip: &'static str) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .w(px(38.))
        .h(px(28.))
        .px_0()
        .rounded(px(4.))
        .tooltip(tip)
        .accessibility_label(tip)
}

fn panel(cx: &App) -> Div {
    div()
        .occlude()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(2.))
        .max_w_full()
        .px(px(6.))
        .py(px(4.))
        .rounded(px(6.))
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().popover)
        .text_color(cx.theme().popover_foreground)
        .shadow_sm()
}

fn divider(margin: f32, cx: &App) -> Div {
    div()
        .w(px(1.))
        .h(px(20.))
        .mx(px(margin))
        .bg(cx.theme().border)
}

fn swatch(color: u32, cx: &App) -> Div {
    div()
        .size(px(16.))
        .rounded(px(3.))
        .bg(rgb(color))
        .border_1()
        .border_color(cx.theme().foreground.opacity(0.32))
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
        icon: Option<ToolbarIcon>,
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> Button {
        let mut b = button(command, hint);
        if let Some(icon) = icon {
            let glyph = match command {
                "取消" => icon.icon().text_color(cx.theme().danger),
                "确认" => icon.icon().text_color(cx.theme().success),
                _ => icon.icon(),
            };
            b = b.child(glyph);
        } else {
            // The .NET toolbar intentionally uses the written QR label.
            b = b.w(px(52.)).label(command);
        }
        b.disabled(disabled)
            .on_click(cx.listener(move |v, _, w, cx| v.cmd(command, w, cx)))
    }

    pub(super) fn toolbar(
        &self,
        m: &Model,
        selection: Bounds<Pixels>,
        available: Pixels,
        cx: &mut Context<Self>,
    ) -> Anchored {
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
            .child(divider(4., cx))
            .child(Self::command_button(
                "撤销",
                "撤销（Ctrl+Z）",
                Some(I::Undo),
                m.busy || m.marks.is_empty(),
                cx,
            ))
            .child(Self::command_button(
                "重做",
                "重做（Ctrl+Shift+Z）",
                Some(I::Redo),
                m.busy || m.redo.is_empty(),
                cx,
            ));
        if m.run.ticket.phase >= 2 {
            tools = tools.child(divider(6., cx));
            for (command, hint, icon, phase) in [
                ("录屏", "录屏", Some(I::Record), 4),
                ("长截图", "长截图（滚动拼接）", Some(I::Long), 3),
                ("文字识别", "文字识别", Some(I::Ocr), 2),
                ("二维码", "识别二维码", None, 2),
            ] {
                if m.run.ticket.phase >= phase {
                    tools = tools.child(Self::command_button(command, hint, icon, m.busy, cx));
                }
            }
        }

        tools = tools.child(divider(6., cx));
        for (command, hint, icon) in [
            ("钉图", "钉图", I::Pin),
            ("另存", "保存到文件", I::Save),
            ("取消", "取消（Esc）", I::Cancel),
            ("确认", "确认并复制（Enter）", I::Check),
        ] {
            tools = tools.child(Self::command_button(
                command,
                hint,
                Some(icon),
                m.busy && command != "取消",
                cx,
            ));
        }

        let mut stack = div()
            .flex()
            .flex_col()
            .items_start()
            .gap(px(3.))
            .max_w(available)
            .child(tools);
        if m.tool != Tool::Select {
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
                settings = settings.child(divider(3., cx));
            }
            settings = settings
                .child(div().text_xs().mx(px(4.)).child("粗细"))
                .child(
                    div()
                        .w(px(96.))
                        .child(Slider::new(&self.weight).accessibility_label("标注粗细")),
                )
                .child(
                    div()
                        .text_xs()
                        .mx(px(4.))
                        .child(format!("{} px", self.weight.read(cx).value().end().round())),
                );
            if m.tool != Tool::Mosaic {
                settings = settings.child(divider(3., cx)).child(
                    button("palette", "选择标注颜色")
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
            }
            stack = stack.child(settings);
            if m.palette_open && m.tool != Tool::Mosaic {
                let mut palette = panel(cx);
                for (i, name) in [
                    (0, "红色"),
                    (1, "黄色"),
                    (2, "绿色"),
                    (3, "蓝色"),
                    (5, "黑色"),
                    (4, "白色"),
                ] {
                    palette = palette.child(
                        button(name, name)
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
        if m.tool == Tool::Text {
            stack = stack.child(panel(cx).w(px(280.).min(available)).child(
                lesportal_ui::Input::new(&self.input).aria_label("输入标注文字，再点击选区放置"),
            ));
        }
        if !m.notice.is_empty() {
            stack = stack.child(panel(cx).text_sm().child(m.notice.clone()));
        }

        anchored()
            .anchor(Anchor::TopRight)
            .attach(selection, Anchor::BottomRight)
            .offset(point(px(0.), px(8.)))
            .snap_to_window_with_margin(px(4.))
            .child(stack)
    }
}
