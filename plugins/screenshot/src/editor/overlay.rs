//! Per-monitor selection surface. Coordinates are converted to DIPs only at paint time.
use super::*;

fn block(x: f32, y: f32, w: f32, h: f32) -> Div {
    div().absolute().left(px(x)).top(px(y)).w(px(w)).h(px(h))
}
impl Render for Overlay {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut m = self.model.borrow_mut();
        let screen = self.monitor;
        let s = w.scale_factor();
        let dx = |x: i32| (x - screen.x) as f32 / s;
        let dy = |y: i32| (y - screen.y) as f32 / s;
        let mut view = div()
            .id("capture-overlay")
            .size_full()
            .relative()
            .overflow_hidden()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|v, e: &KeyDownEvent, w, c| v.key(&e.keystroke, w, c)))
            .child(
                img(self.bg.clone())
                    .absolute()
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            );
        let screen_w = screen.w as f32 / s;
        let screen_h = screen.h as f32 / s;
        let revision = m.revision;
        if self
            .paint
            .as_ref()
            .is_none_or(|(rev, _, _)| *rev != revision)
        {
            if let Some((_, _, old)) = self.paint.take() {
                let _ = w.drop_image(old);
            }
            if let Some((bounds, pixels)) = m.annotation_preview()
                && let Some(clip) = bounds.intersect(screen)
            {
                self.paint = Some((revision, clip, texture(crop(pixels, clip, *bounds))));
            }
        }
        let rect = m.selected.or(m.hover);
        if let Some(r) = rect {
            let x = dx(r.x);
            let y = dy(r.y);
            let rw = r.w as f32 / s;
            let rh = r.h as f32 / s;
            if let Some(c) = r.intersect(screen) {
                let (l, t, rr, b) = (dx(c.x), dy(c.y), dx(c.right()), dy(c.bottom()));
                for (ax, ay, bw, bh) in [
                    (0., 0., screen_w, t),
                    (0., b, screen_w, screen_h - b),
                    (0., t, l, b - t),
                    (rr, t, screen_w - rr, b - t),
                ] {
                    if bw > 0. && bh > 0. {
                        view = view.child(block(ax, ay, bw, bh).bg(black().opacity(0.48)));
                    }
                }
                if let Some((_, clip, pixels)) = &self.paint {
                    view = view.child(
                        block(dx(clip.x), dy(clip.y), clip.w as f32 / s, clip.h as f32 / s)
                            .child(img(pixels.clone()).size_full().object_fit(ObjectFit::Fill)),
                    );
                }
                view = view.child(
                    block(x, y, rw, rh)
                        .border_1()
                        .border_color(cx.theme().primary),
                );
                if m.selected.is_some() && m.tool == Tool::Select {
                    for (pt, _, _) in r.handles() {
                        view = view.child(
                            block(dx(pt.x) - 3., dy(pt.y) - 3., 6., 6.)
                                .bg(white())
                                .border_1()
                                .border_color(cx.theme().primary),
                        );
                    }
                }
            } else {
                view = view.child(block(0., 0., screen_w, screen_h).bg(black().opacity(0.48)));
            }
        }
        // Capture routes Win32 movement to the originating HWND even after the
        // pointer leaves its GPUI hitbox on a second monitor.
        let drag = self.model.clone();
        view = view.child(
            canvas(
                |_, _, _| (),
                move |_, (), window, _| {
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture && drag.borrow().gesture.is_some() {
                            drag.borrow_mut()
                                .motion(native::event_point(window, event.position));
                            cx.refresh_windows();
                        }
                    });
                },
            )
            .absolute()
            .inset_0(),
        );
        let area_hit = div()
            .id("screen-input")
            .absolute()
            .inset_0()
            .cursor(CursorStyle::Crosshair)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, e: &MouseDownEvent, w, c| {
                    if e.click_count == 2
                        && v.model.borrow().selected.is_some()
                        && v.model.borrow().tool == Tool::Select
                    {
                        v.cmd("确认", w, c);
                        return;
                    }
                    w.focus(&v.focus, c);
                    let p = native::cursor();
                    let text = v.model.borrow().text.clone();
                    let thickness = v.weight.read(c).value().end().round() as i32;
                    {
                        let mut m = v.model.borrow_mut();
                        m.thickness = thickness;
                        m.down(p, text, w.scale_factor());
                    }
                    if v.model.borrow().gesture.is_some() {
                        native::capture_mouse(native::hwnd(w));
                    }
                    c.refresh_windows();
                }),
            )
            .on_mouse_move(cx.listener(|v, event: &MouseMoveEvent, w, c| {
                if v.model.borrow().gesture.is_none() {
                    v.model
                        .borrow_mut()
                        .motion(native::event_point(w, event.position));
                    c.refresh_windows();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|v, _, _, c| {
                    if v.model.borrow().gesture.is_some() {
                        v.model.borrow_mut().up(native::cursor());
                        native::release_mouse();
                        c.refresh_windows();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|v, _, _, c| {
                    if v.model.borrow().gesture.is_some() {
                        v.model.borrow_mut().up(native::cursor());
                        native::release_mouse();
                        c.refresh_windows();
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|v, _, _, c| v.model.borrow().run.finish(Ok(None), c)),
            );
        view = view.child(area_hit);
        if m.selected.is_none() && screen.has(m.pointer) {
            if m.gesture.is_none() {
                let hint = if native::foreground(native::hwnd(w)) {
                    "拖动框选 · 单击选择窗口 · Ctrl+C 复制色值 · Esc 取消"
                } else {
                    "点击或拖动此屏开始框选，随后可使用键盘"
                };
                view = view.child(
                    div()
                        .absolute()
                        .left(px(12.))
                        .bottom(px(12.))
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(cx.theme().background)
                        .text_color(cx.theme().foreground)
                        .text_sm()
                        .child(hint),
                );
            }
            let p = m.bounds.clamp(m.pointer).relative(m.bounds);
            let color = m.frame.get_pixel(p.x as u32, p.y as u32);
            if self.loupe.as_ref().is_none_or(|(at, _)| *at != p) {
                let w0 = 13.min(m.bounds.w as u32);
                let h0 = 13.min(m.bounds.h as u32);
                let sample = image::imageops::crop_imm(
                    &m.frame,
                    (p.x - 6).clamp(0, m.bounds.w - w0 as i32) as u32,
                    (p.y - 6).clamp(0, m.bounds.h - h0 as i32) as u32,
                    w0,
                    h0,
                )
                .to_image();
                if let Some((_, old)) = self.loupe.take() {
                    let _ = w.drop_image(old);
                }
                self.loupe = Some((
                    p,
                    texture(image::imageops::resize(
                        &sample,
                        78,
                        78,
                        image::imageops::FilterType::Nearest,
                    )),
                ));
            }
            let (x, y) = (
                (dx(m.pointer.x) + 20.).min((screen_w - 120.).max(0.)),
                (dy(m.pointer.y) + 20.).min((screen_h - 116.).max(0.)),
            );
            view = view.child(
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .p_1()
                    .rounded_md()
                    .bg(cx.theme().background)
                    .text_color(cx.theme().foreground)
                    .flex()
                    .flex_col()
                    .child(
                        img(self.loupe.as_ref().unwrap().1.clone())
                            .w(px(78.))
                            .h(px(78.)),
                    )
                    .child(format!("#{:02X}{:02X}{:02X}", color[0], color[1], color[2])),
            );
        }
        if let Some(r) = m.selected
            && m.gesture.is_none()
            && m.bar_screen == screen
        {
            let width = (screen_w - 8.).clamp(100., 720.);
            let x = dx(r.x).clamp(4., (screen_w - width - 4.).max(4.));
            let height = if m.tool == Tool::Text {
                196.
            } else if m.tool != Tool::Select {
                160.
            } else {
                120.
            };
            let y = if dy(r.bottom()) + height < screen_h {
                dy(r.bottom()) + 4.
            } else {
                (dy(r.y) - height).clamp(4., (screen_h - height).max(4.))
            };
            let mut bar = div()
                .occlude()
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(width))
                .p_2()
                .rounded_lg()
                .border_1()
                .border_color(cx.theme().border)
                .bg(cx.theme().background)
                .text_color(cx.theme().foreground)
                .flex()
                .flex_col()
                .gap_1();
            let mut row = div().flex().flex_wrap().gap_1();
            for t in [
                Tool::Select,
                Tool::Rect,
                Tool::Ellipse,
                Tool::Arrow,
                Tool::Pen,
                Tool::Text,
                Tool::Mosaic,
                Tool::Badge,
            ] {
                let mut b = Button::new(t.label()).small().label(t.label());
                if m.tool == t {
                    b = b.primary();
                }
                row = row.child(b.on_click(cx.listener(move |v, _, w, c| {
                    v.model.borrow_mut().tool = t;
                    w.focus(&v.focus, c);
                    c.refresh_windows();
                })));
            }
            for label in ["撤销", "重做"] {
                row = row.child(
                    Button::new(label)
                        .small()
                        .label(label)
                        .on_click(cx.listener(move |v, _, w, c| v.cmd(label, w, c))),
                );
            }
            bar = bar.child(row);
            if m.tool != Tool::Select {
                let mut properties = div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child("粗细")
                    .child(
                        div()
                            .w(px(100.))
                            .child(Slider::new(&self.weight).accessibility_label("标注粗细")),
                    )
                    .child(format!("{} px", self.weight.read(cx).value().end().round()));
                if m.tool != Tool::Mosaic {
                    for (i, name) in ["红", "黄", "绿", "蓝", "白", "黑"].into_iter().enumerate()
                    {
                        let mut b = Button::new(("color", i)).small().label(name);
                        if m.color == i {
                            b = b.primary();
                        }
                        properties =
                            properties.child(b.on_click(cx.listener(move |v, _, _, c| {
                                v.model.borrow_mut().color = i;
                                c.refresh_windows();
                            })));
                    }
                }
                bar = bar.child(properties);
            }
            if m.tool == Tool::Text {
                bar = bar.child(
                    lesportal_ui::Input::new(&self.input)
                        .aria_label("输入标注文字，再点击选区放置"),
                );
            }
            let mut actions = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_1()
                .child(format!("{} × {}", r.w, r.h));
            for (label, phase) in [
                ("文字识别", 2),
                ("二维码", 2),
                ("长截图", 3),
                ("录屏", 4),
                ("钉图", 1),
                ("另存", 1),
                ("取消", 1),
                ("确认", 1),
            ] {
                if m.run.ticket.phase >= phase {
                    let mut b = Button::new(label).small().label(label);
                    if label == "确认" {
                        b = b.primary();
                    }
                    actions = actions
                        .child(b.on_click(cx.listener(move |v, _, w, c| v.cmd(label, w, c))));
                }
            }
            bar = bar.child(actions);
            if !m.notice.is_empty() {
                bar = bar.child(div().text_sm().child(m.notice.clone()));
            }
            view = view.child(bar);
        }
        view
    }
}
