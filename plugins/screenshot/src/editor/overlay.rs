//! Per-monitor selection surface. Coordinates are converted to DIPs only at paint time.
use super::*;

fn block(x: f32, y: f32, w: f32, h: f32) -> Div {
    div().absolute().left(px(x)).top(px(y)).w(px(w)).h(px(h))
}
fn cursor(m: &Model, scale: f32) -> CursorStyle {
    if m.tool != Tool::Select {
        return if !m.selected.is_some_and(|r| r.has(m.pointer)) {
            CursorStyle::Arrow
        } else if m.tool == Tool::Text {
            CursorStyle::IBeam
        } else {
            CursorStyle::Crosshair
        };
    }
    let handle = match m.gesture {
        Some(Gesture::Resize(x, y, ..)) => Some((x, y)),
        Some(Gesture::Move(..)) => return CursorStyle::ClosedHand,
        Some(_) => None,
        None => m.handle_at(m.pointer, scale),
    };
    match handle {
        Some((0, _)) => CursorStyle::ResizeUpDown,
        Some((_, 0)) => CursorStyle::ResizeLeftRight,
        Some((x, y)) if x == y => CursorStyle::ResizeUpLeftDownRight,
        Some(_) => CursorStyle::ResizeUpRightDownLeft,
        None if m.gesture.is_none() && m.selected.is_some_and(|r| r.has(m.pointer)) => {
            CursorStyle::OpenHand
        }
        _ => CursorStyle::Crosshair,
    }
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
        let show_toolbar_here = m
            .selected
            .is_some_and(|r| m.toolbar_screen(r) == Some(screen));
        let hovering = m.gesture.is_none() && m.selected.is_none();
        let rect = m.selected.or(if hovering { m.hover } else { None });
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
                        view = view.child(block(ax, ay, bw, bh).bg(rgba(0x00000096)));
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
                        .border_color(rgb(if hovering { 0xff9800 } else { 0x3b9eff })),
                );
                if (hovering && screen.has(m.pointer)) || show_toolbar_here {
                    let label_x = l.clamp(4., (screen_w - 112.).max(4.));
                    let label_y = if t >= 25. {
                        t - 24.
                    } else {
                        (b + 4.).min((screen_h - 22.).max(0.))
                    };
                    view = view.child(
                        div()
                            .absolute()
                            .left(px(label_x))
                            .top(px(label_y))
                            .px(px(6.))
                            .py(px(3.))
                            .rounded(px(2.))
                            .font_family("Consolas")
                            .text_size(px(12.))
                            .bg(rgba(0x101010e6))
                            .text_color(white())
                            .child(format!("{} × {}", r.w, r.h)),
                    );
                }
                if m.selected.is_some()
                    && m.tool == Tool::Select
                    && !matches!(m.gesture, Some(Gesture::New(_)))
                {
                    for (pt, _, _) in r.handles() {
                        view = view.child(
                            block(dx(pt.x) - 3.5, dy(pt.y) - 3.5, 7., 7.)
                                .bg(white())
                                .border_1()
                                .border_color(rgb(0x222222)),
                        );
                    }
                }
            } else {
                view = view.child(block(0., 0., screen_w, screen_h).bg(rgba(0x00000096)));
            }
        } else {
            view = view.child(block(0., 0., screen_w, screen_h).bg(rgba(0x00000096)));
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
            .cursor(cursor(&m, s))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, e: &MouseDownEvent, w, c| {
                    let p = native::event_point(w, e.position);
                    if e.click_count == 2
                        && v.model.borrow().selected.is_some_and(|r| r.has(p))
                        && v.model.borrow().tool == Tool::Select
                    {
                        v.cmd("确认", w, c);
                        return;
                    }
                    let thickness = v.weight.read(c).value().end();
                    {
                        let mut m = v.model.borrow_mut();
                        if m.busy {
                            return;
                        }
                        m.commit_text(c);
                        m.thickness = thickness;
                        if m.tool == Tool::Text
                            && let Some(r) = m.selected.filter(|r| r.has(p))
                        {
                            v.input.update(c, |i, c| i.set_value("", w, c));
                            let mark =
                                Mark::new(Tool::Text, p.relative(r), COLORS[m.color], thickness);
                            m.typing = Some(InlineText {
                                editor: v.input.clone(),
                                monitor: v.monitor,
                                mark,
                            });
                            v.input.read(c).focus_handle(c).focus(w, c);
                            c.refresh_windows();
                            return;
                        }
                        w.focus(&v.focus, c);
                        m.down(p, w.scale_factor());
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
        if m.shows_loupe() && screen.has(m.pointer) {
            if m.gesture.is_none() || !m.notice.is_empty() {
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
                        .child(if m.notice.is_empty() {
                            hint.to_string()
                        } else {
                            m.notice.clone()
                        }),
                );
            }
            let p = m.bounds.clamp(m.pointer).relative(m.bounds);
            let color = m.frame.get_pixel(p.x as u32, p.y as u32);
            if self.loupe.as_ref().is_none_or(|(at, _)| *at != p) {
                let w0 = 9.min(screen.w as u32);
                let h0 = 9.min(screen.h as u32);
                let sample = image::imageops::crop_imm(
                    m.frame.as_ref(),
                    ((m.pointer.x - 4).clamp(screen.x, screen.right() - w0 as i32) - m.bounds.x)
                        as u32,
                    ((m.pointer.y - 4).clamp(screen.y, screen.bottom() - h0 as i32) - m.bounds.y)
                        as u32,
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
                        81,
                        81,
                        image::imageops::FilterType::Nearest,
                    )),
                ));
            }
            let label = format!(
                "#{:02X}{:02X}{:02X}  {},{},{}",
                color[0], color[1], color[2], color[0], color[1], color[2]
            );
            let text_width = label.len() as f32 * 7.;
            let width = (text_width + 34.).max(89.);
            let flip = |p: f32, size: f32, limit: f32| {
                if p + 18. + size <= limit {
                    p + 18.
                } else {
                    (p - size - 18.).max(0.)
                }
            };
            let (x, y) = (
                flip(dx(m.pointer.x), width, screen_w),
                flip(dy(m.pointer.y), 116., screen_h),
            );
            view = view.child(
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .p_1()
                    .rounded(px(4.))
                    .bg(rgba(0x101010e6))
                    .text_color(white())
                    .flex()
                    .flex_col()
                    .child(
                        img(self.loupe.as_ref().unwrap().1.clone())
                            .w(px(81.))
                            .h(px(81.)),
                    )
                    .child(
                        div()
                            .mt(px(4.))
                            .px(px(4.))
                            .py(px(2.))
                            .rounded(px(2.))
                            .bg(rgba(0x00000033))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(div().size(px(12.)).bg(rgb((u32::from(color[0]) << 16)
                                | (u32::from(color[1]) << 8)
                                | u32::from(color[2]))))
                            .child(
                                div()
                                    .font_family("Consolas")
                                    .text_size(px(11.))
                                    .child(label),
                            ),
                    ),
            );
        }
        if let (Some(typing), Some(r)) = (&m.typing, m.selected)
            && typing.monitor == screen
        {
            let at = typing.mark.points[0];
            let x = dx(r.x + at.x);
            let y = dy(r.y + at.y);
            let font = (12. + typing.mark.thickness * 3.) / s;
            let text = typing.editor.read(cx).value();
            let width = (text.chars().count() as f32 * font + font)
                .max(18.)
                .min((dx(r.right()).min(screen_w) - x).max(1.));
            let height = (font * 1.5).min((dy(r.bottom()).min(screen_h) - y).max(1.));
            view = view.child(
                block(x, y, width, height)
                    .occlude()
                    .overflow_hidden()
                    .child(
                        gpui_kit::component::input::Input::new(&typing.editor)
                            .aria_label("标注文字")
                            .appearance(false)
                            .bordered(false)
                            .p_0()
                            .size_full()
                            .font_family("Microsoft YaHei UI")
                            .text_size(px(font))
                            .text_color(rgb(typing.mark.color)),
                    ),
            );
        }
        if let Some(r) = m.selected
            && m.gesture.is_none()
            && show_toolbar_here
        {
            let visible = r.intersect(screen).unwrap_or(r);
            let selection = Bounds::from_corners(
                point(px(dx(visible.x)), px(dy(visible.y))),
                point(px(dx(visible.right())), px(dy(visible.bottom()))),
            );
            view = view.child(self.toolbar(&m, selection, px((screen_w - 8.).max(1.)), cx));
        }
        view
    }
}
