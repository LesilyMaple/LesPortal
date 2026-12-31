use crate::design::{self, window_tokens};
use gpui_kit::{
    AnyWindowHandle, App, Context, Div, Entity, SharedString, TitlebarOptions, Window,
    WindowOptions,
    component::{ActiveTheme, TitleBar, label::Label},
    div,
    prelude::*,
};

#[cfg(windows)]
use gpui_kit::{
    MouseButton, WindowControlArea,
    component::{GlobalState, Icon, IconName, TITLE_BAR_HEIGHT, h_flex},
};

struct WindowFrame<V: Render> {
    caption: Option<SharedString>,
    caption_scale: f32,
    context_title: Option<fn(&V, &Window) -> SharedString>,
    reading: Option<crate::ReadingSurface>,
    content: Entity<V>,
}

impl<V: Render> Render for WindowFrame<V> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        design::runtime::check_window_rem(window, cx);
        crate::compact::prepare_button_focus(window, cx);
        let surface = crate::window_surface(window, cx);
        let reading = self
            .reading
            .map_or(cx.theme().transparent, |layer| layer.color(window, cx));
        let caption = self.caption.clone().filter(|_| !window.is_fullscreen());
        #[cfg(windows)]
        crate::material::update_corner_colors(
            window,
            surface,
            reading,
            if caption.is_some() {
                *cx.theme().tokens.title_bar
            } else {
                cx.theme().transparent
            },
            cx.theme().mode.is_dark(),
        );
        let frame = div()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(surface);
        #[cfg(windows)]
        let theme_radius = design::window_radius(cx);
        #[cfg(windows)]
        let radius = if !crate::material::uses_rounded_frame(window) {
            design::SQUARE_RADIUS
        } else if self.caption.is_some() && theme_radius != design::SQUARE_RADIUS {
            design::CAPTION_FRAME_RADIUS
        } else {
            theme_radius
        };
        #[cfg(windows)]
        let frame = frame.rounded(radius);
        let body = div()
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(reading);
        #[cfg(windows)]
        let body = body.when(self.reading.is_some(), |body| body.rounded(radius));
        frame
            .when_some(caption, |frame, title| {
                let title = if let Some(caption) = self.context_title {
                    let current = caption(self.content.read(cx), window);
                    self.caption = Some(current.clone());
                    current
                } else {
                    title
                };
                let label = div().flex_1().min_w_0().flex().items_center().child(
                    design::caption(Label::new(title), self.caption_scale)
                        .truncate()
                        .font_weight(crate::design::WEIGHT_STRONG)
                        .text_color(cx.theme().foreground),
                );
                #[cfg(windows)]
                let bar = title_bar(label, window, cx, radius);
                #[cfg(not(windows))]
                let bar = TitleBar::new()
                    .bg(cx.theme().tokens.title_bar)
                    .border_color(cx.theme().title_bar_border)
                    .child(label);
                frame.child(bar)
            })
            .child(body.child(self.content.clone()))
    }
}

#[cfg(windows)]
fn title_bar(
    label: Div,
    window: &Window,
    cx: &App,
    radius: design::RadiusToken,
) -> impl IntoElement {
    let controls = window.window_controls();
    let maximized = window.is_maximized();
    h_flex()
        .on_children_prepainted(design::runtime::check_caption_controls)
        .id("title-bar")
        .h(TITLE_BAR_HEIGHT)
        .flex_shrink_0()
        .bg(cx.theme().tokens.title_bar)
        .rounded_t(radius)
        .border_b(design::HAIRLINE.pixels())
        .border_color(cx.theme().title_bar_border)
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            GlobalState::suppress_text_selection(cx)
        })
        .child(
            label
                .h_full()
                .px(design::COMPACT_PADDING)
                .window_control_area(WindowControlArea::Drag),
        )
        .when(controls.minimize, |bar| {
            bar.child(caption_button(
                "minimize",
                WindowControlArea::Min,
                IconName::WindowMinimize,
                cx,
            ))
        })
        .when(controls.maximize, |bar| {
            let icon = if maximized {
                IconName::WindowRestore
            } else {
                IconName::WindowMaximize
            };
            bar.child(caption_button("maximize", WindowControlArea::Max, icon, cx))
        })
        .child(caption_button(
            "close",
            WindowControlArea::Close,
            IconName::WindowClose,
            cx,
        ))
}

#[cfg(windows)]
fn caption_button(
    id: &'static str,
    area: WindowControlArea,
    icon: IconName,
    cx: &App,
) -> impl IntoElement + Styled {
    let theme = cx.theme();
    let (hover, pressed, foreground) = if area == WindowControlArea::Close {
        (theme.danger, theme.danger_active, theme.danger_foreground)
    } else {
        (
            theme.secondary_hover,
            theme.secondary_active,
            theme.secondary_foreground,
        )
    };
    // Keep the whole caption cell available to the OS; only its painted feedback is inset.
    div()
        .id(id)
        .group(id)
        .w(window_tokens::CAPTION_BUTTON_WIDTH)
        .h_full()
        .flex_shrink_0()
        .p(design::COMPACT_INSET)
        .cursor_pointer()
        .window_control_area(area)
        .child(
            h_flex()
                .on_children_prepainted(design::runtime::check_caption_icon)
                .id("highlight")
                .size_full()
                .justify_center()
                .rounded(design::CONTROL_RADIUS)
                .text_color(theme.foreground)
                .group_hover(id, |style| style.bg(hover).text_color(foreground))
                .group_active(id, |style| style.bg(pressed).text_color(foreground))
                // Full and partial layouts can inherit different rem sizes.
                .child(design::sized_icon(
                    Icon::new(icon),
                    design::INDICATOR_ICON_SIZE,
                )),
        )
}

/// Non-editable headings (confirmation and parameter editing) can use native
/// caption hit testing across their full width.
pub fn floating_header(content: impl IntoElement, window: &Window, _cx: &App) -> Div {
    #[cfg(windows)]
    {
        h_flex()
            .w_full()
            // The heading replaces the query editor in the same drag strip.
            .min_h(design::control_tokens::QUERY_MIN_HEIGHT)
            .flex_shrink_0()
            .when(!window.is_fullscreen(), |row| {
                row.window_control_area(WindowControlArea::Drag)
            })
            .child(div().flex_1().min_w_0().child(content))
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        div().w_full().child(content)
    }
}

/// A text editor must still receive client clicks. Unlike a native Drag
/// caption, this gesture leaves multi-click, Shift selection and touch alone.
pub fn begin_floating_drag(event: &gpui_kit::MouseDownEvent, window: &Window) {
    #[cfg(windows)]
    if event.button == MouseButton::Left
        && event.click_count == 1
        && !event.modifiers.modified()
        && !window.last_input_was_touch()
        && !window.is_fullscreen()
        && !window.is_maximized()
    {
        crate::material::arm_header_drag(window);
    }
    #[cfg(not(windows))]
    let _ = (event, window);
}

/// Toggle the current window from a preview shortcut or a double-click.
pub fn toggle_maximized(window: &Window) {
    // GPUI's Windows zoom only maximizes. Post the native restore to the same window.
    #[cfg(windows)]
    if window.is_maximized() {
        use windows_sys::Win32::{
            Foundation::HWND,
            UI::WindowsAndMessaging::{SW_RESTORE, ShowWindowAsync},
        };
        let hwnd = crate::foreground_window_handle(window) as HWND;
        if !hwnd.is_null() {
            unsafe {
                ShowWindowAsync(hwnd, SW_RESTORE);
            }
        }
        return;
    }
    window.zoom_window();
}

/// Open a desktop window with a shared title bar and a single material surface.
/// Windows caption controls use non-client hit tests to preserve system window actions.
pub fn open_window<V: Render>(
    title: impl Into<SharedString>,
    options: WindowOptions,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
) -> gpui_kit::Task<gpui_kit::Result<(AnyWindowHandle, Entity<V>)>> {
    open_frame(title.into(), options, None, None, cx, build)
}

/// Keep a stable OS title while showing the current view in the existing caption.
pub fn open_window_with_caption<V: Render>(
    title: impl Into<SharedString>,
    options: WindowOptions,
    cx: &mut App,
    caption: fn(&V, &Window) -> SharedString,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
) -> gpui_kit::Task<gpui_kit::Result<(AnyWindowHandle, Entity<V>)>> {
    open_frame(title.into(), options, None, Some(caption), cx, build)
}

/// On Windows the search bar or a non-editable heading serves as the title
/// area. It shares one reading surface with the results and footer. Other
/// platforms keep the standard title bar.
pub fn open_floating_window<V: Render>(
    title: impl Into<SharedString>,
    options: WindowOptions,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
) -> gpui_kit::Task<gpui_kit::Result<(AnyWindowHandle, Entity<V>)>> {
    open_frame(
        title.into(),
        options,
        Some(crate::ReadingSurface::CommandPanel),
        None,
        cx,
        build,
    )
}

fn open_frame<V: Render>(
    title: SharedString,
    mut options: WindowOptions,
    reading: Option<crate::ReadingSurface>,
    context_title: Option<fn(&V, &Window) -> SharedString>,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
) -> gpui_kit::Task<gpui_kit::Result<(AnyWindowHandle, Entity<V>)>> {
    options.titlebar = Some(TitlebarOptions {
        title: Some(title.clone()),
        ..TitleBar::title_bar_options()
    });
    options.app_owns_titlebar_drag = true;
    options.window_background = crate::window_background();
    #[cfg(windows)]
    let minimum = options.window_min_size;
    let opening = gpui_kit::open_window(options, cx, move |window, cx| {
        let caption = (reading.is_none() || !cfg!(windows)).then_some(title);
        #[cfg(windows)]
        {
            let theme_radius = design::window_radius(cx);
            let radius = if caption.is_some() && theme_radius != design::SQUARE_RADIUS {
                design::CAPTION_FRAME_RADIUS
            } else {
                theme_radius
            };
            crate::material::extend_client_frame(window, radius.pixels(), minimum);
        }
        let content = build(window, cx);
        cx.new(|cx: &mut Context<WindowFrame<V>>| {
            if let Some(caption) = context_title {
                cx.observe_in(&content, window, move |frame, view, window, cx| {
                    if frame.caption.as_ref() != Some(&caption(view.read(cx), window)) {
                        cx.notify();
                    }
                })
                .detach();
            }
            let mut caption_scale = 1.;
            if caption.is_some() {
                caption_scale = window_tokens::caption_scale();
                cx.observe_window_activation(window, |frame, window, cx| {
                    if window.is_window_active() {
                        let scale = window_tokens::caption_scale();
                        if scale != frame.caption_scale {
                            frame.caption_scale = scale;
                            cx.notify();
                        }
                    }
                })
                .detach();
            }
            WindowFrame {
                caption,
                caption_scale,
                context_title,
                reading,
                content,
            }
        })
    });
    cx.spawn(async move |cx| {
        let (handle, frame) = opening.await?;
        Ok((handle, cx.update(|cx| frame.read(cx).content.clone())))
    })
}
