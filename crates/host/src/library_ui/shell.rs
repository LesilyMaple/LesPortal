use super::*;
use crate::main_style;
use gpui_kit::component::{Icon, Selectable, sidebar::SidebarHeader};
use gpui_kit::{Div, px};
use lesportal_ui::zh;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ShellPage {
    Panel,
    Wheel,
    Settings,
    Ai,
    Manage,
    ManagerDetail(String),
    Tasks,
    Keys,
    Plugin(String),
}

impl ShellPage {
    fn key(&self) -> String {
        match self {
            Self::Plugin(id) => format!("shell-plugin-{id}"),
            Self::ManagerDetail(id) => format!("shell-manage-plugin-{id}"),
            page => format!("shell-{page:?}"),
        }
    }

    fn group(&self) -> &'static str {
        match self {
            Self::Wheel | Self::Panel => zh!("host.shell.triggers"),
            Self::Plugin(_) => zh!("host.shell.plugins"),
            _ => zh!("host.shell.settings"),
        }
    }

    fn title(&self, state: &LibraryState) -> String {
        match self {
            Self::Panel => zh!("library.palette"),
            Self::Wheel => zh!("host.shell.wheel"),
            Self::Settings => zh!("host.shell.preferences"),
            Self::Ai => lesportal_ui::zh!("host.ai.title"),
            Self::Manage => zh!("host.shell.manage"),
            Self::Tasks => zh!("task.nav"),
            Self::Keys => zh!("desktop.keys"),
            Self::Plugin(id) | Self::ManagerDetail(id) => {
                return state
                    .packages
                    .iter()
                    .find(|p| p.manifest.plugin_id == *id)
                    .map(|p| p.manifest.name.clone())
                    .unwrap_or_else(|| id.clone());
            }
        }
        .into()
    }
}

impl LibraryWindow {
    pub(super) fn open_manager_detail(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self
            .state
            .packages
            .iter()
            .any(|p| p.manifest.plugin_id == id)
        {
            self.navigate(ShellPage::Manage, cx);
            return;
        }
        self.navigate_window(ShellPage::ManagerDetail(id), window, cx);
    }

    pub(super) fn navigate(&mut self, page: ShellPage, cx: &mut Context<Self>) {
        if page != self.page {
            if self.guard_script_leave(super::script_settings::Leave::Page(page.clone()), cx) {
                return;
            }
            self.script_editor = None;
            self.script_leave = None;
            self.shortcut_edit = None;
            self.material_strength.editing = None;
            self.setting_editor = None;
            self.ai_editor = None;
            self.ai_delete = None;
            self.uninstall_delete_data = None;
            self.force_confirmation = None;
            self.upgrade_force_confirmation = None;
            self.task_force_confirmation = None;
            self.clear_for = None;
            self.page = page;
        }
        cx.notify();
    }

    pub(super) fn navigate_window(
        &mut self,
        page: ShellPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate(page.clone(), cx);
        if self.page == page {
            if let ShellPage::Plugin(id) | ShellPage::ManagerDetail(id) = &page
                && self.selected != *id
            {
                self.select(id.clone(), window, cx);
            }
            if matches!(page, ShellPage::ManagerDetail(_)) {
                self.manager_back.focus(window, cx);
            }
        }
    }

    fn nav_item(
        &self,
        page: ShellPage,
        icon: &'static str,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Button {
        let selected = page == self.page
            || page == ShellPage::Manage && matches!(self.page, ShellPage::ManagerDetail(_))
            || page == ShellPage::Settings
                && matches!(
                    self.page,
                    ShellPage::Tasks | ShellPage::Keys | ShellPage::Ai
                );
        let label = page.title(&self.state);
        let child = div()
            .relative()
            .w_full()
            .min_w_0()
            .flex()
            .gap_3()
            .items_center()
            .when(selected, |v| {
                v.child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .h_full()
                        .w(px(3.))
                        .rounded_full()
                        .bg(cx.theme().ring),
                )
            })
            .when(!compact, |v| v.pl_2())
            .child(Icon::default().path(icon).size_4())
            .when(compact, |v| v.justify_center())
            .when(!compact, |v| {
                v.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .when(selected, |label| {
                            label.font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        })
                        .child(label.clone()),
                )
            });
        main_style::button(page.key())
            .ghost()
            .w_full()
            .when(compact, |v| v.px_1())
            .when(selected, |v| {
                v.bg(cx.theme().sidebar_accent)
                    .text_color(cx.theme().sidebar_accent_foreground)
            })
            .selected(selected)
            .toggled(selected)
            .accessibility_label(label.clone())
            .tooltip(if let ShellPage::Plugin(id) = &page {
                format!("{label} · {id}")
            } else {
                label
            })
            .child(child)
            .on_click(cx.listener(move |v, _, window, cx| {
                if let ShellPage::Plugin(id) = &page {
                    if !v.state.packages.iter().any(|p| p.manifest.plugin_id == *id) {
                        v.navigate(ShellPage::Manage, cx);
                        return;
                    }
                }
                v.navigate_window(page.clone(), window, cx);
            }))
    }

    fn sidebar(&self, compact: bool, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let group = |title: String| {
            div().flex().flex_col().gap_1().when(!compact, |v| {
                v.child(
                    Label::new(title)
                        .text_size(main_style::AUXILIARY)
                        .text_color(muted),
                )
            })
        };
        let triggers = group(zh!("host.shell.triggers").into())
            .child(self.nav_item(ShellPage::Panel, "icons/square-terminal.svg", compact, cx))
            .child(self.nav_item(ShellPage::Wheel, "icons/chart-pie.svg", compact, cx));
        let settings = group(zh!("host.shell.settings").into())
            .child(self.nav_item(ShellPage::Settings, "icons/settings-2.svg", compact, cx))
            .child(self.nav_item(
                ShellPage::Manage,
                "icons/gallery-vertical-end.svg",
                compact,
                cx,
            ));
        let mut plugins = group(format!(
            zh!("host.shell.pluginCount"),
            self.state.packages.len()
        ));
        for package in &self.state.packages {
            plugins = plugins.child(self.nav_item(
                ShellPage::Plugin(package.manifest.plugin_id.clone()),
                "icons/cpu.svg",
                compact,
                cx,
            ));
        }
        if !compact && self.state.packages.is_empty() {
            plugins = plugins.child(
                div().px_2().child(
                    Label::new(zh!("host.shell.noPlugins"))
                        .text_size(main_style::AUXILIARY)
                        .text_color(cx.theme().muted_foreground),
                ),
            );
        }
        div()
            .w(px(if compact { 64. } else { 216. }))
            .h_full()
            .min_h_0()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(cx.theme().border)
            .child(
                SidebarHeader::new()
                    .p_4()
                    .justify_start()
                    .gap_2()
                    .child(Icon::default().path("icons/layout-dashboard.svg").size_5())
                    .when(!compact, |v| {
                        v.child(Label::new("LesPortal").text_size(main_style::CARD_TITLE))
                    }),
            )
            .child(
                ScrollContainer::vertical(
                    div().id("main-sidebar-scroll").flex_1().min_h_0().child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_5()
                            .pl_3()
                            .when(compact, |v| v.pl_2())
                            .pr(SCROLLBAR_GUTTER)
                            .py_2()
                            .child(triggers)
                            .child(settings)
                            .child(plugins),
                    ),
                )
                .with_scrollbar(),
            )
    }

    pub(super) fn settings_link(&self, page: ShellPage, cx: &mut Context<Self>) -> Button {
        main_style::button(page.key())
            .outline()
            .label(page.title(&self.state))
            .on_click(cx.listener(move |v, _, _, cx| v.navigate(page.clone(), cx)))
    }

    fn platform_settings(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(main_style::CARD_GAP)
            .child(
                self.surfaces
                    .card(cx)
                    .child(self.presentation_settings(window, cx)),
            )
            .child(self.surfaces.card(cx).child(self.close_settings_view(cx)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(self.settings_link(ShellPage::Keys, cx))
                    .child(self.settings_link(ShellPage::Ai, cx))
                    .child(self.settings_link(ShellPage::Tasks, cx))
                    .child(
                        main_style::button("shell-exit")
                            .ghost()
                            .label(zh!("task.quit"))
                            .on_click(cx.listener(|v, _, _, cx| v.request_exit(cx))),
                    ),
            )
    }

    fn breadcrumb(&self, title: String, is_manager_list: bool, cx: &mut Context<Self>) -> Div {
        let mut header = div()
            .flex()
            .items_center()
            .gap_2()
            .when(!is_manager_list, |v| {
                v.child(Icon::default().path("icons/panel-left.svg").size_4())
            });
        if matches!(self.page, ShellPage::ManagerDetail(_)) {
            header = header.child(
                crate::main_style::button("manager-back")
                    .ghost()
                    .label(zh!("host.shell.manage"))
                    .track_focus(&self.manager_back)
                    .on_click(cx.listener(|v, _, _, cx| v.navigate(ShellPage::Manage, cx))),
            );
        } else {
            header = header.child(
                Label::new(self.page.group())
                    .text_size(main_style::AUXILIARY)
                    .text_color(cx.theme().muted_foreground),
            );
        }
        if matches!(
            self.page,
            ShellPage::Tasks | ShellPage::Keys | ShellPage::Ai
        ) {
            header = header.child(self.settings_link(ShellPage::Settings, cx));
        }
        header
            .child(
                Label::new("/")
                    .text_size(main_style::AUXILIARY)
                    .text_color(cx.theme().muted_foreground),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_size(main_style::AUXILIARY)
                    .child(title),
            )
    }

    fn plugin_settings_page(&self, cx: &mut Context<Self>) -> Div {
        let Some(package) = self.package() else {
            return div();
        };
        div()
            .flex()
            .flex_col()
            .gap(main_style::CARD_GAP)
            .children(self.plugin_settings_body(package, cx))
            .children(self.plugin_settings_actions(package, cx))
    }

    fn shell_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        match &self.page {
            ShellPage::Panel => div()
                .flex()
                .flex_col()
                .gap(main_style::CARD_GAP)
                .child(self.panel_home_view(window, cx))
                .child(self.panel_settings_view(cx)),
            ShellPage::Wheel => div()
                .flex()
                .flex_col()
                .gap(main_style::CARD_GAP)
                .child(self.wheel_preview(window, cx))
                .child(self.wheel_settings_view(cx)),
            ShellPage::Settings => self.platform_settings(window, cx),
            ShellPage::Ai => self.ai_settings(cx),
            ShellPage::Keys => self.shortcut_settings_view(cx),
            ShellPage::Tasks => self.task_center(cx),
            ShellPage::Manage => self.manager_view(window, cx),
            ShellPage::ManagerDetail(id) => self
                .state
                .packages
                .iter()
                .find(|p| &p.manifest.plugin_id == id)
                .map(|p| self.details(p, cx))
                .unwrap_or_else(div),
            ShellPage::Plugin(id) if id == lesportal_protocol::SCRIPT_PLUGIN => {
                self.script_settings_page(window, cx)
            }
            ShellPage::Plugin(_) => self.plugin_settings_page(cx),
        }
    }
}

impl Render for LibraryWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        main_style::prepare(window);
        self.surfaces = main_style::Surfaces::for_window(window, cx);
        let restore_row = match (&self.rendered_page, &self.page) {
            (ShellPage::ManagerDetail(id), ShellPage::Manage) => Some(id.clone()),
            _ => None,
        };
        if self.page != self.rendered_page {
            ScrollContainer::cancel(window, cx);
            self.rendered_page = self.page.clone();
        }
        let title = self.page.title(&self.state);
        let show_confirmation = self.state.activity.closing
            || self.exit_requested
            || self
                .state
                .activity
                .prompt
                .as_ref()
                .is_some_and(|p| !p.is_panel());
        let is_manager_list = self.page == ShellPage::Manage
            && !show_confirmation
            && self.state.install_review.is_none();
        if show_confirmation || self.state.install_review.is_some() {
            self.shortcut_edit = None;
        }
        let header = if matches!(self.page, ShellPage::Plugin(_)) {
            if show_confirmation || self.state.install_review.is_some() {
                div().min_w_0().truncate().child(title.clone())
            } else {
                let index = self.home.index(&self.state, cx);
                self.package().map_or_else(div, |package| {
                    let usage = super::plugin_settings_body::panel_usage(package, &index);
                    self.plugin_settings_header(package, usage, window, cx)
                })
            }
        } else {
            self.breadcrumb(title.clone(), is_manager_list, cx)
        };
        let mut content = div()
            .flex()
            .flex_col()
            .gap(main_style::CARD_GAP)
            .p(main_style::PAGE_PADDING)
            .min_w_0();
        if let Some(message) = self
            .local_error
            .clone()
            .map(Err)
            .or_else(|| self.state.notice.clone())
        {
            let (text, color) = match message {
                Ok(t) => (t, cx.theme().muted_foreground),
                Err(t) => (t, cx.theme().danger),
            };
            content = content.child(
                Label::new(text)
                    .text_size(main_style::AUXILIARY)
                    .text_color(color),
            );
        }
        let script_viewport = !show_confirmation
            && self.state.install_review.is_none()
            && matches!(&self.page, ShellPage::Plugin(id) if id == lesportal_protocol::SCRIPT_PLUGIN);
        if script_viewport {
            content = content.size_full().min_h_0();
        }
        let viewport = if show_confirmation {
            content = content.child(self.activity_header(cx));
            "shell-confirmation".to_owned()
        } else if self.state.install_review.is_some() {
            content = content.child(self.install_review(cx));
            "shell-install-review".to_owned()
        } else {
            let title_scale = if is_manager_list || matches!(self.page, ShellPage::Wheel) {
                self.manager.text_scale
            } else {
                1.
            };
            if !matches!(self.page, ShellPage::Plugin(_)) {
                content = content.child(
                    Label::new(title)
                        .text_size(main_style::PAGE_TITLE * title_scale)
                        .line_height(px(32.) * title_scale)
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD),
                );
            }
            content = content.child(self.shell_page(window, cx));
            self.page.key()
        };
        let content_view = div()
            .id(format!("{viewport}-content"))
            .size_full()
            .min_h_0()
            .flex_1()
            .child(content);
        let scroll = if script_viewport {
            content_view.into_any_element()
        } else if is_manager_list {
            if let Some(id) = self.manager_focus_after_import.take().or(restore_row) {
                self.focus_manager_row(&id, window, cx);
            }
            ScrollContainer::tracked(
                "manager-list-scroll",
                gpui_kit::Axis::Vertical,
                &self.manager_scroll,
                content_view
                    .overflow_y_scroll()
                    .restrict_scroll_to_axis()
                    .track_scroll(self.manager_scroll.read(cx)),
            )
            .with_scrollbar()
            .into_any_element()
        } else {
            ScrollContainer::vertical(content_view)
                .with_scrollbar()
                .into_any_element()
        };
        div()
            .id("lesportal-shell")
            .size_full()
            .flex()
            .overflow_hidden()
            .text_size(main_style::BODY)
            .text_color(cx.theme().foreground)
            .font_family("Microsoft YaHei UI")
            .on_drop(cx.listener(
                |view, paths: &gpui_kit::ExternalPaths, _, cx| match paths.paths() {
                    [path] if view.state.writable && !view.state.activity.closing => {
                        if view.guard_script_leave(
                            super::script_settings::Leave::Import(path.clone()),
                            cx,
                        ) {
                            return;
                        }
                        view.navigate(ShellPage::Manage, cx);
                        view.send(Command::Import(path.clone()), cx);
                    }
                    _ => {
                        view.local_error = Some(zh!("library.singleDrop").into());
                        cx.notify();
                    }
                },
            ))
            .child(self.sidebar(window.viewport_size().width < px(880.), cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .px(main_style::PAGE_PADDING)
                            .py_3()
                            .flex_shrink_0()
                            .border_b_1()
                            .border_color(cx.theme().border)
                            .child(header),
                    )
                    .child(scroll),
            )
    }
}
