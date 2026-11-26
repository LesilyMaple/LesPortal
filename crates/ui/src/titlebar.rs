use gpui_kit::{
    AnyWindowHandle, App, Context, Entity, FontWeight, SharedString, TitlebarOptions, Window,
    WindowOptions,
    component::{ActiveTheme, TitleBar, label::Label},
    div,
    prelude::*,
};

#[cfg(windows)]
use gpui_kit::{
    Div, MouseButton, Pixels, WindowControlArea,
    component::{GlobalState, Icon, IconName, Sizable, TITLE_BAR_HEIGHT, h_flex},
    px,
};

struct WindowFrame<V: Render> {
    title: SharedString,
    content: Entity<V>,
}

impl<V: Render> Render for WindowFrame<V> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let surface = crate::window_surface(window, cx);
        #[cfg(windows)]
        crate::material::update_corner_colors(
            window,
            surface,
            *cx.theme().tokens.title_bar,
            cx.theme().mode.is_dark(),
        );
        let frame = div()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(surface);
        #[cfg(windows)]
        let radius = if crate::material::uses_rounded_frame(window) {
            cx.theme().window_radius
        } else {
            px(0.)
        };
        #[cfg(windows)]
        let frame = frame.rounded(radius);
        frame
            .when(!window.is_fullscreen(), |frame| {
                let label = div().flex_1().min_w_0().flex().items_center().child(
                    Label::new(self.title.clone())
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(crate::SECONDARY_TEXT_SIZE)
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
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .overflow_hidden()
                    .child(self.content.clone()),
            )
    }
}

#[cfg(windows)]
fn title_bar(label: Div, window: &Window, cx: &App, radius: Pixels) -> impl IntoElement {
    let controls = window.window_controls();
    let maximized = window.is_maximized();
    h_flex()
        .id("title-bar")
        .h(TITLE_BAR_HEIGHT)
        .flex_shrink_0()
        .bg(cx.theme().tokens.title_bar)
        .rounded_t(radius)
        .border_b_1()
        .border_color(cx.theme().title_bar_border)
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            GlobalState::suppress_text_selection(cx)
        })
        .child(
            label
                .h_full()
                .pl(px(12.))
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
) -> impl IntoElement {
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
        .w(px(44.))
        .h_full()
        .flex_shrink_0()
        .p(px(4.))
        .window_control_area(area)
        .child(
            h_flex()
                .id("highlight")
                .size_full()
                .justify_center()
                .rounded(theme.radius)
                .text_color(theme.foreground)
                .group_hover(id, |style| style.bg(hover).text_color(foreground))
                .group_active(id, |style| style.bg(pressed).text_color(foreground))
                .child(Icon::new(icon).small()),
        )
}

/// Open a desktop window with a shared title bar and a single material surface.
/// Windows caption controls use non-client hit tests to preserve system window actions.
pub fn open_window<V: Render>(
    title: impl Into<SharedString>,
    mut options: WindowOptions,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
) -> gpui_kit::Result<(AnyWindowHandle, Entity<V>)> {
    let title = title.into();
    options.titlebar = Some(TitlebarOptions {
        title: Some(title.clone()),
        ..TitleBar::title_bar_options()
    });
    options.app_owns_titlebar_drag = true;
    options.window_background = crate::window_background();
    let (handle, frame) = gpui_kit::open_window(options, cx, |window, cx| {
        #[cfg(windows)]
        crate::material::extend_client_frame(window, cx.theme().window_radius);
        let content = build(window, cx);
        cx.new(|_| WindowFrame { title, content })
    })?;
    Ok((handle, frame.read(cx).content.clone()))
}
