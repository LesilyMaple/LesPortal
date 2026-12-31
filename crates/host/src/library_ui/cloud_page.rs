mod connection;
mod scope;

use super::*;
use crate::{
    cloud::{
        Action as CloudAction, Config, Credentials, Direction, Frequency, Preset, Provider,
        Resolution, View,
    },
    main_style,
};
use gpui_kit::{App, Div, component::input::InputEvent};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Join,
    Create,
    Backup,
    Restore,
}

const SERVICES: &[(Provider, &str)] = &[
    (Provider::Nutstore, "坚果云"),
    (Provider::OneDrive, "OneDrive"),
    (Provider::R2, "Cloudflare R2"),
    (Provider::WebDav, "WebDAV"),
    (Provider::S3, "兼容 S3"),
];

pub(super) struct Editor {
    baseline: Config,
    config: Config,
    connected: bool,
    authorized: bool,
    restoring: bool,
    mode: Mode,
    endpoint: Entity<InputState>,
    account: Entity<InputState>,
    secret: Entity<InputState>,
    bucket: Entity<InputState>,
    region: Entity<InputState>,
    password: Entity<InputState>,
    repeat: Entity<InputState>,
    file: Option<std::path::PathBuf>,
    backup_preset: Preset,
    exporting: bool,
    delay: Entity<InputState>,
    poll: Entity<InputState>,
    recovery: Option<Entity<InputState>>,
    resolutions: BTreeMap<String, Resolution>,
    restore: BTreeSet<String>,
    page: usize,
    first_owner: Option<String>,
    confirm_disconnect: bool,
}

impl Editor {
    fn new(view: &View, setup: bool, window: &mut Window, cx: &mut Context<LibraryWindow>) -> Self {
        let mut config = view.config.clone();
        if setup && !view.connected && !view.enabled {
            config.direction = Direction::Download;
        }
        let field =
            |text: &str, masked: bool, window: &mut Window, cx: &mut Context<LibraryWindow>| {
                let input = cx.new(|cx| {
                    let mut input = InputState::new(window, cx);
                    input.set_masked(masked, window, cx);
                    input.set_value(text.to_owned(), window, cx);
                    input
                });
                cx.subscribe_in(&input, window, |v, field, event: &InputEvent, w, cx| {
                    if matches!(event, InputEvent::Change) {
                        if let Some(e) = &v.cloud_page
                            && (field == &e.endpoint || field == &e.account)
                            && !e.secret.read(cx).value().is_empty()
                        {
                            e.secret.update(cx, |state, cx| state.set_value("", w, cx));
                        }
                        cx.notify();
                    }
                })
                .detach();
                input
            };
        let cred = &config.credentials;
        Self {
            endpoint: field(&cred.endpoint, false, window, cx),
            account: field(&cred.account, false, window, cx),
            secret: field("", true, window, cx),
            bucket: field(&cred.bucket, false, window, cx),
            region: field(&cred.region, false, window, cx),
            password: field("", true, window, cx),
            repeat: field("", true, window, cx),
            file: None,
            backup_preset: Preset::Recommended,
            exporting: false,
            delay: field(&config.delay_secs.to_string(), false, window, cx),
            poll: field(&config.poll_mins.to_string(), false, window, cx),
            mode: if view.restoring {
                Mode::Restore
            } else {
                Mode::Join
            },
            baseline: config.clone(),
            config,
            connected: view.connected,
            authorized: view.authorized,
            restoring: view.restoring,
            recovery: None,
            resolutions: BTreeMap::new(),
            restore: BTreeSet::new(),
            page: 0,
            first_owner: None,
            confirm_disconnect: false,
        }
    }

    // Only collect the service secret when dispatching the explicit connection request.
    fn draft(&self, cx: &App) -> Option<Config> {
        let mut config = self.config.clone();
        if !self.connected && matches!(self.mode, Mode::Join | Mode::Create) {
            let cred = &mut config.credentials;
            cred.account = self.account.read(cx).value().trim().to_owned();
            cred.endpoint = self.endpoint.read(cx).value().trim().to_owned();
            cred.region = self.region.read(cx).value().trim().to_owned();
            cred.bucket = self.bucket.read(cx).value().trim().to_owned();
        }
        if config.frequency == Frequency::Custom {
            config.delay_secs = self.delay.read(cx).value().trim().parse().ok()?;
            config.poll_mins = self.poll.read(cx).value().trim().parse().ok()?;
            if !(1..=600).contains(&config.delay_secs) || !(1..=1440).contains(&config.poll_mins) {
                return None;
            }
        }
        Some(config)
    }

    fn dirty(&self, cx: &App) -> bool {
        self.draft(cx).as_ref() != Some(&self.baseline)
            || !self.resolutions.is_empty()
            || !self.restore.is_empty()
            || self.file.is_some()
            || (self.mode == Mode::Backup && self.backup_preset != Preset::Recommended)
            || [&self.secret, &self.password, &self.repeat]
                .iter()
                .any(|input| !input.read(cx).value().is_empty())
    }
}

impl LibraryWindow {
    pub(super) fn plugin_cloud_control(
        &self,
        package: &InstalledPackage,
        cx: &mut Context<Self>,
    ) -> Option<Button> {
        let view = &self.state.cloud;
        if !view.connected
            || !view
                .rows
                .iter()
                .any(|r| r.owner == package.manifest.plugin_id && !r.blocked)
        {
            return None;
        }
        let target = super::plugin_settings_header::Installation::new(package);
        Some(
            main_style::button("plugin-cloud")
                .outline()
                .label("同步范围")
                .disabled(self.plugin_has_draft(cx) || self.saving_form())
                .on_click(cx.listener(move |v, _, w, cx| {
                    if target.matches(v) && !v.plugin_has_draft(cx) {
                        v.navigate_window(ShellPage::Cloud, w, cx);
                        if v.page == ShellPage::Cloud {
                            let mut editor = Editor::new(&v.state.cloud, false, w, cx);
                            editor.first_owner = Some(target.id.clone());
                            v.cloud_page = Some(editor);
                        }
                    }
                })),
        )
    }

    pub(super) fn cloud_status(&self) -> &'static str {
        let view = &self.state.cloud;
        if view.busy {
            "处理中"
        } else if view.error {
            "需要处理"
        } else if view.restoring {
            "等待恢复"
        } else if view.preview {
            "等待确认"
        } else if view.authorized && !view.connected {
            "已授权"
        } else if !view.connected {
            "未连接"
        } else if view.paused {
            "已暂停"
        } else {
            "已开启"
        }
    }

    pub(super) fn cloud_leave_notice(&self, cx: &App) -> Option<&'static str> {
        if self.page != ShellPage::Cloud {
            return None;
        }
        let view = &self.state.cloud;
        if !view.recovery.is_empty() {
            return Some("请先保存恢复密钥并确认。");
        }
        if self.pending.is_some() || view.busy {
            return Some(lesportal_ui::zh!("platform.busy"));
        }
        if self.cloud_page.as_ref().is_some_and(|e| e.dirty(cx)) {
            return Some("请先确认或放弃云同步页的更改。");
        }
        None
    }

    fn cloud_blocked(&self) -> bool {
        self.pending.is_some()
            || self.picking
            || !self.state.writable
            || self.state.activity.closing
            || self.exit_requested
    }

    fn cloud_busy(&self) -> bool {
        self.cloud_blocked() || self.state.cloud.busy
    }

    fn cloud_send(&mut self, action: CloudAction, cx: &mut Context<Self>) {
        if self.page == ShellPage::Cloud
            && !self.cloud_blocked()
            && (!self.state.cloud.busy
                || matches!(action, CloudAction::Pause | CloudAction::Disconnect))
        {
            self.send(Command::Cloud(action), cx);
        }
    }

    fn cloud_reset(&mut self, cx: &mut Context<Self>) {
        if !self.cloud_busy() {
            self.cloud_page = None;
            self.local_error = None;
            self.show_leave_notice = false;
            cx.notify();
        }
    }

    fn cloud_choice<T: Copy + Eq + 'static>(
        &self,
        id: impl Into<gpui_kit::ElementId>,
        title: impl Into<gpui_kit::SharedString>,
        current: T,
        choices: &'static [(T, &'static str)],
        change: impl Fn(&mut Editor, T, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        let busy = self.cloud_busy();
        let scale = self.manager.text_scale;
        design::field()
            .child(design::body(Label::new(title).whitespace_normal(), scale))
            .child(
                design::radio_group(id)
                    .selected_index(choices.iter().position(|(value, _)| *value == current))
                    .disabled(busy)
                    .children(
                        choices.iter().map(|(_, label)| {
                            design::radio_with_disabled(*label, *label, scale, busy)
                        }),
                    )
                    .on_change(cx.listener(move |v, index: &usize, window, cx| {
                        if !v.cloud_busy()
                            && let Some((value, _)) = choices.get(*index)
                            && *value != current
                            && let Some(e) = &mut v.cloud_page
                        {
                            change(e, *value, window, cx);
                            v.local_error = None;
                            cx.notify();
                        }
                    })),
            )
    }

    fn cloud_check(
        &self,
        id: impl Into<gpui_kit::ElementId>,
        label: impl Into<gpui_kit::SharedString>,
        checked: bool,
        disabled: bool,
        change: impl Fn(&mut Editor, bool) + 'static,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let label = label.into();
        design::checkbox(id)
            .accessibility_label(label.clone())
            .label(label)
            .tab_stop(true)
            .max_w_full()
            .map(|v| design::body(v, self.manager.text_scale))
            .checked(checked)
            .disabled(disabled || self.cloud_busy())
            .on_change(cx.listener(move |v, on, _, cx| {
                if !disabled
                    && !v.cloud_busy()
                    && let Some(e) = &mut v.cloud_page
                {
                    change(e, *on);
                    v.local_error = None;
                    cx.notify();
                }
            }))
            .into_any_element()
    }

    fn cloud_field(&self, label: &'static str, input: &Entity<InputState>) -> Div {
        design::field()
            .child(design::body(Label::new(label), self.manager.text_scale))
            .child(
                main_style::input(input)
                    .aria_label(label)
                    .disabled(self.cloud_busy()),
            )
    }

    fn cloud_preferences(&self, e: &Editor, cx: &mut Context<Self>) -> Div {
        let c = &e.config;
        let view = self.state.cloud.clone();
        let mut card = self.settings_card(cx)
            .child(self.platform_title("本机同步规则"))
            .child(self.cloud_choice("cloud-preset", "同步范围", c.preset, &[
                (Preset::Basic,"基础"), (Preset::Recommended,"推荐"), (Preset::Complete,"完整"), (Preset::Custom,"自定义")
            ], move |e, value, _, _| {
                if value == Preset::Custom {
                    for row in view.rows.iter().filter(|row| row.selected && !row.blocked) {
                        let inherited = e.config.rules.get(&row.owner).copied().unwrap_or(e.config.direction);
                        e.config.rules.entry(row.group.clone()).or_insert(inherited);
                    }
                }
                e.config.preset = value;
            }, cx))
            .child(self.platform_hint("基础包含外观、面板、收藏和轮盘等设置。推荐增加插件清单和支持的官方插件偏好。当前完整与推荐范围相同。自定义保留上次预览选中的分类。", cx))
            .child(self.cloud_choice("cloud-direction", "同步方向", c.direction, &[
                (Direction::Both, "双向"), (Direction::Upload, "仅上传"), (Direction::Download,"仅下载"),
            ], |e, value, _, _| e.config.direction = value, cx))
            .child(self.cloud_choice("cloud-frequency", "同步频率", c.frequency, &[
                (Frequency::Smart,"智能"), (Frequency::Fast,"快速"), (Frequency::Economy,"节省流量"),
                (Frequency::Custom,"自定义"), (Frequency::Manual,"手动"),
            ], |e, value, _, _| e.config.frequency = value, cx));
        if c.frequency == Frequency::Custom {
            card = card
                .child(self.cloud_field("本机变更后等待（1 至 600 秒）", &e.delay))
                .child(self.cloud_field("检查云端的间隔（1 至 1440 分钟）", &e.poll));
            if e.draft(cx).is_none() {
                card = card.child(design::error(
                    "请输入范围内的整数。",
                    self.manager.text_scale,
                    cx,
                ));
            }
        } else {
            card = card.child(self.platform_hint(
                match c.frequency {
                    Frequency::Smart => {
                        "本机变更后等待 10 秒。每 1 到 30 分钟检查云端，空闲越久间隔越长。"
                    }
                    Frequency::Fast => {
                        "本机变更后等待 2 秒。每分钟检查云端，可能较快用完服务商的请求额度。"
                    }
                    Frequency::Economy => "本机变更后等待 1 分钟。每 30 分钟检查云端。",
                    _ => "仅在你手动操作时同步。",
                },
                cx,
            ));
        }
        card.child(self.cloud_check(
            "cloud-pause-metered",
            "按流量计费时暂停自动同步",
            c.pause_metered,
            false,
            |e, on| e.config.pause_metered = on,
            cx,
        ))
        .child(self.cloud_check(
            "cloud-pause-games",
            "游戏运行时暂停自动同步",
            c.pause_games,
            false,
            |e, on| e.config.pause_games = on,
            cx,
        ))
        .child(self.cloud_check(
            "cloud-official",
            "新安装的官方插件沿用预设",
            c.auto_official,
            false,
            |e, on| e.config.auto_official = on,
            cx,
        ))
        .child(self.platform_hint("第三方插件和禁传数据仅保留在本机。", cx))
        .child(self.cloud_check(
            "cloud-remember",
            "在这台电脑上记住存储凭据和解锁密钥",
            c.remember,
            false,
            |e, on| e.config.remember = on,
            cx,
        ))
        .child(self.platform_hint("关闭记住后，下一次启动需要重新连接并解锁空间。", cx))
    }

    fn cloud_recovery(&self, e: &Editor, cx: &mut Context<Self>) -> Div {
        let mut card = self
            .settings_card(cx)
            .child(self.platform_title("保存恢复密钥"))
            .child(design::feedback_row(
                design::FeedbackTone::Warning,
                "忘记口令时可用它解锁对应的空间或备份。请在安全的地方单独保存，确认后这里将不再显示。",
                self.manager.text_scale,
                cx,
            ));
        if let Some(input) = &e.recovery {
            card = card
                .child(design::readonly_line(input).aria_label("恢复密钥"))
                .child(
                    design::actions().child(
                        main_style::button("cloud-saved")
                            .primary()
                            .label("已安全保存恢复密钥")
                            .disabled(self.cloud_busy())
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.cloud_send(CloudAction::DismissRecovery, cx)
                            })),
                    ),
                );
        } else {
            card = card.child(
                design::actions().child(
                    main_style::button("cloud-show-recovery")
                        .outline()
                        .label("显示恢复密钥")
                        .disabled(self.cloud_busy())
                        .on_click(cx.listener(|v, _, w, cx| {
                            if !v.cloud_busy()
                                && !v.state.cloud.recovery.is_empty()
                                && let Some(e) = &mut v.cloud_page
                            {
                                e.recovery = Some(cx.new(|cx| {
                                    let mut input = InputState::new(w, cx);
                                    input.set_value(v.state.cloud.recovery.clone(), w, cx);
                                    input
                                }));
                                cx.notify();
                            }
                        })),
                ),
            );
        }
        card
    }

    fn cloud_summary(&self, e: &Editor, cx: &mut Context<Self>) -> Div {
        let view = &self.state.cloud;
        let busy = self.cloud_busy();
        let dirty = e.dirty(cx);
        let mut header = design::actions()
            .child(design::page_title(
                Label::new("云同步"),
                self.manager.text_scale,
            ))
            .child(design::count_badge(
                self.cloud_status(),
                self.manager.text_scale,
                cx,
            ));
        let backup = e.connected && e.mode == Mode::Backup;
        if view.has_checkpoint
            && !view.restoring
            && view.recovery.is_empty()
            && !backup
            && !e.confirm_disconnect
        {
            header = header.child(
                main_style::button("cloud-checkpoint")
                    .outline()
                    .label("预览上次导入前的本机设置")
                    .disabled(busy || dirty)
                    .on_click(cx.listener(|v, _, _, cx| {
                        if v.state.cloud.has_checkpoint
                            && !v.state.cloud.restoring
                            && v.cloud_page.as_ref().is_some_and(|e| !e.dirty(cx))
                        {
                            v.cloud_send(CloudAction::ReadCheckpoint, cx);
                        }
                    })),
            );
        }
        if dirty || backup {
            header = header.child(
                main_style::button("cloud-discard")
                    .outline()
                    .label(if backup {
                        "取消备份"
                    } else if view.restoring {
                        "清空选择"
                    } else {
                        "放弃更改"
                    })
                    .disabled(busy)
                    .on_click(cx.listener(|v, _, _, cx| v.cloud_reset(cx))),
            );
        }
        let mut summary = design::group().child(header);
        if !view.status.is_empty() {
            let tone = if view.error {
                design::FeedbackTone::Error
            } else {
                design::FeedbackTone::Information
            };
            summary = summary.child(design::feedback_row(
                tone,
                view.status.clone(),
                self.manager.text_scale,
                cx,
            ));
        }
        if !self.state.writable {
            summary = summary
                .child(self.platform_hint("当前资料库只读，无法更改同步设置或恢复备份。", cx));
        }
        if view.restoring || !view.connected || !view.recovery.is_empty() || backup {
            return summary;
        }
        let provider = SERVICES
            .iter()
            .find(|(p, _)| p == &view.config.credentials.provider)
            .map_or("", |(_, label)| *label);
        let mut info = format!("已连接 {provider}");
        if let Some(time) = view.last_sync {
            let minutes = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
                .saturating_sub(time)
                / 60;
            let elapsed = match minutes {
                0 => "刚刚".to_owned(),
                1..60 => format!("{minutes} 分钟前"),
                60..1440 => format!("{} 小时前", minutes / 60),
                _ => format!("{} 天前", minutes / 1440),
            };
            info.push_str(&format!(" · 上次同步于{elapsed}"));
        }
        summary = summary.child(self.platform_hint(info, cx));
        if dirty && view.enabled && !view.paused && !view.preview {
            summary = summary.child(self.platform_hint(
                "编辑期间仍按上次确认的范围同步。需要立即停止时，请先暂停同步。",
                cx,
            ));
        }
        if e.confirm_disconnect {
            return summary
                .child(design::feedback_row(
                    design::FeedbackTone::Warning,
                    "断开将停止同步并清除本机保存的授权。已有的本机和云端数据会保留。",
                    self.manager.text_scale,
                    cx,
                ))
                .child(
                    design::actions()
                        .child(
                            main_style::button("cloud-confirm-disconnect")
                                .outline()
                                .label("确认断开")
                                .disabled(busy)
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.cloud_send(CloudAction::Disconnect, cx)
                                })),
                        )
                        .child(
                            main_style::button("cloud-cancel-disconnect")
                                .outline()
                                .label("取消")
                                .disabled(busy)
                                .on_click(cx.listener(|v, _, _, cx| {
                                    if let Some(e) = &mut v.cloud_page {
                                        e.confirm_disconnect = false;
                                        cx.notify();
                                    }
                                })),
                        ),
                );
        }
        let mut actions = design::actions().child(
            main_style::button("cloud-local-backup")
                .outline()
                .label("本地备份")
                .disabled(busy || dirty)
                .on_click(cx.listener(|v, _, _, cx| {
                    if !v.cloud_busy()
                        && let Some(e) = &mut v.cloud_page
                        && !e.dirty(cx)
                    {
                        e.mode = Mode::Backup;
                        cx.notify();
                    }
                })),
        );
        if view.enabled && !view.preview {
            actions = if view.paused {
                actions.child(
                    main_style::button("cloud-resume")
                        .outline()
                        .label("恢复前预览")
                        .disabled(busy || dirty)
                        .on_click(cx.listener(|v, _, _, cx| v.cloud_send(CloudAction::Resume, cx))),
                )
            } else {
                actions
                    .child(
                        main_style::button("cloud-sync")
                            .outline()
                            .label("立即同步")
                            .disabled(busy || dirty)
                            .on_click(
                                cx.listener(|v, _, _, cx| v.cloud_send(CloudAction::Sync, cx)),
                            ),
                    )
                    .child(
                        main_style::button("cloud-pause")
                            .outline()
                            .label("暂停同步")
                            .disabled(self.cloud_blocked())
                            .on_click(
                                cx.listener(|v, _, _, cx| v.cloud_send(CloudAction::Pause, cx)),
                            ),
                    )
            };
        }
        summary.child(
            actions.child(
                main_style::button("cloud-disconnect")
                    .outline()
                    .label("断开连接")
                    .disabled(busy)
                    .on_click(cx.listener(|v, _, _, cx| {
                        if let Some(e) = &mut v.cloud_page {
                            e.confirm_disconnect = true;
                            cx.notify();
                        }
                    })),
            ),
        )
    }

    pub(super) fn cloud_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let view = &self.state.cloud;
        if let Some(e) = self.cloud_page.as_mut()
            && e.exporting
            && !view.busy
            && self.pending.is_none()
        {
            e.exporting = false;
            if !view.error && self.local_error.is_none() {
                self.cloud_page = None;
            }
        }
        if self.cloud_page.as_ref().is_none_or(|e| {
            e.connected != view.connected
                || e.restoring != view.restoring
                || e.authorized != view.authorized
                || (view.connected && e.baseline != view.config)
        }) {
            let mut editor = Editor::new(view, self.state.official.onboarding, window, cx);
            if view.connected
                && let Some(previous) = &self.cloud_page
            {
                editor.first_owner = previous.first_owner.clone();
            }
            if view.authorized
                && !view.connected
                && let Some(previous) = &self.cloud_page
            {
                editor.mode = previous.mode;
            }
            self.cloud_page = Some(editor);
        }
        let e = self.cloud_page.as_mut().expect("cloud editor initialized");
        if view.recovery.is_empty() {
            e.recovery = None;
        }
        if !view.preview && !view.busy {
            e.resolutions.clear();
        }
        let e = self.cloud_page.as_ref().unwrap();
        let mut page = design::card_stack().child(self.cloud_summary(e, cx));
        if !view.recovery.is_empty() {
            return page.child(self.cloud_recovery(e, cx));
        }
        if view.restoring {
            return page.child(self.cloud_scope(e, cx));
        }
        if !view.connected || e.mode == Mode::Backup {
            return page.child(self.cloud_start(e, cx));
        }
        if e.confirm_disconnect {
            return page;
        }
        if e.first_owner.is_some() {
            return page
                .child(self.cloud_scope(e, cx))
                .child(self.cloud_preferences(e, cx));
        }
        page = page.child(self.cloud_preferences(e, cx));
        page.child(self.cloud_scope(e, cx))
    }
}
