use super::*;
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
    Tasks,
    Keys,
    Plugin(String),
}

pub(super) fn section(cx: &gpui_kit::App) -> Div {
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .gap_3()
        .p_4()
        .rounded_lg()
        .bg(cx.theme().group_box)
        .border_1()
        .border_color(cx.theme().border)
}

impl ShellPage {
    fn key(&self) -> String {
        match self {
            Self::Plugin(id) => format!("shell-plugin-{id}"),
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
            Self::Plugin(id) => {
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
    pub(super) fn navigate(&mut self, page: ShellPage, cx: &mut Context<Self>) {
        if page != self.page {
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

    fn nav_item(
        &self,
        page: ShellPage,
        icon: &'static str,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Button {
        let selected = page == self.page
            || page == ShellPage::Settings
                && matches!(self.page, ShellPage::Tasks | ShellPage::Keys | ShellPage::Ai);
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
        Button::new(page.key())
            .ghost()
            .w_full()
            .h(px(36.))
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
                    if &v.selected != id {
                        v.select(id.clone(), window, cx);
                    }
                }
                v.navigate(page.clone(), cx);
            }))
    }

    fn sidebar(&self, compact: bool, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let group = |title: String| {
            div().flex().flex_col().gap_1().when(!compact, |v| {
                v.child(
                    Label::new(title)
                        .text_size(lesportal_ui::SECONDARY_TEXT_SIZE)
                        .text_color(muted),
                )
            })
        };
        let triggers = group(zh!("host.shell.triggers").into())
            .child(self.nav_item(ShellPage::Panel, "icons/square-terminal.svg", compact, cx))
            .child(self.nav_item(ShellPage::Wheel, "icons/aperture.svg", compact, cx));
        let settings = group(zh!("host.shell.settings").into())
            .child(self.nav_item(ShellPage::Settings, "icons/settings-2.svg", compact, cx))
            .child(self.nav_item(ShellPage::Manage, "icons/blocks.svg", compact, cx));
        let mut plugins = group(format!(
            zh!("host.shell.pluginCount"),
            self.state.packages.len()
        ));
        for package in &self.state.packages {
            plugins = plugins.child(self.nav_item(
                ShellPage::Plugin(package.manifest.plugin_id.clone()),
                "icons/package.svg",
                compact,
                cx,
            ));
        }
        if !compact && self.state.packages.is_empty() {
            plugins = plugins.child(
                div().px_2().child(
                    Label::new(zh!("host.shell.noPlugins"))
                        .text_size(lesportal_ui::SECONDARY_TEXT_SIZE)
                        .text_color(cx.theme().muted_foreground),
                ),
            );
        }
        div()
            .w(px(if compact { 58. } else { 216. }))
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
                    .child(Icon::default().path("icons/panels-top-left.svg").size_5())
                    .when(!compact, |v| v.child(Label::new("LesPortal").text_lg())),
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
        Button::new(page.key())
            .outline()
            .label(page.title(&self.state))
            .on_click(cx.listener(move |v, _, _, cx| v.navigate(page.clone(), cx)))
    }

    fn platform_settings(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(section(cx).child(self.presentation_settings(window, cx)))
            .child(section(cx).child(self.close_settings_view(cx)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(self.settings_link(ShellPage::Keys, cx))
                    .child(self.settings_link(ShellPage::Ai, cx))
                    .child(self.settings_link(ShellPage::Tasks, cx))
                    .child(
                        Button::new("shell-exit")
                            .ghost()
                            .label(zh!("task.quit"))
                            .on_click(cx.listener(|v, _, _, cx| v.request_exit(cx))),
                    ),
            )
    }

    fn plugin_settings_page(&self, cx: &mut Context<Self>) -> Div {
        let Some(package) = self.package() else {
            return div();
        };
        let manifest = &package.manifest;
        let mut card = section(cx)
            .child(
                Label::new(format!(
                    "{} · v{}",
                    manifest.publisher.name, manifest.version
                ))
                .text_size(lesportal_ui::SECONDARY_TEXT_SIZE),
            )
            .child(Label::new(self.package_status(package)))
            .child(
                Label::new(manifest.plugin_id.clone())
                    .text_size(lesportal_ui::SECONDARY_TEXT_SIZE)
                    .text_color(cx.theme().muted_foreground),
            );
        if let Some(reason) = self.state.issues.get(&manifest.plugin_id) {
            card = card.child(Label::new(reason.clone()).text_color(cx.theme().danger));
        }
        if let Some(line) = self.runtime_status_line(package) {
            card = card.child(line);
        }
        let mut body = div().flex().flex_col().gap_3().child(card);
        if manifest.plugin_id == AI_PROVIDER {
            body = body.child(self.settings_link(ShellPage::Ai, cx));
        }
        let can_edit_settings = self.state.writable
            && package.pending_uninstall.is_none()
            && !self
                .state
                .pending_uninstalls
                .contains_key(&manifest.plugin_id)
            && !self.state.pending_disables.contains(&manifest.plugin_id)
            && !self
                .state
                .upgrades
                .get(&manifest.plugin_id)
                .is_some_and(|p| p.phase.blocks());
        if can_edit_settings
            && (!manifest.settings.is_empty() || !package.unavailable_settings.is_empty())
        {
            body = body.child(section(cx).child(self.governance_fields(package, cx)));
        }
        body.child(
            Button::new("shell-manage-plugin")
                .outline()
                .label(zh!("host.shell.manageThis"))
                .on_click(cx.listener(|v, _, _, cx| {
                    v.package_filter = "all";
                    v.navigate(ShellPage::Manage, cx);
                })),
        )
    }

    fn shell_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        match &self.page {
            ShellPage::Panel => div()
                .flex()
                .flex_col()
                .gap_4()
                .child(self.panel_home_view(window, cx))
                .child(self.panel_settings_view(cx)),
            ShellPage::Wheel => div()
                .flex()
                .flex_col()
                .gap_4()
                .child(self.wheel_preview(cx))
                .child(section(cx).child(self.wheel_settings_view(cx))),
            ShellPage::Settings => self.platform_settings(window, cx),
            ShellPage::Ai => self.ai_settings(cx),
            ShellPage::Keys => self.shortcut_settings_view(cx),
            ShellPage::Tasks => self.task_center(cx),
            ShellPage::Manage => self.manager_view(cx),
            ShellPage::Plugin(_) => self.plugin_settings_page(cx),
        }
    }
}

impl Render for LibraryWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.page != self.rendered_page {
            ScrollContainer::cancel(window, cx);
            self.rendered_page = self.page.clone();
        }
        let title = self.page.title(&self.state);
        let mut header = div()
            .flex()
            .items_center()
            .gap_2()
            .child(Icon::default().path("icons/panel-left.svg").size_4())
            .child(
                Label::new(self.page.group())
                    .text_size(lesportal_ui::SECONDARY_TEXT_SIZE)
                    .text_color(cx.theme().muted_foreground),
            );
        if matches!(self.page, ShellPage::Tasks | ShellPage::Keys | ShellPage::Ai) {
            header = header.child(self.settings_link(ShellPage::Settings, cx));
        }
        let header = header
            .child(
                Label::new("/")
                    .text_size(lesportal_ui::SECONDARY_TEXT_SIZE)
                    .text_color(cx.theme().muted_foreground),
            )
            .child(Label::new(title.clone()).text_size(lesportal_ui::SECONDARY_TEXT_SIZE));
        let mut content = div()
            .flex()
            .flex_col()
            .gap_4()
            .p_6()
            .min_w_0()
            .when(window.viewport_size().width < px(540.), |v| {
                v.p_3().pr(SCROLLBAR_GUTTER)
            });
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
                    .text_size(lesportal_ui::SECONDARY_TEXT_SIZE)
                    .text_color(color),
            );
        }
        let prompt = self
            .state
            .activity
            .prompt
            .as_ref()
            .filter(|p| !p.is_panel());
        let viewport = if self.state.activity.closing || self.exit_requested || prompt.is_some() {
            content = content.child(self.activity_header(cx));
            "shell-confirmation".to_owned()
        } else if self.state.install_review.is_some() {
            content = content.child(self.install_review(cx));
            "shell-install-review".to_owned()
        } else {
            content = content
                .child(Label::new(title).text_2xl())
                .child(self.shell_page(window, cx));
            self.page.key()
        };
        div()
            .id("lesportal-shell")
            .size_full()
            .flex()
            .overflow_hidden()
            .text_color(cx.theme().foreground)
            .font_family("Microsoft YaHei UI")
            .on_drop(cx.listener(
                |view, paths: &gpui_kit::ExternalPaths, _, cx| match paths.paths() {
                    [path] if view.state.writable && !view.state.activity.closing => {
                        view.navigate(ShellPage::Manage, cx);
                        view.send(Command::Import(path.clone()), cx);
                    }
                    _ => {
                        view.local_error = Some(zh!("library.singleDrop").into());
                        cx.notify();
                    }
                },
            ))
            .child(self.sidebar(window.viewport_size().width < px(720.), cx))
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
                            .px_6()
                            .py_3()
                            .flex_shrink_0()
                            .border_b_1()
                            .border_color(cx.theme().border)
                            .child(header),
                    )
                    .child(
                        ScrollContainer::vertical(
                            div()
                                .id(format!("{viewport}-content"))
                                .size_full()
                                .min_h_0()
                                .flex_1()
                                .child(content),
                        )
                        .with_scrollbar(),
                    ),
            )
    }
}
