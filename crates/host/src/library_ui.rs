mod activity;
mod ai_settings;
mod config_shortcuts;
mod desktop_settings;
mod detail;
pub(crate) mod feedback;
mod governance;
mod launch_hint;
mod manager;
mod palette;
mod panel_home;
mod plugin_actions;
mod plugin_settings_body;
mod plugin_settings_header;
mod script_settings;
mod shell;
mod shortcut_recording;
mod wheel_board;
mod wheel_preview;

use shell::ShellPage;
mod runtime;
mod upgrade;
mod wheel_editor;

use std::sync::{Arc, mpsc::Sender};

use gpui_kit::component::{
    ActiveTheme, Disableable, Selectable,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyTitle},
    input::InputState,
    label::Label,
};
use gpui_kit::{Context, Entity, PathPromptOptions, Window, div, prelude::*};
use lesportal_protocol::AI_PROVIDER;
use lesportal_ui::{Input, ScrollContainer};
use serde_json::Value;

use crate::catalog::InstalledPackage;
use crate::library::{
    Command, Connection, ForceCleanup, ForceUninstallTarget, LibraryState, UpgradeForceTarget,
    UpgradePhase,
};
use crate::session::{ExecutionState, ForceStopState, SessionPhase};

// Keep text and focus outlines clear of the scrollbar's 16 DIP hit area.
const SCROLLBAR_GUTTER: gpui_kit::Pixels = gpui_kit::px(20.);

pub(crate) struct LibraryWindow {
    title: &'static str,
    surfaces: crate::main_style::Surfaces,
    palette: Option<(
        gpui_kit::AnyWindowHandle,
        gpui_kit::WeakEntity<palette::Palette>,
    )>,
    wheel_editor: Option<(
        gpui_kit::AnyWindowHandle,
        gpui_kit::WeakEntity<wheel_editor::WheelEditor>,
    )>,
    desktop_settings: desktop_settings::DesktopSettings,
    material_strength: feedback::MaterialStrengthControls,
    feedback_through: u64,
    feedback_loading:
        std::collections::HashSet<(String, crate::catalog::activity::FeedbackChannel)>,
    feedback_retried:
        std::collections::HashSet<(String, crate::catalog::activity::FeedbackChannel)>,
    setting_editor: Option<governance::SettingEditor>,
    ai_editor: Option<ai_settings::AiEditor>,
    ai_delete: Option<(String, i64)>,
    ai_models_page: Option<(String, usize)>,
    prompt_presentation: Option<(String, crate::desktop::PromptPresentation)>,
    prompt_origin: Option<(String, Arc<crate::desktop::interaction::Origin>)>,
    prompt_handoff: Option<Arc<crate::desktop::foreground::Source>>,
    package_filter: &'static str,
    manager: manager::ManagerList,
    manager_scroll: Entity<gpui_kit::ScrollHandle>,
    manager_back: gpui_kit::FocusHandle,
    manager_focus_after_import: Option<String>,
    detail_sections: std::collections::HashSet<&'static str>,
    desktop: Option<std::rc::Rc<crate::desktop::Desktop>>,
    shortcut_edit: Option<plugin_actions::ShortcutEdit>,
    shortcut_focus: Option<(crate::library::TargetId, gpui_kit::FocusHandle)>,
    page: ShellPage,
    script_editor: Option<script_settings::Mount>,
    script_leave: Option<script_settings::Leave>,
    rendered_page: ShellPage,
    home: panel_home::PanelHome,
    wheel_overview: wheel_preview::Overview,
    preview_scope: String,
    preview_slot: u8,
    exit_requested: bool,
    exit_force_confirmation: Option<crate::library::ExitTarget>,
    exit_history_confirmation: Option<crate::library::ExitHistoryErrors>,
    clear_for: Option<String>,
    key_errors: Vec<String>,
    key_retry: Option<gpui_kit::Task<()>>,
    state: Arc<LibraryState>,
    commands: Sender<Command>,
    selected: String,
    action: String,
    draft_contract: Option<String>,
    input: Entity<InputState>,
    pending: Option<u64>,
    uninstall_delete_data: Option<bool>,
    force_confirmation: Option<Arc<ForceUninstallTarget>>,
    upgrade_force_confirmation: Option<Arc<UpgradeForceTarget>>,
    task_force_confirmation: Option<crate::library::TaskForceTarget>,
    shortcut_config_page: Option<usize>,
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
        if let Some(tray) = desktop.clone() {
            launch_hint::install(tray.clone(), cx);
            // The wheel stays available from the tray even while this window is hidden.
            cx.observe_global::<gpui_kit::component::Theme>(|view, cx| {
                if let Some(desktop) = &view.desktop {
                    desktop.update_theme(&view.state, cx.theme());
                }
            })
            .detach();
            cx.spawn_in(window, async move |view, cx| {
                while let Ok(notice) = wheel_rx.recv().await {
                    if view
                        .update(cx, |v, cx| {
                            if let Some(d) = &v.desktop {
                                let send = || {
                                    d.show_notification(
                                        lesportal_ui::zh!("host.wheel.title"),
                                        &notice.reason,
                                    );
                                };
                                if let Some(plugin) = &notice.plugin {
                                    v.state.activity.notify_if_enabled(plugin, send);
                                } else {
                                    send();
                                }
                            }
                            v.local_error = Some(notice.reason);
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
            let panel_commands = connection.commands.clone();
            cx.spawn_in(window, async move |view, cx| {
                while let Ok(request) = open_rx.recv().await {
                    let activation = request.activation();
                    match cx.update(|_, app| {
                        view.update(app, |v, cx| {
                            if v.state.activity.closing {
                                activation.cancel();
                                return true;
                            }
                            v.activate_palette(&activation, || request.window_targets(), cx)
                        })
                    }) {
                        Ok(Ok(true)) => continue,
                        Ok(Ok(false)) => {}
                        _ => break,
                    }
                    let Some(context) = request.resolve(panel_commands.clone()).await else {
                        activation.cancel();
                        continue;
                    };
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
                                v.navigate(ShellPage::Manage, cx)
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
                        let open_scripts = state.activity.script_settings_request
                            != view.state.activity.script_settings_request;
                        view.notify_paste_failures(&state);
                        let background_page = state.sessions.iter().find_map(|(id, session)| {
                            let request = session.background_settings_request.as_ref()?;
                            let previous = view.state.sessions.get(id)
                                .and_then(|s| s.background_settings_request.as_ref());
                            (previous != Some(request) && !state.activity.closing
                                && state.packages.iter().any(|p| p.enabled && p.manifest.plugin_id == *id))
                                .then(|| id.clone())
                        });
                        let replaced = view.package().zip(state.packages.iter().find(|p| p.manifest.plugin_id == view.selected))
                            .is_some_and(|(old, new)| old.content_hash != new.content_hash || old.source != new.source);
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
                            view.exit_requested = false;
                            cx.quit();
                            return;
                        }
                        if !state.activity.exit_history_decision
                            || view.exit_history_confirmation.as_ref() != Some(&state.activity.exit_history_errors)
                        {
                            view.exit_history_confirmation = None;
                        }
                        if view.exit_force_confirmation.as_ref()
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
                        if replaced {
                            view.shortcut_edit = None;
                        } else {
                            view.cancel_hidden_shortcut(&state);
                        }
                        view.state = state;
                        if open_scripts {
                            view.reveal_requested_script_settings(window, cx);
                        }
                        if let Some(id) = background_page {
                            view.open_manager_detail(id, window, cx);
                            if let Some(desktop) = &view.desktop {
                                desktop.reveal();
                            }
                            window.activate_window();
                        }
                        if matches!(&view.page, ShellPage::Plugin(id) | ShellPage::ManagerDetail(id)
                             if !view.state.packages.iter().any(|p| &p.manifest.plugin_id == id))
                             && !view.has_script_draft(cx) {
                            view.navigate(ShellPage::Manage, cx);
                        }
                        if !view.preview_scope.is_empty() && !view.state.wheel.slots.contains_key(&view.preview_scope) {
                            view.preview_scope.clear();
                        }
                        view.sync_palette(cx);
                        view.sync_wheel_editor(cx);
                        view.present_results(window, cx);
                        if let Some(through) = view.state.activity.exit_feedback_barrier
                            && view.state.activity.feedback.last()
                                .is_none_or(|item| item.sequence <= view.feedback_through)
                        {
                            let _ = view.commands.send(Command::ExitFeedbackDrained(through));
                        }
                        view.settle_setting();
                        view.settle_ai_editor();
                        if view.task_force_confirmation.as_ref()
                            != view.state.task_force_target(&view.selected).as_ref()
                        {
                            view.task_force_confirmation = None;
                        }
                        if view
                            .pending
                            .is_some_and(|sequence| view.state.completed >= sequence)
                        {
                            view.pending = None;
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
                            if view.state.upgrades.contains_key(&id) {
                                if !matches!(&view.page, ShellPage::ManagerDetail(shown) if shown == &id) {
                                    view.open_manager_detail(id, window, cx);
                                }
                            } else {
                                view.show_imported_plugin(id, window, cx);
                            }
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
                        } else if activated || replaced {
                            let action = view
                                .package()
                                .filter(|p| p.manifest.plugin_id != AI_PROVIDER)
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
                        cx.notify();
                    })
                });
                if !matches!(updated, Ok(Ok(()))) {
                    break;
                }
            }
            // 初始化失败也会关闭状态流，先前排队的退出请求此时无需再等待服务。
            let _ = view.update(cx, |v, cx| {
                if v.exit_requested {
                    cx.quit();
                }
            });
        })
        .detach();
        Self {
            title,
            palette: None,
            wheel_editor: None,
            desktop_settings,
            material_strength: feedback::MaterialStrengthControls::new(window, cx),
            feedback_through: 0,
            feedback_retried: Default::default(),
            feedback_loading: Default::default(),
            desktop,
            shortcut_edit: None,
            shortcut_focus: None,
            page: ShellPage::Panel,
            script_editor: None,
            script_leave: None,
            rendered_page: ShellPage::Panel,
            home: panel_home::PanelHome::new(window, cx),
            wheel_overview: wheel_preview::Overview::new(cx),
            preview_scope: String::new(),
            preview_slot: 0,
            exit_requested: false,
            exit_force_confirmation: None,
            exit_history_confirmation: None,
            clear_for: None,
            key_errors: vec![],
            key_retry: None,
            state: Arc::default(),
            commands: connection.commands,
            selected: String::new(),
            action: String::new(),
            draft_contract: None,
            input,
            pending: None,
            uninstall_delete_data: None,
            force_confirmation: None,
            upgrade_force_confirmation: None,
            task_force_confirmation: None,
            setting_editor: None,
            ai_editor: None,
            ai_delete: None,
            ai_models_page: None,
            prompt_presentation: None,
            prompt_origin: None,
            prompt_handoff: None,
            package_filter: "all",
            manager: manager::ManagerList::new(window, cx),
            surfaces: crate::main_style::Surfaces::for_window(window, cx),
            manager_scroll: cx.new(|_| gpui_kit::ScrollHandle::new()),
            manager_back: cx.focus_handle(),
            manager_focus_after_import: None,
            detail_sections: Default::default(),
            shortcut_config_page: None,
            expanded_parameters: None,
            config_page: 0,
            picking: false,
            local_error: desktop_error,
        }
    }

    fn sync_desktop(&mut self, state: &LibraryState, cx: &mut Context<Self>) {
        let Some(desktop) = &self.desktop else { return };
        let Some(errors) = desktop.sync(state, &self.state, cx.theme()) else {
            return;
        };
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

    fn package(&self) -> Option<&InstalledPackage> {
        self.state
            .packages
            .iter()
            .find(|p| p.manifest.plugin_id == self.selected)
    }

    fn select(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        ScrollContainer::cancel(window, cx);
        self.shortcut_edit = None;
        self.setting_editor = None;
        self.selected = id;
        self.detail_sections.clear();
        self.uninstall_delete_data = None;
        self.force_confirmation = None;
        self.task_force_confirmation = None;
        self.upgrade_force_confirmation = None;
        self.shortcut_config_page = None;
        self.expanded_parameters = None;
        let action = self
            .package()
            .filter(|p| p.manifest.plugin_id != AI_PROVIDER)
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
        self.local_error = None;
        match self.commands.send(command) {
            Ok(()) => self.pending = Some(self.state.completed + 1),
            Err(_) => self.local_error = Some(lesportal_ui::zh!("library.serviceEnded").into()),
        }
        cx.notify();
    }

    fn pick_package_source(
        &mut self,
        plugin: Option<String>,
        zip: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.state.writable || self.pending.is_some() || self.picking {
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
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: zip,
            directories: !zip,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        cx.spawn_in(window, async move |view, cx| {
            let selection = paths.await;
            let _ = view.update(cx, |view, cx| {
                view.picking = false;
                match selection {
                    Ok(Ok(Some(paths))) => {
                        if let Some(source) = paths.into_iter().next() {
                            match upgrade_target {
                                Some((plugin, hash, origin))
                                    if matches!(&view.page, ShellPage::ManagerDetail(id) if id == &plugin)
                                        && view.package().is_some_and(|p| p.content_hash == hash && p.source == origin) => {
                                    view.send(Command::PrepareUpgrade { plugin, source }, cx);
                                }
                                Some(_) => {}
                                None => {
                                    if view.guard_script_leave(script_settings::Leave::Import(source.clone()), cx) {
                                        return;
                                    }
                                    view.navigate(ShellPage::Manage, cx);
                                    view.send(Command::Import(source), cx);
                                }
                            }
                        }
                    }
                    Ok(Ok(None)) => {}
                    failure => {
                        let (step, os_code) = if let Ok(Err(error)) = failure {
                            (
                                "prompt",
                                error.downcast_ref::<std::io::Error>().and_then(|e| e.raw_os_error()),
                            )
                        } else {
                            ("receive", None)
                        };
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
        let mut panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().border)
            .child(
                Label::new(format!(
                    lesportal_ui::zh!("host.library.uninstallTitle"),
                    package.manifest.name
                ))
                .text_size(crate::main_style::CARD_TITLE),
            )
            .child(
                Label::new(format!(lesportal_ui::zh!("host.library.pluginId"), id = id))
                    .text_size(crate::main_style::AUXILIARY),
            )
            .child(
                Label::new(lesportal_ui::zh!("host.library.uninstallScope"))
                    .text_size(crate::main_style::AUXILIARY),
            );
        if !retry {
            panel = panel.child(
                Checkbox::new("uninstall-delete-data")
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
            panel = panel.child(
                Label::new(lesportal_ui::zh!("host.library.permanentWarning"))
                    .text_size(crate::main_style::AUXILIARY)
                    .text_color(cx.theme().danger),
            );
            if retry {
                lesportal_ui::zh!("host.library.resumePurge")
            } else {
                lesportal_ui::zh!("library.delete")
            }
        } else {
            panel = panel.child(
                Label::new(lesportal_ui::zh!("host.library.retainExplanation"))
                    .text_size(crate::main_style::AUXILIARY)
                    .text_color(cx.theme().muted_foreground),
            );
            if retry {
                lesportal_ui::zh!("host.library.resumeRetained")
            } else {
                lesportal_ui::zh!("library.keep")
            }
        };
        let mut buttons = div().flex().flex_wrap().gap_2();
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
        let panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().border)
            .child(
                Label::new(format!(
                    lesportal_ui::zh!("host.library.forceUninstallTitle"),
                    manifest.name
                ))
                .text_size(crate::main_style::CARD_TITLE),
            )
            .child(
                Label::new(format!(
                    lesportal_ui::zh!("host.library.pluginProcess"),
                    target.plugin, target.pid
                ))
                .text_size(crate::main_style::AUXILIARY),
            )
            .child(
                Label::new(format!(
                    lesportal_ui::zh!("host.library.instanceGeneration"),
                    target.runtime_id, target.generation
                ))
                .text_size(crate::main_style::AUXILIARY),
            );
        let panel = Self::stop_risks(panel, package, &target.active_executions, cx);
        let cleanup = if target.delete_data {
            lesportal_ui::zh!("host.library.forcePurgeScope")
        } else {
            lesportal_ui::zh!("host.library.forceRetainScope")
        };
        let cancel = Arc::clone(&shown);
        panel
            .child(Label::new(cleanup).text_size(crate::main_style::AUXILIARY))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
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
        mut panel: gpui_kit::Div,
        package: &InstalledPackage,
        active: &[(String, String)],
        cx: &Context<Self>,
    ) -> gpui_kit::Div {
        if active.is_empty() {
            panel = panel.child(
                Label::new(lesportal_ui::zh!("host.library.noActiveTasks"))
                    .text_size(crate::main_style::AUXILIARY),
            );
        } else {
            panel = panel.child(
                Label::new(lesportal_ui::zh!("host.library.affectedTasks"))
                    .text_size(crate::main_style::AUXILIARY),
            );
            for (index, (execution, action)) in active.iter().enumerate() {
                panel = panel.child(
                    Label::new(format!(
                        lesportal_ui::zh!("host.library.actionExecution"),
                        action = action,
                        execution = execution
                    ))
                    .id(("force-execution", index))
                    .text_size(crate::main_style::AUXILIARY),
                );
            }
        }
        let windows = &package.manifest.windows;
        if !windows.is_empty() {
            let types = windows
                .iter()
                .map(|w| w.window_id.as_str())
                .collect::<Vec<_>>()
                .join("、");
            panel = panel.child(
                Label::new(format!(
                    lesportal_ui::zh!("host.library.declaredWindows"),
                    types = types
                ))
                .text_size(crate::main_style::AUXILIARY),
            );
        }
        panel.child(
            Label::new(lesportal_ui::zh!("host.library.forceSideEffects"))
                .text_size(crate::main_style::AUXILIARY)
                .text_color(cx.theme().danger),
        )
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
        let mut section = div()
            .id(format!("saved-parameters-{id}"))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div().flex().child(
                    crate::main_style::button("show-values")
                        .outline()
                        .selected(expanded)
                        .toggled(expanded)
                        .label(if expanded {
                            lesportal_ui::zh!("library.collapse")
                        } else {
                            lesportal_ui::zh!("library.review")
                        })
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.config_page = 0;
                            view.expanded_parameters =
                                if view.expanded_parameters.as_ref() == Some(&id) {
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
            let mut row = div()
                .id(format!("saved-action-{item_key}"))
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    Label::new(format!("{title} · {status}"))
                        .text_size(crate::main_style::AUXILIARY),
                );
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
                            .pb(SCROLLBAR_GUTTER)
                            .child(
                                Label::new(value)
                                    .text_size(crate::main_style::AUXILIARY)
                                    .font_family("Consolas")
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
        let mut records = div().flex().flex_col().gap_2().child(
            Label::new(lesportal_ui::zh!("host.library.forceHistory"))
                .text_size(crate::main_style::CARD_TITLE),
        );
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
            let mut row = div()
                .id(format!("force-record-{}", target.plugin))
                .flex()
                .flex_col()
                .gap_1()
                .py_2()
                .border_t_1()
                .border_color(cx.theme().border)
                .child(Label::new(format!(
                    "{} · PID {} · {stop}",
                    target.plugin, target.pid
                )))
                .child(
                    Label::new(format!(
                        lesportal_ui::zh!("host.library.instanceGeneration"),
                        target.runtime_id, target.generation
                    ))
                    .text_size(crate::main_style::AUXILIARY)
                    .text_color(cx.theme().muted_foreground),
                )
                .child(Label::new(cleanup).text_size(crate::main_style::AUXILIARY));
            for (index, (execution, action)) in target.active_executions.iter().enumerate() {
                let status = record
                    .execution_states
                    .get(execution)
                    .map(String::as_str)
                    .unwrap_or(lesportal_ui::zh!("host.library.statusUnknown"));
                row = row.child(
                    Label::new(format!(
                        lesportal_ui::zh!("host.library.actionExecutionStatus"),
                        action = action,
                        execution = execution,
                        status = status
                    ))
                    .id(("force-record-execution", index))
                    .text_size(crate::main_style::AUXILIARY),
                );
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
        let issue = self.state.issues.get(&manifest.plugin_id);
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
            _ if disabling && issue.is_some() => {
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
