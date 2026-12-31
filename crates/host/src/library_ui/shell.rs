mod settings;

use super::*;
use crate::main_style;
use gpui_kit::{Div, Pixels, component::WindowExt, px};
use lesportal_ui::{design, zh};

pub(super) fn sidebar_layout(window: &Window) -> (bool, Pixels) {
    let compact = window.viewport_size().width < px(880.);
    (compact, px(if compact { 64. } else { 216. }))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ShellPage {
    Panel,
    Wheel,
    Settings,
    AppBlacklist,
    Storage,
    Cloud,
    About,
    Ai,
    Catalog,
    Manage,
    Tasks,
    Plugin(String),
}

impl ShellPage {
    fn settings_subpage(&self) -> bool {
        matches!(
            self,
            Self::AppBlacklist | Self::Tasks | Self::Ai | Self::Storage | Self::Cloud | Self::About
        )
    }

    fn key(&self) -> String {
        match self {
            Self::Plugin(id) => format!("shell-plugin-{id}"),
            page => format!("shell-{page:?}"),
        }
    }

    fn title(&self, state: &LibraryState) -> String {
        match self {
            Self::Panel => zh!("library.palette"),
            Self::Wheel => zh!("host.shell.wheel"),
            Self::Settings => zh!("host.shell.preferences"),
            Self::AppBlacklist => zh!("host.blacklist.title"),
            Self::Storage => zh!("storage.title"),
            Self::Cloud => "云同步",
            Self::About => zh!("update.title"),
            Self::Ai => lesportal_ui::zh!("host.ai.title"),
            Self::Catalog => zh!("host.shell.catalog"),
            Self::Manage => zh!("host.shell.manage"),
            Self::Tasks => zh!("task.nav"),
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
    pub(crate) fn caption(&self, window: &Window) -> gpui_kit::SharedString {
        if !self.state.official.onboarding
            && sidebar_layout(window).0
            && !matches!(self.page, ShellPage::Plugin(_))
        {
            format!("{}  ·  {}", self.title, self.page.title(&self.state)).into()
        } else {
            self.title.into()
        }
    }

    // Drafts that can open a leave confirmation still need a live navigation target.
    fn navigation_blocked(&self, page: &ShellPage) -> bool {
        self.saving_form()
            || (*page == ShellPage::Manage
                && self.setting_editor.is_some()
                && self.package().is_some_and(|p| {
                    manager::has_settings(p) && self.settings_blocked_reason(p).is_none()
                }))
    }

    fn leave_notice(&self, cx: &gpui_kit::App) -> Option<&'static str> {
        if self.saving_form() || self.recording_edit.saving() {
            Some(zh!("platform.busy"))
        } else if let Some(message) = self.cloud_leave_notice(cx) {
            Some(message)
        } else if self.ai_draft_dirty(cx)
            || self.search_draft(cx).is_some()
            || self.recording_edit.dirty()
        {
            Some(zh!("plugin.info.saveFirst"))
        } else {
            None
        }
    }

    // Direct jumps and process exit do not always originate from a focused control
    // that can open a discard dialog. Keep the current editor alive in that case.
    pub(super) fn guard_page_leave(&mut self, cx: &mut Context<Self>) -> bool {
        self.show_leave_notice = self.leave_notice(cx).is_some();
        if self.show_leave_notice {
            cx.notify();
        }
        self.show_leave_notice
    }

    pub(super) fn navigate(&mut self, page: ShellPage, cx: &mut Context<Self>) {
        if page != self.page {
            if self.guard_page_leave(cx) || self.navigation_blocked(&page) {
                return;
            }
            if self.guard_script_leave(super::script_settings::Leave::Page(page.clone()), cx) {
                return;
            }
            self.script_editor = None;
            self.cancel_script_leave();
            self.target_edits.reset();
            self.desktop_settings.cancel_recording();
            self.material_strength.editing = None;
            self.app_blacklist = None;
            self.setting_editor = None;
            self.search_editor = None;
            self.recording_edit = Default::default();
            self.clipboard_page = None;
            self.ai_editor = None;
            self.cloud_page = None;
            self.uninstall_delete_data = None;
            self.force_confirmation = None;
            self.upgrade_force_confirmation = None;
            self.task_force_confirmation = None;
            self.task_files.invalidate();
            self.task_feedback = Default::default();
            self.page_edits.leave_page();
            self.forms.leave_page();
            self.local_error = None;
            self.pending_page = None;
            self.platform.clear_confirmations();
            self.detail_sections.remove("ai-diagnostics");
            self.page = page;
            if self.page == ShellPage::Settings && self.state.activity.login_start.is_some() {
                let _ = self.commands.send(Command::Activity(
                    crate::library::ActivityCommand::LoginStart(None),
                ));
            }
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
            if let ShellPage::Plugin(id) = &page
                && self.selected != *id
            {
                self.select(id.clone(), window, cx);
            }
            self.sync_clipboard_page(window, cx);
        }
    }

    pub(super) fn nav_item(
        &self,
        page: ShellPage,
        compact: bool,
        plugin: Option<(bool, bool, String)>,
        cx: &mut Context<Self>,
    ) -> Button {
        let selected =
            page == self.page || page == ShellPage::Settings && self.page.settings_subpage();
        let glyph = match &page {
            ShellPage::Catalog => super::palette::kit_icon(gpui_kit::assets::IconName::Library),
            ShellPage::Manage => super::palette::kit_icon(gpui_kit::assets::IconName::Blocks),
            ShellPage::Panel => lesportal_ui::kit_icon(gpui_kit::assets::IconName::SquareTerminal),
            ShellPage::Wheel => lesportal_ui::kit_icon(gpui_kit::assets::IconName::ChartPie),
            ShellPage::Plugin(id) => super::palette::plugin_icon(id),
            _ => lesportal_ui::kit_icon(gpui_kit::assets::IconName::Settings2),
        };
        let scale = self.manager.text_scale;
        let update = page == ShellPage::Settings && self.platform.has_update();
        let label = if update {
            format!(zh!("update.new"), page.title(&self.state))
        } else {
            page.title(&self.state)
        };
        let (enabled, attention, description) =
            plugin.unwrap_or_else(|| (true, false, label.clone()));
        design::NavigationItem {
            glyph,
            label,
            description,
            selected,
            enabled,
            attention,
            update,
        }
        .button(page.key(), compact, scale, cx)
        .disabled(self.navigation_blocked(&page))
        .on_click(cx.listener(move |v, event, w, cx| {
            if let ShellPage::Plugin(id) = &page
                && !v.state.packages.iter().any(|p| p.manifest.plugin_id == *id)
            {
                v.navigate_from_control(ShellPage::Catalog, modal::origin(event), w, cx);
                return;
            }
            v.navigate_from_control(page.clone(), modal::origin(event), w, cx);
        }))
    }

    fn sidebar(&self, window: &mut Window, cx: &mut Context<Self>) -> (Div, bool) {
        let (compact, width) = sidebar_layout(window);
        let narrow_height = window.viewport_size().height < px(450.) * self.manager.text_scale;
        let fixed = |page, cx: &mut Context<Self>| self.nav_item(page, compact, None, cx);
        let inset = if compact {
            design::LIST_INSET
        } else {
            design::GROUP_GAP
        };
        let top = design::navigation_group()
            .flex_none()
            .child(fixed(ShellPage::Catalog, cx))
            .child(fixed(ShellPage::Manage, cx))
            .child(fixed(ShellPage::Panel, cx))
            .child(fixed(ShellPage::Wheel, cx));
        let bottom = design::navigation_group()
            .flex_none()
            .border_t(design::HAIRLINE.pixels())
            .border_color(cx.theme().border)
            .pt(design::FIELD_GAP)
            .child(fixed(ShellPage::Settings, cx));
        let mut entries = design::navigation_group()
            .id("sidebar-plugin-settings")
            .w_full()
            .when(!narrow_height, |d| d.h_full().min_h_0())
            .when(narrow_height, |d| d.flex_none());
        let mut has_entries = false;
        let mut plugin_label_visible = false;
        for (index, p) in self
            .state
            .packages
            .iter()
            .enumerate()
            .filter(|(_, p)| manager::has_settings(p))
        {
            has_entries = true;
            let m = &p.manifest;
            let status = self.installed_summary(index);
            let description = format!(
                "{} · {} · {}",
                m.name,
                m.plugin_id,
                status.row_text(p.enabled)
            );
            let page = ShellPage::Plugin(m.plugin_id.clone());
            let track_label = !compact && page == self.page;
            let button = self.nav_item(
                page,
                compact,
                Some((p.enabled, status.attention, description)),
                cx,
            );
            if track_label {
                // Both the plugin group and, on short windows, the entire rail
                // can scroll. Measure inside that viewport, after its offset.
                let visible = window.use_keyed_state(
                    format!("visible-plugin-{}", m.plugin_id),
                    cx,
                    |_, _| true,
                );
                plugin_label_visible = *visible.read(cx);
                let selected = div()
                    .w_full()
                    .flex_none()
                    .child(button)
                    .on_children_prepainted(move |rows, window, cx| {
                        let clip = window.content_mask().bounds;
                        let shown = rows
                            .first()
                            .is_some_and(|row| !row.is_empty() && row.is_contained_within(&clip));
                        if shown != *visible.read(cx) {
                            let visible = visible.clone();
                            cx.defer(move |cx| {
                                visible.update(cx, |v, cx| {
                                    *v = shown;
                                    cx.notify();
                                })
                            });
                        }
                    });
                entries = entries.child(selected);
            } else {
                entries = entries.child(button);
            }
        }
        let middle = design::field()
            .min_h_0()
            .when(!narrow_height, |d| d.flex_1())
            .when(narrow_height, |d| d.flex_none())
            .when(has_entries, |d| {
                d.pt(design::FIELD_GAP)
                    .border_t(design::HAIRLINE.pixels())
                    .border_color(cx.theme().border)
                    .when(!compact, |d| {
                        d.child(
                            design::auxiliary(div(), self.manager.text_scale)
                                .flex_none()
                                .px(design::ROW_PADDING_X)
                                .pt(design::COMPACT_INSET)
                                .text_color(cx.theme().muted_foreground)
                                .child(zh!("host.shell.plugins")),
                        )
                    })
                    .child(if narrow_height {
                        // One viewport for the whole sidebar. Nested thumbs would
                        // compete for the same strip at the right edge.
                        entries.into_any_element()
                    } else {
                        div()
                            .flex_1()
                            .min_h_0()
                            .mr(-design::SCROLL_GUTTER)
                            .child(ScrollContainer::vertical(entries).with_subtle_scrollbar())
                            .into_any_element()
                    })
            });
        let column = design::group()
            .id("main-navigation")
            .w_full()
            .p(inset)
            // The short sidebar scrolls as a whole. Otherwise align its
            // fixed controls with the independently scrolling plugin list.
            .pr(if narrow_height {
                design::space::ZERO
            } else {
                design::SCROLL_GUTTER
            })
            .when(!narrow_height, |v| v.h_full())
            .when(narrow_height, |v| {
                v.min_h(px(490.) * self.manager.text_scale)
            })
            .child(top)
            .child(middle)
            .child(bottom);
        let bar = div()
            .w(width)
            .h_full()
            .min_h_0()
            .flex_none()
            .border_r(design::HAIRLINE.pixels())
            .border_color(cx.theme().border);
        let sidebar = if narrow_height {
            bar.child(
                ScrollContainer::vertical(div().id("short-sidebar").size_full().child(column))
                    .with_subtle_scrollbar(),
            )
        } else {
            bar.child(column)
        };
        (sidebar, plugin_label_visible)
    }

    pub(super) fn settings_link(&self, page: ShellPage, cx: &mut Context<Self>) -> Button {
        main_style::button(page.key())
            .outline()
            .label(page.title(&self.state))
            .on_click(cx.listener(move |v, _, _, cx| v.navigate(page.clone(), cx)))
    }

    fn plugin_blocked(&self) -> bool {
        self.package().is_some_and(|p| {
            let id = &p.manifest.plugin_id;
            self.uninstall_delete_data.is_some()
                || p.pending_uninstall.is_some()
                || self.state.pending_uninstalls.contains_key(id)
                || self.state.pending_disables.contains(id)
                || self.state.upgrade_pending(id)
        })
    }

    fn plugin_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        self.sync_search_editor(window, cx);
        let script =
            matches!(&self.page,ShellPage::Plugin(id) if id==lesportal_protocol::SCRIPT_PLUGIN);
        let Some(p) = self.package() else {
            return if script && self.has_script_draft(cx) {
                self.script_settings_page(window, cx)
            } else {
                div().child(Label::new(zh!("host.shell.unavailable")))
            };
        };
        let operation = self.plugin_operation(p, cx);
        if self.plugin_blocked() && !self.has_script_draft(cx) {
            return div().w_full().children(operation);
        }
        if script {
            let editor = self.script_settings_page(window, cx);
            return design::field()
                .flex_1()
                .min_h_0()
                .when_some(operation, |d, op| {
                    d.child(
                        ScrollContainer::vertical(
                            div()
                                .id("script-operation")
                                .w_full()
                                .max_h(px(160.))
                                .child(op),
                        )
                        .with_scrollbar(),
                    )
                })
                .child(editor);
        }
        design::card_stack()
            .w_full()
            .children(operation)
            .children(self.translation_sources_card(p, cx))
            .children(self.translation_reading_card(p, cx))
            .when(p.supports_clipboard_settings(), |stack| {
                stack.child(self.clipboard_settings_page(p, cx))
            })
            .when(p.supports_recording_settings(), |stack| {
                // The plugin overview can render this same editor over the page.
                let show_save_feedback = !window.has_active_dialog(cx);
                stack.child(self.surfaces.card(cx).child(self.recording_settings(
                    p,
                    &overview_motion::OverviewFrame::FULL,
                    show_save_feedback,
                    cx,
                )))
            })
            .children(self.plugin_settings_body(p, cx))
    }

    fn shell_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        match &self.page {
            ShellPage::Catalog => self.action_catalog(window, cx),
            ShellPage::Manage => self.plugin_manager(window, cx),
            ShellPage::Panel => {
                let width = window.viewport_size().width
                    - sidebar_layout(window).1
                    - main_style::PAGE_PADDING * 2.;
                self.panel_settings_view(width, cx)
            }
            ShellPage::Wheel => self.wheel_preview(window, cx),
            ShellPage::Settings => self.platform_settings(window, cx),
            ShellPage::AppBlacklist => self.blacklist_page(window, cx),
            ShellPage::Storage => self.profile_card(cx),
            ShellPage::Cloud => self.cloud_settings(window, cx),
            ShellPage::About => self.about_page(cx),
            ShellPage::Ai => self.ai_settings(window, cx),
            ShellPage::Tasks => self.task_center(window, cx),
            ShellPage::Plugin(_) => self.plugin_page(window, cx),
        }
    }
}

impl Render for LibraryWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.surfaces = crate::main_style::Surfaces::for_window(window, cx);
        if self.page != self.rendered_page {
            ScrollContainer::cancel(window, cx);
            self.rendered_page = self.page.clone();
        }
        let confirmation = self.state.activity.closing
            || self.exit_requested
            || self
                .state
                .activity
                .prompt
                .as_ref()
                .is_some_and(|p| !p.is_panel());
        if confirmation {
            self.target_edits.reset();
            self.desktop_settings.cancel_recording();
        }
        let setup = self.state.official.onboarding && self.state.writable;
        let navigation = (!setup).then(|| self.sidebar(window, cx));
        let header = if !confirmation && !setup && matches!(self.page, ShellPage::Plugin(_)) {
            let panel = self.home.index(&self.state, cx);
            self.package_index().map(|index| {
                let package = &self.state.packages[index];
                let usage = super::plugin_settings_body::panel_usage(package, &panel);
                let label_visible = navigation.as_ref().is_some_and(|(_, visible)| *visible);
                self.plugin_settings_header(index, usage, !label_visible, cx)
            })
        } else {
            None
        };

        let catalog = !confirmation && !setup && self.page == ShellPage::Catalog;
        let script = matches!(&self.page,ShellPage::Plugin(id) if id==lesportal_protocol::SCRIPT_PLUGIN)
            && (!self.plugin_blocked() || self.has_script_draft(cx));
        let fixed = !confirmation
            && !setup
            && (catalog || matches!(self.page, ShellPage::Wheel | ShellPage::Manage) || script);
        let mut content = if catalog {
            design::field().gap_0()
        } else {
            design::card_stack()
                .p(main_style::PAGE_PADDING)
                .when(!fixed, |v| v.pr(design::COMPACT_INSET))
        }
        .w_full()
        .when(fixed, |v| v.size_full().min_h_0());
        if catalog && self.state.revision > 0 {
            content = content.children(self.platform_notice(cx));
        }
        if !confirmation && !setup && self.page.settings_subpage() {
            content = content.child(
                div().flex().child(
                    main_style::back_button("back-to-platform", zh!("host.shell.backToSettings"))
                        .disabled(self.navigation_blocked(&ShellPage::Settings))
                        .on_click(cx.listener(|v, event, w, cx| {
                            v.navigate_from_control(
                                ShellPage::Settings,
                                modal::origin(event),
                                w,
                                cx,
                            );
                        })),
                ),
            );
        }
        if self.show_leave_notice {
            if let Some(message) = self.leave_notice(cx) {
                content = content.child(design::feedback_row(
                    design::FeedbackTone::Information,
                    message,
                    self.manager.text_scale,
                    cx,
                ));
            } else {
                self.show_leave_notice = false;
            }
        }
        if let Some(text) = self.local_error.clone() {
            let message = design::error(text, self.manager.text_scale, cx);
            content = content.child(
                div()
                    .flex_none()
                    .when(catalog, |v| {
                        v.px(main_style::PAGE_PADDING).py(design::ROW_PADDING_Y)
                    })
                    .child(message),
            );
        }
        let viewport = if confirmation {
            content = content.child(self.activity_header(cx));
            "shell-confirmation".to_owned()
        } else if setup && self.page == ShellPage::Cloud {
            content =
                content
                    .child(design::actions().child(
                        main_style::back_button("cloud-back-setup", "返回首次设置").on_click(
                            cx.listener(|v, _, _, cx| v.navigate(ShellPage::Catalog, cx)),
                        ),
                    ))
                    .child(self.cloud_settings(window, cx));
            "official-cloud".to_owned()
        } else if setup {
            content = content.child(self.official_setup(cx));
            "official-setup".to_owned()
        } else {
            content = content.child(self.shell_page(window, cx));
            if self.page == ShellPage::Ai && self.ai_editor.is_some() {
                "shell-ai-connection-editor".to_owned()
            } else {
                self.page.key()
            }
        };
        let body = div()
            .id(format!("{viewport}-content"))
            .size_full()
            .min_h_0()
            .min_w_0()
            .flex_1()
            .child(content);
        let scroll = if fixed {
            body.into_any_element()
        } else {
            ScrollContainer::vertical(body)
                .with_scrollbar()
                .into_any_element()
        };
        div()
            .id("lesportal-shell")
            .size_full()
            .flex()
            .overflow_hidden()
            .map(|root| design::shell_text(root, cx))
            .on_drop(cx.listener(
                |view, paths: &gpui_kit::ExternalPaths, _, cx| match paths.paths() {
                    _ if view.state.official.onboarding && view.state.writable => {
                        view.local_error = Some(zh!("official.finishFirst").into());
                        cx.notify();
                    }
                    [_] if view.guard_page_leave(cx) => {}
                    [_] if view.setting_editor.is_some() => {
                        view.local_error = Some(zh!("plugin.info.saveFirst").into());
                        cx.notify();
                    }
                    [_] if view.pending.is_some()
                        || view.page_edits.changing_plugins()
                        || view.picking
                        || view.uninstall_delete_data.is_some() =>
                    {
                        view.local_error = Some(zh!("library.importBusy").into());
                        cx.notify();
                    }
                    [path] if view.state.writable && !view.state.activity.closing => {
                        crate::platform_log::import_event(0, "drop_received");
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
            .when_some(navigation, |root, (sidebar, _)| root.child(sidebar))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .when_some(header, |pane, header| {
                        pane.child(
                            div()
                                .px(main_style::PAGE_PADDING)
                                .py(design::GROUP_GAP)
                                .flex_shrink_0()
                                .border_b(design::HAIRLINE.pixels())
                                .border_color(cx.theme().border)
                                .child(header),
                        )
                    })
                    .child(scroll)
                    .when(
                        setup && !confirmation && self.page != ShellPage::Cloud,
                        |pane| pane.child(self.setup_footer(cx)),
                    ),
            )
    }
}
