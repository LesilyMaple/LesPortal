mod action_catalog;
mod activity;
mod ai_settings;
mod app_blacklist;
mod app_picker;
mod clipboard_settings;
mod cloud_page;
mod config_shortcuts;
mod desktop_settings;
mod detail;
pub(crate) mod feedback;
mod form_feedback;
mod governance;
mod icon_favorites;
mod key_hint;
mod manager;
mod modal;
mod official;
mod overview_motion;
mod page_edits;
mod palette;
pub(crate) use palette::icons;
mod panel_home;
mod platform;
mod plugin_actions;
mod plugin_settings_body;
mod plugin_settings_header;
mod recording_settings;
mod script_settings;
mod shell;
mod shortcut_recording;
mod smart_search;
mod task_files;
mod topmost_hint;
pub(crate) use topmost_hint::{
    PanelFailure, report_blocked_chord, report_launch_failure, resume_hints, retire_hint,
    show_topmost_hint, submission_failure,
};
mod wheel_board;
mod wheel_preview;
mod wheel_scene_form;

use shell::ShellPage;
mod runtime;
mod slot_editor;
mod upgrade;

use std::sync::Arc;

use gpui_kit::component::{
    ActiveTheme, Selectable,
    button::{Button, ButtonVariants},
    input::InputState,
    label::Label,
};
use gpui_kit::{Context, Entity, PathPromptOptions, Window, div, prelude::*};
use lesportal_ui::{ScrollContainer, design, design::Disableable};
use serde_json::Value;

use crate::catalog::InstalledPackage;
use crate::library::{
    Command, CommandSender, Connection, ForceCleanup, ForceUninstallTarget, LibraryState,
    UpgradeForceTarget, UpgradePhase,
};
use crate::session::{ExecutionState, ForceStopState, SessionPhase};

pub(crate) struct LibraryWindow {
    title: &'static str,
    surfaces: crate::main_style::Surfaces,
    palette: Option<(
        gpui_kit::AnyWindowHandle,
        gpui_kit::WeakEntity<palette::Palette>,
    )>,
    slot_editor: Option<gpui_kit::WeakEntity<slot_editor::SlotEditor>>,
    desktop_settings: desktop_settings::DesktopSettings,
    app_blacklist: Option<app_blacklist::BlacklistPage>,
    material_strength: feedback::MaterialStrengthControls,
    feedback_through: u64,
    opening_feedback: bool,
    announced: std::collections::VecDeque<String>,
    pending_announcements: std::collections::HashSet<String>,
    hint_summary: Option<topmost_hint::Summary>,
    feedback_loading:
        std::collections::HashSet<(String, crate::catalog::activity::FeedbackChannel)>,
    feedback_retried:
        std::collections::HashSet<(String, crate::catalog::activity::FeedbackChannel)>,
    setting_editor: Option<governance::SettingEditor>,
    search_editor: Option<smart_search::Editor>,
    recording_edit: recording_settings::RecordingEdit,
    clipboard_page: Option<clipboard_settings::Page>,
    ai_editor: Option<ai_settings::AiEditor>,
    cloud_page: Option<cloud_page::Editor>,
    ai_models_page: Option<(String, usize)>,
    prompt_presentation: Option<(String, crate::desktop::PromptPresentation)>,
    prompt_origin: Option<(String, Arc<crate::desktop::interaction::Origin>)>,
    prompt_handoff: Option<Arc<crate::desktop::foreground::Source>>,
    manager: manager::ManagerList,
    official: official::OfficialPage,
    platform: platform::Platform,
    manager_scroll: Entity<gpui_kit::ScrollHandle>,
    manager_back: gpui_kit::FocusHandle,
    catalog: action_catalog::ActionCatalog,
    detail_sections: std::collections::HashSet<&'static str>,
    desktop: Option<std::rc::Rc<crate::desktop::Desktop>>,
    target_edits: plugin_actions::TargetEdits,
    icon_favorites: icon_favorites::IconFavorites,
    page: ShellPage,
    script_editor: Option<script_settings::Mount>,
    script_leave: Option<script_settings::Leave>,
    show_leave_notice: bool,
    rendered_page: ShellPage,
    home: panel_home::PanelHome,
    wheel_overview: wheel_preview::Overview,
    scene_form: Option<gpui_kit::WeakEntity<wheel_scene_form::SceneForm>>,
    preview_scope: String,
    preview_slot: u8,
    exit_requested: bool,
    exit_force_confirmation: Option<crate::library::ExitTarget>,
    exit_history_confirmation: Option<crate::library::ExitHistoryErrors>,
    task_files: task_files::TaskFiles,
    task_feedback: feedback::TaskFeedback,
    forms: form_feedback::FormFeedback,
    key_errors: Vec<String>,
    key_retry: Option<gpui_kit::Task<()>>,
    state: Arc<LibraryState>,
    commands: CommandSender,
    selected: String,
    action: String,
    draft_contract: Option<String>,
    input: Entity<InputState>,
    page_edits: page_edits::PageEdits,
    pending: Option<u64>,
    import_request: Option<u64>,
    pending_page: Option<ShellPage>,
    uninstall_delete_data: Option<bool>,
    force_confirmation: Option<Arc<ForceUninstallTarget>>,
    upgrade_force_confirmation: Option<Arc<UpgradeForceTarget>>,
    task_force_confirmation: Option<crate::library::TaskForceTarget>,
    expanded_parameters: Option<String>,
    config_page: usize,
    picking: bool,
    local_error: Option<String>,
}

impl LibraryWindow {
    pub fn new(
        connection: Connection,
        title: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (tray_tx, tray_rx) = async_channel::unbounded();
        let (open_tx, open_rx) = async_channel::bounded(1);
        let (wheel_tx, wheel_rx) = async_channel::unbounded();
        topmost_hint::install(cx);
        let desktop_settings = desktop_settings::DesktopSettings::new(window, cx);
        let desktop = crate::desktop::Desktop::install(
            window,
            connection.commands.clone(),
            tray_tx,
            open_tx,
            wheel_tx,
            connection.platform_dir,
        )
        .map(std::rc::Rc::new);
        let desktop_error = desktop
            .is_none()
            .then(|| lesportal_ui::zh!("host.wheel.desktopUnavailable").to_owned());
        if let Some(installed) = &desktop {
            Self::watch_foreground(installed, cx);
            // The wheel stays available from the tray even while this window is hidden.
            cx.observe_global::<gpui_kit::component::Theme>(|view, cx| {
                if let Some(desktop) = &view.desktop {
                    desktop.update_theme(&view.state, cx.theme());
                }
            })
            .detach();
            cx.spawn_in(window, async move |view, cx| {
                while let Ok(notice) = wheel_rx.recv().await {
                    if view.update(cx, |v, _| v.wheel_failure(notice)).is_err() {
                        break;
                    }
                }
            })
            .detach();
            let panel_commands = connection.commands.clone();
            cx.spawn_in(window, async move |view, cx| {
                while let Ok(request) = open_rx.recv().await {
                    let activation = request.activation();
                    let Ok(Ok(closing)) =
                        cx.update(|_, app| view.read_with(app, |v, _| v.state.activity.closing))
                    else {
                        break;
                    };
                    if closing || !activation.is_latest() || !activation.allowed_by_blacklist() {
                        activation.cancel();
                        continue;
                    }
                    // Resolve one external selection before the panel takes focus.
                    let Some(context) = request.resolve(panel_commands.clone()).await else {
                        activation.cancel();
                        continue;
                    };
                    if !activation.allowed_by_blacklist() {
                        activation.cancel();
                        continue;
                    }
                    if !matches!(
                        cx.update(|window, app| view.update(app, |v, cx| {
                            v.present_palette(
                                context,
                                palette::PaletteStart::Normal,
                                activation,
                                window,
                                cx,
                            )
                        })),
                        Ok(Ok(()))
                    ) {
                        break;
                    }
                }
            })
            .detach();
            cx.spawn_in(window, async move |view, cx| {
                while let Ok(command) = tray_rx.recv().await {
                    if view
                        .update(cx, |v, cx| match command {
                            crate::desktop::TrayCommand::Quit => v.request_exit(cx),
                            crate::desktop::TrayCommand::Manage => {
                                v.navigate(ShellPage::Catalog, cx)
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        let view = cx.weak_entity();
        let tray = desktop.clone();
        window.on_window_should_close(cx, move |_, cx| {
            if !tray.as_ref().is_some_and(|tray| tray.apply_close_policy()) {
                let _ = view.update(cx, |v, cx| v.request_exit(cx));
            }
            false
        });
        let input = cx.new(|cx| InputState::new(window, cx));
        let updates = connection.updates;
        cx.spawn_in(window, async move |view, cx| {
            while let Ok(state) = updates.recv().await {
                // 首次状态可能先于首次绘制到达。使用创建视图时绑定的窗口，
                // 无需等待 GPUI 建立实体到最近绘制窗口的映射。
                let updated = cx.update(|window, app| {
                    view.update(app, |view, cx| {
                        if state.revision <= view.state.revision {
                            return;
                        }
                        let imported = state.imported != view.state.imported;
                        let acknowledged = view.import_request.filter(|id| *id == state.page_ack);
                        if let Some(id) = acknowledged {
                            view.import_request = None;
                            crate::platform_log::import_event(id, "ui_received");
                        }
                        let open_scripts = state.activity.script_settings_request
                            != view.state.activity.script_settings_request;
                        view.notify_paste_failures(&state);
                        let background_page = state.sessions.iter().find_map(|(id, session)| {
                            let request = session.background_settings_request.as_ref()?;
                            let previous = view
                                .state
                                .sessions
                                .get(id)
                                .and_then(|s| s.background_settings_request.as_ref());
                            (previous != Some(request)
                                && !state.activity.closing
                                && state
                                    .packages
                                    .iter()
                                    .any(|p| p.enabled && p.manifest.plugin_id == *id))
                            .then(|| id.clone())
                        });
                        let selected_package = view.package().zip(
                            state
                                .packages
                                .iter()
                                .find(|p| p.manifest.plugin_id == view.selected),
                        );
                        let replaced = selected_package.is_some_and(|(old, new)| {
                            old.content_hash != new.content_hash || old.source != new.source
                        });
                        // The advanced editor outlives the visible row. Drop a deleted
                        // saved value, but leave an independently edited JSON draft alone.
                        let reset_saved_input = selected_package.is_some_and(|(old, new)| {
                            !Arc::ptr_eq(&old.named_configs, &new.named_configs)
                                && !new.configs.contains_key(&view.action)
                                && !new.unavailable_configs.contains_key(&view.action)
                                && old.configs.get(&view.action).is_some_and(|saved| {
                                    serde_json::from_str::<Value>(&view.input.read(cx).value())
                                        .as_ref()
                                        .ok()
                                        == Some(saved)
                                })
                        });
                        // 窗口可能直接收到下一代的 Ready，跳过停用与启动快照。
                        let ready_generation = |library: &LibraryState| {
                            library
                                .sessions
                                .get(&view.selected)
                                .filter(|s| matches!(s.phase, SessionPhase::Ready { .. }))
                                .map(|s| s.generation)
                        };
                        let activated = ready_generation(&state).is_some_and(|generation| {
                            ready_generation(&view.state) != Some(generation)
                        });
                        if view.force_confirmation.as_deref().is_some_and(|shown| {
                            state.force_uninstall_target(&view.selected).as_ref() != Some(shown)
                        }) {
                            view.force_confirmation = None;
                        }
                        if view
                            .upgrade_force_confirmation
                            .as_deref()
                            .is_some_and(|shown| {
                                state.upgrade_force_target(&view.selected).as_ref() != Some(shown)
                            })
                        {
                            view.upgrade_force_confirmation = None;
                        }
                        if state.activity.exit_ready {
                            if crate::desktop::system_ending() {
                                view.cancel_platform_restart();
                            }
                            view.exit_requested = false;
                            cx.quit();
                            return;
                        }
                        if !state.activity.exit_history_decision
                            || view.exit_history_confirmation.as_ref()
                                != Some(&state.activity.exit_history_errors)
                        {
                            view.exit_history_confirmation = None;
                        }
                        if view
                            .exit_force_confirmation
                            .as_ref()
                            .is_some_and(|shown| !state.activity.exit_targets.contains(shown))
                        {
                            view.exit_force_confirmation = None;
                        }
                        let show_risk = state.activity.prompt.as_ref().map(|p| &p.token)
                            != view.state.activity.prompt.as_ref().map(|p| &p.token)
                            && state
                                .activity
                                .prompt
                                .as_ref()
                                .is_some_and(|p| !p.is_panel());
                        let show_exit =
                            state.activity.choosing_exit && !view.state.activity.choosing_exit;
                        let waiting_for_stop =
                            !view.state.activity.exit_delayed && state.activity.exit_delayed;
                        view.sync_interaction_prompt(&state, show_risk, window);
                        if show_risk || show_exit || waiting_for_stop {
                            if let Some(d) = &view.desktop {
                                d.reveal();
                            }
                            window.activate_window();
                        }
                        view.sync_desktop(&state, cx);
                        if let Some(id) = acknowledged {
                            crate::platform_log::import_event(id, "desktop_synced");
                        }
                        if replaced {
                            view.uninstall_delete_data = None;
                            view.target_edits.reset();
                            if matches!(view.page, ShellPage::Plugin(_)) {
                                // A replacement can keep the same route and provider names.
                                view.page_edits.leave_page();
                            }
                        }
                        let finished_setup =
                            view.state.official.onboarding && !state.official.onboarding;
                        view.target_edits.settle(state.catalog_ack);
                        view.icon_favorites.settle(
                            &state,
                            !Arc::ptr_eq(&state.icon_history, &view.state.icon_history),
                            cx,
                        );
                        if view.state.activity.filter != state.activity.filter
                            || view.state.activity.failed_feedback_page
                                != state.activity.failed_feedback_page
                        {
                            view.task_files.invalidate();
                            view.task_feedback = Default::default();
                        }
                        view.wheel_overview.sync_preview(&view.state, &state);
                        view.manager.sync_packages(&view.state, &state);
                        view.state = state;
                        if finished_setup {
                            view.official = Default::default();
                            view.navigate(ShellPage::Catalog, cx);
                        }
                        if open_scripts {
                            view.reveal_requested_script_settings(window, cx);
                        }
                        if let Some(id) = background_page {
                            view.open_manager_target(
                                &id,
                                Some(detail::InfoTab::Runtime),
                                window,
                                cx,
                            );
                            if let Some(desktop) = &view.desktop {
                                desktop.reveal();
                            }
                            window.activate_window();
                        }
                        if let ShellPage::Plugin(id) = &view.page
                            && !view
                                .state
                                .packages
                                .iter()
                                .any(|p| &p.manifest.plugin_id == id && manager::has_settings(p))
                            && !view.has_script_draft(cx)
                        {
                            view.manage_plugin(&id.clone(), window, cx);
                        }
                        view.sync_scene_selection(window, cx);
                        view.sync_palette(cx);
                        view.sync_slot_editor(window, cx);
                        view.present_results(window, cx);
                        let form_handled = view.settle_form(false);
                        view.settle_setting();
                        view.settle_search_editor();
                        view.settle_recording_edit(replaced);
                        view.sync_clipboard_page(window, cx);
                        view.settle_ai_editor();
                        if view.task_force_confirmation.as_ref()
                            != view.state.task_force_target(&view.selected).as_ref()
                        {
                            view.task_force_confirmation = None;
                        }
                        view.settle_task_files(false);
                        if view.pending == Some(view.state.page_ack) {
                            view.pending = None;
                            let origin = view.pending_page.take();
                            let current = origin.as_ref() == Some(&view.page);
                            if !form_handled
                                && let crate::library::PageFeedback::Error(text) =
                                    &view.state.page_feedback
                            {
                                if current {
                                    view.local_error = Some(text.clone());
                                } else if !view.state.activity.closing {
                                    topmost_hint::attention(
                                        topmost_hint::HintKey::Page(origin),
                                        lesportal_ui::zh!("hint.pageFailed"),
                                        None,
                                    );
                                }
                            }
                        }
                        if imported
                            && let Some((_, id)) = &view.state.imported
                            && view
                                .state
                                .packages
                                .iter()
                                .any(|p| &p.manifest.plugin_id == id)
                        {
                            let id = id.clone();
                            view.manage_plugin(&id, window, cx);
                        } else if view.package().is_none() && !view.has_script_draft(cx) {
                            let next = view
                                .state
                                .packages
                                .first()
                                .map(|p| p.manifest.plugin_id.clone())
                                .unwrap_or_default();
                            if next != view.selected {
                                view.select(next, window, cx);
                            }
                        } else if activated || replaced || reset_saved_input {
                            let action = view
                                .package()
                                .and_then(|package| {
                                    let actions = &package.manifest.actions;
                                    actions
                                        .iter()
                                        .find(|a| a.action_id == view.action)
                                        .or_else(|| actions.first())
                                        .map(|a| a.action_id.clone())
                                })
                                .unwrap_or_default();
                            view.select_action(action, window, cx);
                        }
                        view.settle_page_edits();
                        if let Some(id) = acknowledged {
                            crate::platform_log::import_event(id, "ui_state_applied");
                        }
                        cx.notify();
                    })
                });
                if !matches!(updated, Ok(Ok(()))) {
                    break;
                }
            }
            // 初始化失败也会关闭状态流，先前排队的退出请求此时无需再等待服务。
            let _ = view.update(cx, |v, cx| {
                v.palette_service_ended(cx);
                v.icon_favorites.service_ended(&v.state.icon_history, cx);
                let edits_ended = v.end_page_edits();
                let file_ended = v.settle_task_files(true);
                let form_ended = v.settle_form(true);
                if form_ended {
                    v.settle_setting();
                    v.settle_search_editor();
                    v.settle_ai_editor();
                }
                if v.target_edits.service_ended() || edits_ended || file_ended || form_ended {
                    cx.notify();
                }
                if v.exit_requested {
                    v.cancel_platform_restart();
                    cx.quit();
                }
            });
        })
        .detach();
        Self {
            title,
            palette: None,
            slot_editor: None,
            desktop_settings,
            app_blacklist: None,
            material_strength: feedback::MaterialStrengthControls::new(window, cx),
            feedback_through: 0,
            opening_feedback: false,
            announced: Default::default(),
            pending_announcements: Default::default(),
            hint_summary: None,
            feedback_retried: Default::default(),
            feedback_loading: Default::default(),
            desktop,
            target_edits: Default::default(),
            icon_favorites: Default::default(),
            page: ShellPage::Catalog,
            script_editor: None,
            script_leave: None,
            show_leave_notice: false,
            rendered_page: ShellPage::Catalog,
            home: panel_home::PanelHome::default(),
            wheel_overview: wheel_preview::Overview::new(window, cx),
            scene_form: None,
            preview_scope: String::new(),
            preview_slot: 0,
            exit_requested: false,
            exit_force_confirmation: None,
            exit_history_confirmation: None,
            task_files: Default::default(),
            task_feedback: Default::default(),
            forms: Default::default(),
            key_errors: vec![],
            key_retry: None,
            state: Arc::default(),
            commands: connection.commands,
            selected: String::new(),
            action: String::new(),
            draft_contract: None,
            input,
            page_edits: Default::default(),
            pending: None,
            import_request: None,
            uninstall_delete_data: None,
            force_confirmation: None,
            upgrade_force_confirmation: None,
            task_force_confirmation: None,
            setting_editor: None,
            search_editor: None,
            recording_edit: Default::default(),
            clipboard_page: None,
            ai_editor: None,
            cloud_page: None,
            ai_models_page: None,
            prompt_presentation: None,
            prompt_origin: None,
            prompt_handoff: None,
            manager: manager::ManagerList::new(window, cx),
            official: Default::default(),
            platform: platform::Platform::new(cx),
            surfaces: crate::main_style::Surfaces::for_window(window, cx),
            manager_scroll: cx.new(|_| gpui_kit::ScrollHandle::new()),
            manager_back: cx.focus_handle(),
            catalog: action_catalog::ActionCatalog::new(window, cx),
            detail_sections: Default::default(),
            expanded_parameters: None,
            config_page: 0,
            picking: false,
            local_error: desktop_error,
            pending_page: None,
        }
    }

    fn sync_desktop(&mut self, state: &LibraryState, cx: &mut Context<Self>) {
        let Some(desktop) = &self.desktop else { return };
        let Some(errors) = desktop.sync(state, &self.state, cx.theme()) else {
            return;
        };
        self.update_key_status(errors, cx);
    }

    fn update_key_status(&mut self, errors: Vec<String>, cx: &mut Context<Self>) {
        let Some(desktop) = &self.desktop else { return };
        self.key_errors = errors;
        self.key_retry = desktop.has_missing_keys().then(|| {
            cx.spawn(async move |view, cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(2))
                        .await;
                    let again = view.update(cx, |v, cx| {
                        let Some(desktop) = &v.desktop else {
                            return false;
                        };
                        let errors = desktop.retry_missing_keys();
                        if v.key_errors != errors {
                            v.key_errors = errors;
                            if let Some((_, palette)) = &v.palette {
                                let _ = palette.update(cx, |_, cx| cx.notify());
                            }
                            cx.notify();
                        }
                        desktop.has_missing_keys()
                    });
                    if !matches!(again, Ok(true)) {
                        break;
                    }
                }
            })
        });
    }

    fn package_index(&self) -> Option<usize> {
        self.state
            .packages
            .iter()
            .position(|p| p.manifest.plugin_id == self.selected)
    }

    fn package(&self) -> Option<&InstalledPackage> {
        self.package_index().map(|i| &self.state.packages[i])
    }

    fn select(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving_form() {
            return;
        }
        ScrollContainer::cancel(window, cx);
        self.target_edits.reset();
        self.setting_editor = None;
        self.search_editor = None;
        self.recording_edit = Default::default();
        self.selected = id;
        self.detail_sections.clear();
        self.uninstall_delete_data = None;
        self.force_confirmation = None;
        self.task_force_confirmation = None;
        self.upgrade_force_confirmation = None;
        self.expanded_parameters = None;
        let action = self
            .package()
            .and_then(|p| p.manifest.actions.first())
            .map(|a| a.action_id.clone())
            .unwrap_or_default();
        self.select_action(action, window, cx);
    }

    fn select_action(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.action = id;
        self.draft_contract = self.package().and_then(|p| p.action_contract(&self.action));
        self.local_error = None;
        let value = self
            .package()
            .and_then(|p| {
                p.configs.get(&self.action).or_else(|| {
                    p.manifest
                        .actions
                        .iter()
                        .find(|a| a.action_id == self.action)
                        .map(|a| &a.defaults)
                })
            })
            .map(Value::to_string)
            .unwrap_or_default();
        self.input
            .update(cx, |input, cx| input.set_value(value, window, cx));
        cx.notify();
    }

    fn send(&mut self, command: Command, cx: &mut Context<Self>) {
        if self.pending.is_some() {
            return;
        }
        self.local_error = self.enqueue_page(command, cx).err();
        if self.local_error.is_some() {
            cx.notify();
        }
    }

    fn enqueue_page(&mut self, command: Command, cx: &mut Context<Self>) -> Result<u64, String> {
        if self.pending.is_some() {
            return Err(lesportal_ui::zh!("platform.busy").into());
        }
        // Admission still excludes package maintenance during an enable/disable
        // request, even though the other rows no longer change appearance.
        if self.page_edits.changing_plugins()
            && matches!(
                &command,
                Command::Import(_)
                    | Command::Official(_)
                    | Command::PrepareUpgrade { .. }
                    | Command::RetryUpgrade { .. }
                    | Command::ForceUpgrade(_)
                    | Command::Uninstall { .. }
                    | Command::ForceUninstall(_)
            )
        {
            return Err(lesportal_ui::zh!("platform.busy").into());
        }
        let id = self.state.completed + 1;
        let saving_parameters = matches!(&command, Command::Save { .. });
        let importing = matches!(
            &command,
            Command::Import(_) | Command::PrepareUpgrade { .. }
        );
        if importing {
            crate::platform_log::import_event(id, "ui_sending");
        }
        if self
            .commands
            .send(Command::FromPage(id, Box::new(command)))
            .is_err()
        {
            crate::platform_log::record("page_command_send", None, None);
            return Err(lesportal_ui::zh!("library.serviceEnded").into());
        }
        self.import_request = importing.then_some(id);
        self.pending = Some(id);
        self.pending_page = Some(self.page.clone());
        if !saving_parameters {
            cx.notify();
        }
        Ok(id)
    }

    fn pick_package_source(
        &mut self,
        plugin: Option<String>,
        zip: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.state.writable
            || self.pending.is_some()
            || self.picking
            || self.page_edits.changing_plugins()
        {
            return;
        }
        let prompt = match (plugin.is_some(), zip) {
            (true, true) => lesportal_ui::zh!("host.library.chooseUpgradeZip"),
            (true, false) => lesportal_ui::zh!("host.library.chooseUpgradeFolder"),
            (false, true) => lesportal_ui::zh!("library.selectZip"),
            (false, false) => lesportal_ui::zh!("library.selectDirectory"),
        };
        let upgrade_target = if let Some(id) = plugin {
            let Some(package) = self.package().filter(|p| p.manifest.plugin_id == id) else {
                return;
            };
            Some((id, package.content_hash.clone(), package.source.clone()))
        } else {
            None
        };
        self.picking = true;
        cx.notify();
        crate::platform_log::import_event(0, "picker_requested");
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: zip,
            directories: !zip,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        cx.spawn_in(window, async move |view, cx| {
            let selection = paths.await;
            crate::platform_log::import_event(0, "picker_returned");
            let _ = view.update(cx, |view, cx| {
                view.picking = false;
                match selection {
                    Ok(Ok(Some(paths))) => {
                        if let Some(source) = paths.into_iter().next() {
                            match upgrade_target {
                                Some((plugin, hash, origin))
                                    if view.page == ShellPage::Manage
                                        && view.selected == plugin
                                        && view.package().is_some_and(|p| {
                                            p.content_hash == hash
                                                && p.source == origin
                                                && view.settings_blocked_reason(p).is_none()
                                        }) =>
                                {
                                    view.send(Command::PrepareUpgrade { plugin, source }, cx);
                                }
                                Some(_) => {
                                    view.local_error =
                                        Some(lesportal_ui::zh!("manager.outdated").into())
                                }
                                None => {
                                    if view.guard_script_leave(
                                        script_settings::Leave::Import(source.clone()),
                                        cx,
                                    ) {
                                        return;
                                    }
                                    view.navigate(ShellPage::Manage, cx);
                                    if view.page == ShellPage::Manage {
                                        view.send(Command::Import(source), cx);
                                    } else {
                                        view.local_error =
                                            Some(lesportal_ui::zh!("plugin.info.saveFirst").into());
                                    }
                                }
                            }
                        }
                    }
                    Ok(Ok(None)) => {}
                    failure => {
                        let (step, os_code) = if let Ok(Err(error)) = failure {
                            (
                                "prompt",
                                error
                                    .downcast_ref::<std::io::Error>()
                                    .and_then(|e| e.raw_os_error()),
                            )
                        } else {
                            ("receive", None)
                        };
                        crate::platform_log::record("package_picker", None, os_code);
                        crate::plugin_process::host_log(format_args!(
                            "event=package_picker_failed step={step} zip={zip} os_code={os_code:?}"
                        ));
                        view.local_error = Some(lesportal_ui::zh!("library.chooseFailed").into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn submit(&mut self, save: bool, cx: &mut Context<Self>) {
        if self.pending.is_some() {
            return;
        }
        let Some(contract) = self.draft_contract.clone() else {
            self.local_error = Some(lesportal_ui::zh!("invoke.replaced").into());
            cx.notify();
            return;
        };
        let text = self.input.read(cx).value();
        let value = if text.len() <= 1_048_576 {
            lesportal_protocol::parse_json(text.as_bytes())
                .map_err(|e| format!(lesportal_ui::zh!("host.library.invalidParameters"), e = e))
        } else {
            Err(lesportal_ui::zh!("host.library.parametersTooLarge").into())
        };
        match value {
            Ok(input) => {
                let plugin = self.selected.clone();
                let action = self.action.clone();
                self.send(
                    if save {
                        Command::Save {
                            plugin,
                            action,
                            contract,
                            input,
                        }
                    } else {
                        Command::Invoke {
                            plugin,
                            action,
                            contract,
                            input,
                        }
                    },
                    cx,
                );
            }
            Err(reason) => {
                self.local_error = Some(reason);
                cx.notify();
            }
        }
    }

    fn uninstall_confirmation(
        &self,
        package: &InstalledPackage,
        delete_data: bool,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let retry = package.pending_uninstall.is_some();
        let busy = self.pending.is_some();
        let id = package.manifest.plugin_id.clone();
        let mut panel = design::card(
            design::ColorToken::clear(cx),
            design::ColorToken::outline(cx),
        )
        .gap(design::FIELD_GAP)
        .child(design::card_title(
            Label::new(format!(
                lesportal_ui::zh!("host.library.uninstallTitle"),
                package.manifest.name
            )),
            self.manager.text_scale,
        ))
        .child(design::auxiliary(
            Label::new(format!(lesportal_ui::zh!("host.library.pluginId"), id = id)),
            self.manager.text_scale,
        ))
        .child(design::auxiliary(
            Label::new(lesportal_ui::zh!("host.library.uninstallScope")),
            self.manager.text_scale,
        ));
        if !retry {
            panel = panel.child(
                design::checkbox("uninstall-delete-data")
                    .label(lesportal_ui::zh!("host.library.permanentChoice"))
                    .checked(delete_data)
                    .disabled(busy)
                    .on_change(cx.listener(|view, checked, _, cx| {
                        view.uninstall_delete_data = Some(*checked);
                        cx.notify();
                    })),
            );
        }
        let confirm = if delete_data {
            panel = panel.child(design::error(
                lesportal_ui::zh!("host.library.permanentWarning"),
                self.manager.text_scale,
                cx,
            ));
            if retry {
                lesportal_ui::zh!("host.library.resumePurge")
            } else {
                lesportal_ui::zh!("library.delete")
            }
        } else {
            panel = panel.child(design::muted(
                lesportal_ui::zh!("host.library.retainExplanation"),
                self.manager.text_scale,
                cx,
            ));
            if retry {
                lesportal_ui::zh!("host.library.resumeRetained")
            } else {
                lesportal_ui::zh!("library.keep")
            }
        };
        let mut buttons = design::actions();
        if !retry {
            buttons = buttons.child(
                crate::main_style::button("cancel-uninstall")
                    .outline()
                    .label(lesportal_ui::zh!("library.cancel"))
                    .disabled(busy)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.uninstall_delete_data = None;
                        cx.notify();
                    })),
            );
        }
        panel.child(
            buttons.child(
                crate::main_style::button("confirm-uninstall")
                    .danger()
                    .label(confirm)
                    .disabled(busy)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        let choice = view
                            .package()
                            .filter(|package| package.manifest.plugin_id == id)
                            .and_then(|package| {
                                package.pending_uninstall.or(view.uninstall_delete_data)
                            });
                        if choice != Some(delete_data) {
                            return;
                        }
                        view.uninstall_delete_data = None;
                        view.send(
                            Command::Uninstall {
                                plugin: id.clone(),
                                delete_data,
                            },
                            cx,
                        );
                    })),
            ),
        )
    }

    fn force_uninstall(
        &self,
        package: &InstalledPackage,
        target: ForceUninstallTarget,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let busy = self.pending.is_some();
        let Some(shown) = self
            .force_confirmation
            .clone()
            .filter(|shown| **shown == target)
        else {
            return div().flex().child(
                crate::main_style::button("show-force-risk")
                    .outline()
                    .label(lesportal_ui::zh!("host.library.showForceRisk"))
                    .disabled(busy)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if view.pending.is_none()
                            && view.state.force_uninstall_target(&view.selected).as_ref()
                                == Some(&target)
                        {
                            view.force_confirmation = Some(Arc::new(target.clone()));
                            view.local_error = None;
                            cx.notify();
                        }
                    })),
            );
        };
        let manifest = &package.manifest;
        let panel = design::card(
            design::ColorToken::clear(cx),
            design::ColorToken::outline(cx),
        )
        .gap(design::FIELD_GAP)
        .child(design::card_title(
            Label::new(format!(
                lesportal_ui::zh!("host.library.forceUninstallTitle"),
                manifest.name
            )),
            self.manager.text_scale,
        ))
        .child(design::auxiliary(
            Label::new(format!(
                lesportal_ui::zh!("host.library.pluginProcess"),
                target.plugin, target.pid
            )),
            self.manager.text_scale,
        ))
        .child(design::auxiliary(
            Label::new(format!(
                lesportal_ui::zh!("host.library.instanceGeneration"),
                target.runtime_id, target.generation
            )),
            self.manager.text_scale,
        ));
        let panel = self.stop_risks(panel, package, &target.active_executions, cx);
        let cleanup = if target.delete_data {
            lesportal_ui::zh!("host.library.forcePurgeScope")
        } else {
            lesportal_ui::zh!("host.library.forceRetainScope")
        };
        let cancel = Arc::clone(&shown);
        panel
            .child(design::auxiliary(
                Label::new(cleanup),
                self.manager.text_scale,
            ))
            .child(
                design::actions()
                    .child(
                        crate::main_style::button("continue-waiting")
                            .outline()
                            .label(lesportal_ui::zh!("host.library.continueWaiting"))
                            .disabled(busy)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if view
                                    .force_confirmation
                                    .as_ref()
                                    .is_some_and(|open| Arc::ptr_eq(open, &cancel))
                                {
                                    view.force_confirmation = None;
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        crate::main_style::button("confirm-force-uninstall")
                            .danger()
                            .label(lesportal_ui::zh!("host.library.confirmForceUninstall"))
                            .disabled(busy)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                // 每次打开都有独立确认对象；取消后重开的窗口也须由当次按钮提交。
                                if view.pending.is_some()
                                    || !view
                                        .force_confirmation
                                        .as_ref()
                                        .is_some_and(|open| Arc::ptr_eq(open, &shown))
                                    || view.state.force_uninstall_target(&view.selected).as_ref()
                                        != Some(shown.as_ref())
                                {
                                    return;
                                }
                                view.force_confirmation = None;
                                view.send(Command::ForceUninstall((*shown).clone()), cx);
                            })),
                    ),
            )
    }

    fn stop_risks(
        &self,
        mut panel: gpui_kit::Div,
        package: &InstalledPackage,
        active: &[(String, String)],
        cx: &Context<Self>,
    ) -> gpui_kit::Div {
        if active.is_empty() {
            panel = panel.child(design::auxiliary(
                Label::new(lesportal_ui::zh!("host.library.noActiveTasks")),
                self.manager.text_scale,
            ));
        } else {
            panel = panel.child(design::auxiliary(
                Label::new(lesportal_ui::zh!("host.library.affectedTasks")),
                self.manager.text_scale,
            ));
            for (index, (execution, action)) in active.iter().enumerate() {
                panel = panel.child(design::auxiliary(
                    Label::new(format!(
                        lesportal_ui::zh!("host.library.actionExecution"),
                        action = action,
                        execution = execution
                    ))
                    .id(("force-execution", index)),
                    self.manager.text_scale,
                ));
            }
        }
        let windows = &package.manifest.windows;
        if !windows.is_empty() {
            let types = windows
                .iter()
                .map(|w| w.window_id.as_str())
                .collect::<Vec<_>>()
                .join("、");
            panel = panel.child(design::auxiliary(
                Label::new(format!(
                    lesportal_ui::zh!("host.library.declaredWindows"),
                    types = types
                )),
                self.manager.text_scale,
            ));
        }
        panel.child(design::error(
            lesportal_ui::zh!("host.library.forceSideEffects"),
            self.manager.text_scale,
            cx,
        ))
    }

    fn saved_parameters(
        &self,
        package: &InstalledPackage,
        retained: bool,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::AnyElement> {
        if package.configs.is_empty()
            && package.unavailable_configs.is_empty()
            && package.named_configs.is_empty()
        {
            return None;
        }
        let id = package.manifest.plugin_id.clone();
        let expanded = self.expanded_parameters.as_ref() == Some(&id);
        let mut section = design::field().id(format!("saved-parameters-{id}")).child(
            div().flex().child(
                design::disclosure(
                    crate::main_style::button("show-values"),
                    if expanded {
                        lesportal_ui::zh!("library.collapse")
                    } else {
                        lesportal_ui::zh!("library.review")
                    },
                    expanded,
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.config_page = 0;
                    view.expanded_parameters = if view.expanded_parameters.as_ref() == Some(&id) {
                        None
                    } else {
                        Some(id.clone())
                    };
                    cx.notify();
                })),
            ),
        );
        let source = if retained { "retained" } else { "installed" };
        let row = |item_key: String, title: &str, status: &str, value: Option<String>| {
            let mut row = design::compact_field()
                .id(format!("saved-action-{item_key}"))
                .child(design::auxiliary(
                    Label::new(format!("{title} · {status}")),
                    self.manager.text_scale,
                ));
            if let Some(value) = value {
                let key = format!("{source}/{}/{item_key}", package.manifest.plugin_id);
                row = row.child(
                    ScrollContainer::horizontal(
                        div()
                            .id(key)
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .pb(design::SCROLL_GUTTER)
                            .child(
                                design::code_text(Label::new(value), self.manager.text_scale)
                                    .whitespace_nowrap()
                                    .flex_none(),
                            ),
                    )
                    .with_scrollbar(),
                );
            }
            row
        };
        for (action, value) in &package.configs {
            let status = if retained {
                lesportal_ui::zh!("host.library.retainedParameters")
            } else {
                lesportal_ui::zh!("library.compatible")
            };
            section = section.child(row(
                format!("default/{action}"),
                action,
                status,
                expanded.then(|| value.to_string()),
            ));
        }
        for (action, config) in &package.unavailable_configs {
            section = section.child(row(
                format!("unavailable/{action}"),
                action,
                &format!(
                    lesportal_ui::zh!("host.library.invalidParametersReason"),
                    config.reason
                ),
                expanded.then(|| config.parameters.clone()),
            ));
        }
        if !expanded || package.named_configs.is_empty() {
            return Some(section.into_any_element());
        }
        let (range, navigation) = config_shortcuts::named_config_page(
            self.config_page,
            package.named_configs.len(),
            ["previous-config-page", "next-config-page"],
            |view, page| view.config_page = page,
            cx,
        );
        section = section.children(navigation);
        for config in &package.named_configs[range] {
            let (status, value) = match &config.parameters {
                Ok(v) => (
                    if retained {
                        lesportal_ui::zh!("host.library.retainedConfiguration")
                    } else {
                        lesportal_ui::zh!("library.configs")
                    },
                    expanded.then(|| v.to_string()),
                ),
                Err(reason) => (reason.as_str(), None),
            };
            section = section.child(row(
                format!("named/{}", config.id),
                &format!("{} · {}", config.name, config.id),
                status,
                value,
            ));
        }
        Some(section.into_any_element())
    }

    fn force_records(&self, cx: &Context<Self>) -> gpui_kit::Div {
        let mut records = design::field().child(design::card_title(
            Label::new(lesportal_ui::zh!("host.library.forceHistory")),
            self.manager.text_scale,
        ));
        for record in self.state.force_uninstalls.values() {
            let target = &record.target;
            let stop = match &record.stop {
                ForceStopState::Requested => lesportal_ui::zh!("host.library.stopRequested").into(),
                ForceStopState::Stopped => lesportal_ui::zh!("host.library.stopped").into(),
                ForceStopState::Exited => lesportal_ui::zh!("host.library.exited").into(),
                ForceStopState::Failed(reason) => format!(
                    lesportal_ui::zh!("host.library.stopFailed"),
                    reason = reason
                ),
            };
            let cleanup = match &record.cleanup {
                ForceCleanup::Waiting => lesportal_ui::zh!("host.library.cleanupWaiting").into(),
                ForceCleanup::Completed if target.delete_data => {
                    lesportal_ui::zh!("host.library.cleanupPurged").into()
                }
                ForceCleanup::Completed => lesportal_ui::zh!("host.library.cleanupRetained").into(),
                ForceCleanup::Failed(reason) => format!(
                    lesportal_ui::zh!("host.library.cleanupFailed"),
                    reason = reason
                ),
            };
            let mut row = design::compact_field()
                .id(format!("force-record-{}", target.plugin))
                .py(design::ROW_PADDING_Y)
                .border_t(design::HAIRLINE.pixels())
                .border_color(cx.theme().border)
                .child(Label::new(format!(
                    "{} · PID {} · {stop}",
                    target.plugin, target.pid
                )))
                .child(
                    design::auxiliary(
                        Label::new(format!(
                            lesportal_ui::zh!("host.library.instanceGeneration"),
                            target.runtime_id, target.generation
                        )),
                        self.manager.text_scale,
                    )
                    .text_color(cx.theme().muted_foreground),
                )
                .child(design::auxiliary(
                    Label::new(cleanup),
                    self.manager.text_scale,
                ));
            for (index, (execution, action)) in target.active_executions.iter().enumerate() {
                let status = record
                    .execution_states
                    .get(execution)
                    .map(String::as_str)
                    .unwrap_or(lesportal_ui::zh!("host.library.statusUnknown"));
                row = row.child(design::auxiliary(
                    Label::new(format!(
                        lesportal_ui::zh!("host.library.actionExecutionStatus"),
                        action = action,
                        execution = execution,
                        status = status
                    ))
                    .id(("force-record-execution", index)),
                    self.manager.text_scale,
                ));
            }
            records = records.child(row);
        }
        records
    }

    pub(super) fn package_status(&self, package: &InstalledPackage) -> String {
        let manifest = &package.manifest;
        let session = self.state.sessions.get(&manifest.plugin_id);
        let phase = session.map(|s| &s.phase);
        let disabling = self.state.pending_disables.contains(&manifest.plugin_id);
        let upgrade = self.state.upgrades.get(&manifest.plugin_id);
        let force = session.and_then(|s| s.force_stop.as_ref());
        let waiting = self
            .state
            .pending_uninstalls
            .contains_key(&manifest.plugin_id);
        match phase {
            _ if waiting => match force {
                Some(ForceStopState::Requested) => {
                    lesportal_ui::zh!("host.library.forceStopWaiting")
                }
                Some(ForceStopState::Stopped) => {
                    lesportal_ui::zh!("host.library.forceStoppedCleaning")
                }
                Some(ForceStopState::Exited) => {
                    lesportal_ui::zh!("host.library.forceExitedCleaning")
                }
                Some(ForceStopState::Failed(_)) => {
                    lesportal_ui::zh!("host.library.forceFailedWaiting")
                }
                None => lesportal_ui::zh!("host.library.uninstallWaiting"),
            }
            .into(),
            _ if package.pending_uninstall.is_some() => {
                lesportal_ui::zh!("host.library.uninstallInterrupted").into()
            }
            _ if upgrade.is_some_and(|p| p.phase == UpgradePhase::RecoveryFailed) => {
                lesportal_ui::zh!("host.library.recoveryPending").into()
            }
            _ if upgrade.is_some_and(|progress| progress.phase.blocks()) => {
                lesportal_ui::zh!("host.library.upgradeBusy").into()
            }
            _ if self.state.can_retry_disable(&manifest.plugin_id) => {
                lesportal_ui::zh!("host.library.disabledExitUnknown").into()
            }
            _ if disabling => {
                if session.is_some_and(|s| s.executions.iter().any(|e| e.state.active())) {
                    lesportal_ui::zh!("host.library.disabledDraining").into()
                } else {
                    lesportal_ui::zh!("host.library.disabledWaiting").into()
                }
            }
            _ if !package.enabled => lesportal_ui::zh!("host.library.imported").into(),
            Some(SessionPhase::Ready { pid }) => {
                format!(lesportal_ui::zh!("host.library.ready"), pid = pid)
            }
            Some(SessionPhase::Starting) => lesportal_ui::zh!("host.library.starting").into(),
            Some(SessionPhase::Handshaking { pid }) => {
                format!(lesportal_ui::zh!("host.library.handshaking"), pid = pid)
            }
            Some(SessionPhase::Failed(reason)) => format!(
                lesportal_ui::zh!("host.library.loadFailed"),
                reason = reason
            ),
            Some(SessionPhase::Exited { pid, status }) => {
                format!(
                    lesportal_ui::zh!("host.library.processExited"),
                    pid = pid,
                    status = status
                )
            }
            None => lesportal_ui::zh!("host.library.authorizedIdle").into(),
        }
    }
}
