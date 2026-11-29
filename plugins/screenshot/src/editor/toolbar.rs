use super::*;
use crate::toolbar_icons::ToolbarIcon;
use gpui_kit::component::{Disableable, Selectable, button::ButtonCustomVariant};

fn button(id: &'static str, tip: &'static str, cx: &App) -> Button {
    let (ink, hover, active) = if cx.theme().mode.is_dark() {
        (rgb(0xffffff), rgba(0xffffff1f), rgba(0xffffff33))
    } else {
        (rgb(0x303345), rgba(0x18192914), rgba(0x1819291f))
    };
    Button::new(id)
        .custom(
            ButtonCustomVariant::new(cx)
                .foreground(ink.into())
                .hover(hover.into())
                .active(active.into()),
        )
        .small()
        .w(px(38.))
        .h(px(28.))
        .px_0()
        .rounded(px(4.))
        .tooltip(tip)
        .accessibility_label(tip)
}

fn panel(cx: &App) -> Div {
    let (fill, ink) = if cx.theme().mode.is_dark() {
        (rgba(0x181929e6), rgb(0xffffff))
    } else {
        (rgba(0xe1eaefe6), rgb(0x303345))
    };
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
        .bg(fill)
        .text_color(ink)
}

fn divider(margin: f32, cx: &App) -> Div {
    div()
        .w(px(1.))
        .h(px(20.))
        .mx(px(margin))
        .bg(if cx.theme().mode.is_dark() {
            rgba(if margin >= 6. { 0xffffff4d } else { 0xffffff33 })
        } else {
            rgba(if margin >= 6. { 0x1819294d } else { 0x18192933 })
        })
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
        button(id, hint, cx)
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
        let mut b = button(command, hint, cx);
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
    ) -> Canvas<AnyElement> {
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
                settings = settings.child(divider(3., cx));
            }
            settings = settings
                .child(div().text_xs().mx(px(4.)).child("粗细"))
                .child(
                    div().w(px(96.)).child(
                        Slider::new(&self.weight)
                            .disabled(m.busy)
                            .accessibility_label("标注粗细"),
                    ),
                )
                .child(
                    div()
                        .text_xs()
                        .mx(px(4.))
                        .font_family("Consolas")
                        .child(format!("{}", self.weight.read(cx).value().end().round())),
                );
            settings = settings.child(divider(3., cx)).child(
                button("palette", "选择标注颜色", cx)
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
                        button(name, name, cx)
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
        if !m.notice.is_empty() {
            stack = stack.child(panel(cx).text_sm().child(m.notice.clone()));
        }

        super::overlay::placed(stack.into_any_element(), move |bar, viewport| {
            let margin = px(4.);
            let gap = px(8.);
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
