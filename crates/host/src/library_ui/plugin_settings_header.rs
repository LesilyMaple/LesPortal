use super::*;
use crate::main_style;
use gpui_kit::{
    App, Axis, Div, FocusHandle, FontWeight, Role, ScrollHandle, Subscription, Task,
    base::Popup,
    component::{Icon, ThemeStyled},
    px, relative,
};
use lesportal_ui::{CompactControlSize, zh};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Disclosure {
    Closed,
    Hover,
    Pinned,
}

// Kit's Popup supplies the anchor and deferred surface. Hover can reveal the
// information without taking focus from a setting the user is editing.
struct InfoState {
    mode: Disclosure,
    over_button: bool,
    over_card: bool,
    delay: Option<Task<()>>,
    button_focus: FocusHandle,
    scroll: Entity<ScrollHandle>,
    _keys: Subscription,
    _blur: Subscription,
    _activation: Subscription,
}

impl InfoState {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let button_focus = cx.focus_handle();
        let blur = cx.on_blur(&button_focus, window, |state, _, cx| {
            if state.mode == Disclosure::Pinned {
                state.close(cx);
            }
        });
        let activation = cx.observe_window_activation(window, |state, window, cx| {
            if !window.is_window_active() {
                state.close(cx);
            }
        });
        let own_window = window.window_handle();
        let weak = cx.weak_entity();
        let keys = cx.intercept_keystrokes(move |event, window, app| {
            if window.window_handle() != own_window || event.keystroke.modifiers.modified() {
                return;
            }
            let _ = weak.update(app, |state, cx| {
                if state.mode == Disclosure::Closed {
                    return;
                }
                let key = event.keystroke.key.as_str();
                if key == "escape" {
                    state.close(cx);
                } else if state.mode == Disclosure::Pinned && state.button_focus.is_focused(window)
                {
                    let scroll = state.scroll.read(cx);
                    let mut pos = scroll.offset();
                    let limit = scroll.max_offset().y;
                    let page = scroll.bounds().size.height;
                    pos.y = match key {
                        "down" => pos.y - main_style::BODY,
                        "up" => pos.y + main_style::BODY,
                        "pagedown" => pos.y - page,
                        "pageup" => pos.y + page,
                        "home" => px(0.),
                        "end" => -limit,
                        _ => return,
                    }
                    .clamp(-limit, px(0.));
                    scroll.set_offset(pos);
                    cx.notify();
                } else {
                    return;
                }
                window.prevent_default();
                cx.stop_propagation();
            });
        });
        Self {
            mode: Disclosure::Closed,
            over_button: false,
            over_card: false,
            delay: None,
            button_focus,
            scroll: cx.new(|_| ScrollHandle::new()),
            _keys: keys,
            _blur: blur,
            _activation: activation,
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.delay = None;
        self.over_card = false;
        if self.mode != Disclosure::Closed {
            self.mode = Disclosure::Closed;
            self.scroll.read(cx).set_offset(Default::default());
            cx.notify();
        }
    }

    fn hover_changed(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.delay = None;
        if self.mode == Disclosure::Pinned || !window.is_window_active() {
            return;
        }
        let (next, millis) = match (self.over_button || self.over_card, self.mode) {
            (true, Disclosure::Closed) => (Disclosure::Hover, 450),
            (false, Disclosure::Hover) => (Disclosure::Closed, 250),
            _ => return,
        };
        self.delay = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(millis))
                .await;
            let _ = weak.update(cx, |state, cx| {
                if next == Disclosure::Closed {
                    state.close(cx);
                } else {
                    state.mode = next;
                    cx.notify();
                }
            });
        }));
    }
}

impl LibraryWindow {
    pub(super) fn plugin_settings_header(
        &self,
        package: &InstalledPackage,
        usage: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let manifest = &package.manifest;
        let plugin_id = manifest.plugin_id.clone();
        let scale = self.manager.text_scale;
        let size = CompactControlSize::new(scale);
        let info = window.use_keyed_state(
            format!("plugin-info-{}-{}", plugin_id, package.content_hash),
            cx,
            InfoState::new,
        );
        let state = info.read(cx);
        let opened = state.mode != Disclosure::Closed;
        let button = main_style::button("plugin-info-button")
            .ghost()
            .size(size.target_height())
            .icon(Icon::default().path("icons/info.svg"))
            .accessibility_label(zh!("host.shell.pluginInfo"))
            .toggled(opened)
            .track_focus(&state.button_focus)
            .on_hover(window.listener_for(&info, |s, over, window, cx| {
                s.over_button = *over;
                s.hover_changed(window, cx);
            }))
            .on_click(window.listener_for(&info, |s, _, window, cx| {
                if s.mode == Disclosure::Pinned {
                    s.close(cx);
                } else {
                    s.delay = None;
                    s.mode = Disclosure::Pinned;
                    s.button_focus.focus(window, cx);
                    cx.notify();
                }
            }));
        let mut popup = Popup::new("plugin-info-anchor", button)
            .offset(px(4.))
            .flex_shrink_0();
        if opened {
            let scroll = state.scroll.clone();
            let panel = plugin_info_content(package, usage, scale, window, cx, &scroll)
                .id("plugin-info-card")
                .role(Role::Tooltip)
                .on_hover(window.listener_for(&info, |s, over, window, cx| {
                    s.over_card = *over;
                    s.hover_changed(window, cx);
                }))
                .on_mouse_down_out(window.listener_for(&info, |s, _, _, cx| {
                    if !s.over_button {
                        s.close(cx);
                    }
                }));
            popup = popup.content(panel);
        }
        let manage = main_style::button("plugin-header-manage")
            .text()
            .h(size.target_height())
            .flex_shrink_0()
            .accessibility_label(zh!("host.shell.manage"))
            .child(
                Label::new(zh!("host.shell.manage"))
                    .text_color(cx.theme().link)
                    .text_size(size.text_size()),
            )
            .on_click(cx.listener(move |view, _, window, cx| {
                view.open_manager_detail(plugin_id.clone(), window, cx);
            }));
        div()
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        Label::new(manifest.name.clone())
                            .min_w_0()
                            .truncate()
                            .text_size(main_style::CARD_TITLE * scale)
                            .line_height(px(24.) * scale)
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(popup)
                    .child(
                        div()
                            .min_w_0()
                            .max_w(relative(0.5))
                            .rounded(main_style::STATUS_RADIUS)
                            .bg(self.surfaces.badge)
                            .px_2()
                            .py_0p5()
                            .child(
                                Label::new(self.plugin_settings_status(package))
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_size(size.text_size())
                                    .line_height(size.line_height()),
                            ),
                    ),
            )
            .child(manage)
    }
}

fn plugin_info_content(
    package: &InstalledPackage,
    usage: Option<String>,
    scale: f32,
    window: &Window,
    cx: &App,
    scroll: &Entity<ScrollHandle>,
) -> Div {
    let m = &package.manifest;
    let size = CompactControlSize::new(scale);
    let line = |text: String| {
        Label::new(text)
            .w_full()
            .min_w_0()
            .whitespace_normal()
            .text_size(size.text_size())
            .line_height(size.line_height())
    };
    let field = |name: &str, value: &str| line(format!("{name}  {value}"));
    let viewport = window.viewport_size();
    let contents = div()
        .id("plugin-info-fields")
        .overflow_y_scroll()
        .restrict_scroll_to_axis()
        .track_scroll(scroll.read(cx))
        .max_h((viewport.height - px(32.)).max(px(44.)))
        .p_3()
        .pr_5()
        .flex()
        .flex_col()
        .gap_2()
        .min_w_0()
        .w_full()
        .child(line(m.name.clone()).font_weight(FontWeight::SEMIBOLD))
        .when(!m.description.trim().is_empty(), |d| {
            d.child(line(m.description.trim().to_owned()))
        })
        .child(field(zh!("detail.version"), &m.version))
        .child(match m.author() {
            Some(author) => field(zh!("host.shell.pluginAuthor"), author),
            None => field(zh!("host.shell.pluginPublisher"), &m.publisher.name),
        })
        .when_some(m.published_at(), |d, date| {
            d.child(field(zh!("host.shell.pluginPublishedAt"), date))
        })
        .when_some(usage, |d, hint| {
            d.child(line(hint).text_color(cx.theme().muted_foreground))
        });
    div()
        .popover_style(cx)
        .w((px(340.) * scale).min((viewport.width - px(16.)).max(px(1.))))
        .child(
            ScrollContainer::tracked("plugin-info-scroll", Axis::Vertical, scroll, contents)
                .with_scrollbar(),
        )
}
