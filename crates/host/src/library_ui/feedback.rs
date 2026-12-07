use super::*;
use crate::catalog::activity::{FeedbackChannel, FeedbackStatus, PermitError, SessionResult};
use crate::{library::ActivityCommand, session::Execution};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::{App, WindowBounds, WindowOptions, px, size};
use lesportal_ui::{
    Appearance, MaterialPreference, Mode, ScrollContainer, window_material_status, zh,
};
use std::{
    io,
    path::{Component as PathComponent, Path, PathBuf, Prefix},
};

fn appearance_path() -> io::Result<PathBuf> {
    Ok(std::env::current_exe()?
        .with_file_name("data")
        .join("platform")
        .join("appearance.json"))
}

type SaveRequest = (Appearance, async_channel::Sender<io::Result<()>>);

#[derive(Clone)]
pub(crate) struct AppearanceWrites(async_channel::Sender<SaveRequest>);

impl gpui_kit::Global for AppearanceWrites {}

impl AppearanceWrites {
    pub(crate) fn start() -> (Self, Option<std::thread::JoinHandle<()>>) {
        let (tx, rx) = async_channel::unbounded::<SaveRequest>();
        let worker = std::thread::Builder::new()
            .name("lesportal-appearance".into())
            .spawn(move || {
                while let Ok(mut latest) = rx.recv_blocking() {
                    while let Ok(next) = rx.try_recv() {
                        latest = next;
                    }
                    let (prefs, reply) = latest;
                    let _ = reply.try_send(save_appearance(prefs));
                }
            })
            .inspect_err(|e| {
                crate::plugin_process::host_log(format_args!(
                    "event=appearance_worker_unavailable error={e}"
                ))
            })
            .ok();
        (Self(tx), worker)
    }

    pub(crate) fn close(&self) {
        self.0.close();
    }
}

pub(crate) fn init_theme(
    writes: AppearanceWrites,
    cx: &mut App,
    ready: impl FnOnce(&mut App) + 'static,
) {
    cx.set_global(writes);
    lesportal_ui::when_appearance_ready(appearance_path().ok(), cx, ready);
}

fn save_appearance(prefs: Appearance) -> io::Result<()> {
    use std::io::Write;
    let path = appearance_path()?;
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other(lesportal_ui::zh!("feedback.missingDirectory")))?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(prefs.json().to_string().as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

pub(super) struct MaterialStrengthControls {
    pending: Option<Appearance>,
    revision: u64,
    gaussian: Entity<SliderState>,
    frosted: Entity<SliderState>,
    pub(super) editing: Option<MaterialPreference>,
}

impl MaterialStrengthControls {
    pub(super) fn new(window: &mut Window, cx: &mut Context<LibraryWindow>) -> Self {
        let mut slider = |material, min: u8, max: u8, field: fn(&mut Appearance) -> &mut u8| {
            let value = *field(&mut Appearance::current());
            let state = cx.new(|_| {
                SliderState::new()
                    .min(f32::from(min))
                    .max(f32::from(max))
                    .step(1.)
                    .default_value(f32::from(value))
            });
            cx.subscribe_in(
                &state,
                window,
                move |view, _, event: &SliderEvent, window, cx| {
                    let mut prefs = view.requested_appearance();
                    if view.page != ShellPage::Settings || prefs.material != material {
                        return;
                    }
                    match event {
                        SliderEvent::Change(_) => {
                            view.material_strength.editing = Some(material);
                            cx.notify();
                        }
                        SliderEvent::Release(value) => {
                            view.material_strength.editing = None;
                            let next = value.end().round() as u8;
                            if *field(&mut prefs) != next {
                                *field(&mut prefs) = next;
                                view.change_appearance(prefs, window, cx);
                            } else {
                                cx.notify();
                            }
                        }
                    }
                },
            )
            .detach();
            state
        };
        Self {
            gaussian: slider(
                MaterialPreference::Gaussian,
                Appearance::MIN_GAUSSIAN_SIGMA_DIP,
                Appearance::MAX_GAUSSIAN_SIGMA_DIP,
                |prefs| &mut prefs.gaussian_sigma_dip,
            ),
            frosted: slider(
                MaterialPreference::Frosted,
                Appearance::MIN_FROSTED_OPACITY_PERCENT,
                Appearance::MAX_FROSTED_OPACITY_PERCENT,
                |prefs| &mut prefs.frosted_opacity_percent,
            ),
            pending: None,
            revision: 0,
            editing: None,
        }
    }

    fn row(
        &self,
        prefs: Appearance,
        window: &mut Window,
        cx: &mut Context<LibraryWindow>,
    ) -> Option<gpui_kit::Div> {
        let (slider, label, saved) = match prefs.material {
            MaterialPreference::Solid => return None,
            MaterialPreference::Gaussian => (
                &self.gaussian,
                zh!("host.theme.gaussianStrength"),
                prefs.gaussian_sigma_dip,
            ),
            MaterialPreference::Frosted => (
                &self.frosted,
                zh!("host.theme.frostedOpacity"),
                prefs.frosted_opacity_percent,
            ),
        };
        let mut value = slider.read(cx).value().end().round() as u8;
        if self.editing != Some(prefs.material) && value != saved {
            slider.update(cx, |s, cx| s.set_value(f32::from(saved), window, cx));
            value = saved;
        }
        let display = if prefs.material == MaterialPreference::Gaussian {
            format!(zh!("host.theme.gaussianValue"), value)
        } else {
            format!(zh!("host.theme.frostedValue"), value)
        };
        let mut row = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(Label::new(label))
                    .child(Label::new(display)),
            )
            .child(
                div()
                    .w_full()
                    .max_w(px(320.))
                    .px_2()
                    .child(Slider::new(slider).accessibility_label(label)),
            );
        if prefs.material == MaterialPreference::Frosted {
            row = row.child(
                Label::new(zh!("host.theme.frostedOpacityHint"))
                    .text_size(lesportal_ui::SECONDARY_TEXT_SIZE)
                    .text_color(cx.theme().muted_foreground),
            );
        }
        Some(row)
    }
}

fn result_text(output: &Value) -> Option<&str> {
    output
        .as_str()
        .or_else(|| output.get("text").and_then(Value::as_str))
}

fn copy_feedback(window: &Window, text: &str) -> Result<(), (FeedbackStatus, &'static str)> {
    crate::desktop::copy_result(window, text).map_err(|error| match error {
        crate::desktop::CopyError::ClipboardUnavailable => {
            (FeedbackStatus::Retryable, zh!("feedback.copyFailed"))
        }
        crate::desktop::CopyError::ClearedWithoutCopy => (
            FeedbackStatus::ClearedWithoutCopy,
            zh!("feedback.copyCleared"),
        ),
        crate::desktop::CopyError::EmbeddedNul => (
            FeedbackStatus::UnsupportedText,
            zh!("feedback.copyUnsupported"),
        ),
    })
}

fn result_file(output: &Value) -> Option<PathBuf> {
    let path = Path::new(output.get("file")?.as_str()?);
    if path.is_absolute()
        && matches!(path.components().next(), Some(PathComponent::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    {
        Some(path.to_path_buf())
    } else {
        None
    }
}

fn result_body(execution: &Execution) -> String {
    match &execution.state {
        ExecutionState::Succeeded(output) => result_text(output)
            .map(String::from)
            .or_else(|| result_file(output).map(|p| p.display().to_string()))
            .unwrap_or_else(|| output.to_string()),
        other => other.label(),
    }
}

fn reveal_result_file<V: 'static>(
    path: PathBuf,
    visibility: SessionResult,
    cx: &mut Context<V>,
    failed: impl FnOnce(&mut V, &'static str) + 'static,
) {
    // Metadata can wait on a removable drive or a mapped path. Keep it off the UI thread.
    let lookup = cx.background_executor().spawn(async move {
        let usable = visibility.current() && path.is_file();
        (path, usable, visibility)
    });
    cx.spawn(async move |view, cx| {
        let (path, usable, visibility) = lookup.await;
        let _ = view.update(cx, |view, cx| {
            if let Err(reason) = reveal_checked_file(&visibility, usable, || cx.reveal_path(&path))
            {
                failed(view, reason);
                cx.notify();
            }
        });
    })
    .detach();
}

fn reveal_checked_file(
    visibility: &SessionResult,
    usable: bool,
    reveal: impl FnOnce(),
) -> Result<(), &'static str> {
    if !visibility.current() {
        return Err(zh!("feedback.historyExpired"));
    }
    if !usable {
        return Err(zh!("feedback.missing"));
    }
    reveal();
    Ok(())
}

pub(super) fn task_result(execution: &Execution, cx: &mut Context<LibraryWindow>) -> gpui_kit::Div {
    let mut row = div().flex().flex_col();
    if matches!(
        execution.state,
        ExecutionState::Succeeded(_) | ExecutionState::Failed { .. }
    ) {
        row = row
            .child(Label::new(result_body(execution)).text_size(lesportal_ui::SECONDARY_TEXT_SIZE));
    }
    if let ExecutionState::Succeeded(value) = &execution.state
        && let Some(path) = result_file(value)
        && let Some(visibility) = execution.result.clone()
    {
        row = row.child(
            Button::new("reveal-result")
                .outline()
                .label(zh!("feedback.file"))
                .on_click(cx.listener(move |_, _, _, cx| {
                    reveal_result_file(path.clone(), visibility.clone(), cx, |view, reason| {
                        view.local_error = Some(reason.into())
                    });
                })),
        );
    }
    row
}

struct ResultWindow {
    title: String,
    id: String,
    body: String,
    file: Option<PathBuf>,
    visibility: Option<SessionResult>,
    expiry_wakeup: Option<(std::time::SystemTime, gpui_kit::Task<()>)>,
}

impl ResultWindow {
    fn discard_expired(&mut self) -> bool {
        if self
            .visibility
            .as_ref()
            .is_some_and(|result| !result.current())
        {
            self.body = zh!("feedback.historyExpired").into();
            self.file = None;
            self.visibility = None;
            self.expiry_wakeup = None;
            return true;
        }
        false
    }

    fn sync_visibility(&mut self, cx: &mut Context<Self>) {
        if self.discard_expired() {
            cx.notify();
            return;
        }
        let Some(at) = self.visibility.as_ref().and_then(SessionResult::expires_at) else {
            return;
        };
        if self
            .expiry_wakeup
            .as_ref()
            .is_some_and(|(scheduled, _)| *scheduled == at)
        {
            return;
        }
        let delay = at
            .duration_since(std::time::SystemTime::now())
            .unwrap_or_default();
        self.expiry_wakeup = Some((
            at,
            cx.spawn(async move |view, cx| {
                cx.background_executor().timer(delay).await;
                let _ = view.update(cx, |view, cx| {
                    view.expiry_wakeup = None;
                    view.sync_visibility(cx);
                });
            }),
        ));
    }
}

impl Render for ResultWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.discard_expired();
        let mut content = div()
            .id("result-scroll")
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_5()
            .text_color(cx.theme().foreground)
            .child(Label::new(self.title.clone()).text_lg())
            .child(Label::new(self.body.clone()))
            .child(
                Label::new(format!(zh!("feedback.id"), self.id))
                    .text_size(lesportal_ui::SECONDARY_TEXT_SIZE)
                    .text_color(cx.theme().muted_foreground),
            );
        if self.file.is_some() {
            content = content.child(
                Button::new("result-file")
                    .outline()
                    .label(zh!("feedback.file"))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if let (Some(path), Some(visibility)) = (&view.file, &view.visibility) {
                            reveal_result_file(
                                path.clone(),
                                visibility.clone(),
                                cx,
                                |view, reason| {
                                    view.body = reason.into();
                                    view.file = None;
                                },
                            );
                        }
                    })),
            );
        }
        ScrollContainer::vertical(content)
    }
}

impl LibraryWindow {
    fn requested_appearance(&self) -> Appearance {
        self.material_strength
            .pending
            .unwrap_or_else(Appearance::current)
    }

    pub(super) fn presentation_settings(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let prefs = self.requested_appearance();
        let mut themes = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(Label::new(zh!("host.theme.mode")));
        for (i, (mode, label)) in [
            (Mode::System, zh!("theme.system")),
            (Mode::Light, zh!("theme.light")),
            (Mode::Dark, zh!("theme.dark")),
        ]
        .into_iter()
        .enumerate()
        {
            themes = themes.child(
                Button::new(("theme", i))
                    .outline()
                    .selected(prefs.mode == mode)
                    .toggled(prefs.mode == mode)
                    .label(label)
                    .on_click(cx.listener(move |v, _, window, cx| {
                        v.change_appearance(
                            Appearance {
                                mode,
                                ..v.requested_appearance()
                            },
                            window,
                            cx,
                        )
                    })),
            );
        }
        let mut materials = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(Label::new(zh!("host.theme.material")));
        for (i, (material, label)) in [
            (MaterialPreference::Solid, zh!("host.theme.solid")),
            (MaterialPreference::Frosted, zh!("host.theme.frosted")),
            (MaterialPreference::Gaussian, zh!("host.theme.gaussian")),
        ]
        .into_iter()
        .enumerate()
        {
            materials = materials.child(
                Button::new(("window-material", i))
                    .outline()
                    .selected(prefs.material == material)
                    .toggled(prefs.material == material)
                    .label(label)
                    .on_click(cx.listener(move |v, _, window, cx| {
                        v.material_strength.editing = None;
                        v.change_appearance(
                            Appearance {
                                material,
                                ..v.requested_appearance()
                            },
                            window,
                            cx,
                        );
                    })),
            );
        }
        let status = window_material_status(window);
        let mut content = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(Label::new(zh!("theme.title")).text_lg())
            .child(themes)
            .child(materials)
            .children(self.material_strength.row(prefs, window, cx))
            .child(Label::new(format!(
                zh!("host.theme.currentEffect"),
                status.label()
            )));
        if let Some(reason) = status.reason() {
            content = content.child(
                Label::new(reason)
                    .text_size(lesportal_ui::SECONDARY_TEXT_SIZE)
                    .text_color(cx.theme().muted_foreground),
            );
        }
        content
    }

    fn change_appearance(
        &mut self,
        prefs: Appearance,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.material_strength.revision.wrapping_add(1);
        let (reply, saved) = async_channel::bounded(1);
        if cx
            .global::<AppearanceWrites>()
            .0
            .try_send((prefs, reply))
            .is_err()
        {
            self.local_error = Some(zh!("theme.saveFailed").into());
            cx.notify();
            return;
        }
        self.material_strength.revision = id;
        self.material_strength.pending = Some(prefs);
        cx.spawn_in(window, async move |view, cx| {
            let result = saved.recv().await;
            let _ = cx.update(|window, app| {
                view.update(app, |view, cx| {
                    if view.material_strength.revision != id {
                        return;
                    }
                    view.material_strength.pending = None;
                    match result {
                        Ok(Ok(())) => {
                            prefs.apply(cx);
                            window.refresh();
                        }
                        Ok(Err(e)) => {
                            view.local_error = Some(format!("{} · {e}", zh!("theme.saveFailed")))
                        }
                        Err(_) => view.local_error = Some(zh!("theme.saveFailed").into()),
                    }
                    cx.notify();
                })
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn feedback_settings(
        &self,
        package: &InstalledPackage,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let plugin = &package.manifest.plugin_id;
        let pref = self.state.activity.prefs.get(plugin);
        let mode = pref.map_or("auto", |p| p.feedback.as_str());
        let notify = self.state.activity.notifications_enabled(plugin);
        let mut row = div().flex().flex_wrap().items_center().gap_2();
        for (i, (value, title)) in [
            ("auto", zh!("feedback.auto")),
            ("task", zh!("feedback.task")),
            ("window", zh!("feedback.window")),
            ("copy", zh!("feedback.copy")),
        ]
        .into_iter()
        .enumerate()
        {
            let plugin = plugin.clone();
            let hash = package.content_hash.clone();
            let source = package.source.clone();
            row = row.child(
                Button::new(("feedback-mode", i))
                    .outline()
                    .selected(mode == value)
                    .toggled(mode == value)
                    .label(title)
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.send(
                            Command::Activity(ActivityCommand::FeedbackMode {
                                plugin: plugin.clone(),
                                hash: hash.clone(),
                                source: source.clone(),
                                mode: value.into(),
                            }),
                            cx,
                        )
                    })),
            );
        }
        let plugin = plugin.clone();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(Label::new(zh!("feedback.title")))
            .child(row)
            .child(
                Label::new(zh!("feedback.copyScope")).text_size(lesportal_ui::SECONDARY_TEXT_SIZE),
            )
            .child(
                Button::new("feedback-notify")
                    .outline()
                    .selected(notify)
                    .toggled(notify)
                    .label(zh!("feedback.notify"))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.send(
                            Command::Activity(ActivityCommand::FeedbackNotify {
                                plugin: plugin.clone(),
                                notify: !notify,
                            }),
                            cx,
                        )
                    })),
            )
    }

    pub(super) fn retry_feedback(
        &mut self,
        plugin: &str,
        id: &str,
        channel: FeedbackChannel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = (id.to_owned(), channel);
        if self.feedback_retried.contains(&key) || !self.feedback_loading.insert(key.clone()) {
            return;
        }
        let (reply, receiver) = async_channel::bounded(1);
        if self
            .commands
            .send(Command::Activity(ActivityCommand::PrepareFeedback {
                plugin: plugin.to_owned(),
                id: id.to_owned(),
                channel,
                reply,
            }))
            .is_err()
        {
            self.feedback_loading.remove(&key);
            self.local_error = Some(zh!("palette.disconnected").into());
        } else {
            cx.spawn_in(window, async move |view, cx| {
                let task = receiver
                    .recv()
                    .await
                    .unwrap_or_else(|_| Err(zh!("palette.disconnected").into()));
                let _ = cx.update(|window, app| {
                    view.update(app, |view, cx| {
                        view.feedback_loading.remove(&key);
                        if !view.state.activity.closing {
                            match task {
                                Ok((task, permit)) => {
                                    if !permit.try_retry(channel, || {
                                        view.send_feedback_retry(task, channel, window, cx)
                                    }) {
                                        view.local_error =
                                            Some(zh!("feedback.retryChanged").into());
                                    }
                                }
                                Err(reason) => view.local_error = Some(reason),
                            }
                        }
                        cx.notify();
                    })
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn send_feedback_retry(
        &mut self,
        task: crate::catalog::activity::TaskRow,
        channel: FeedbackChannel,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let id = task.id.as_str();
        let key = (id.to_owned(), channel);
        let title = format!("{} / {}", task.plugin, task.action);
        let live = || {
            self.state
                .sessions
                .get(&task.plugin)
                .into_iter()
                .flat_map(|s| &s.executions)
                .chain(self.state.previous.get(&task.plugin).into_iter().flatten())
                .find(|e| e.id == id && e.result_current() && task.session_feedback_current())
        };
        let saved = || {
            task.saved_feedback
                .as_deref()
                .filter(|_| task.detail_current())
                .and_then(|text| serde_json::from_str::<Value>(text).ok())
        };
        let result = match channel {
            FeedbackChannel::Copy if task.channel_failed(channel) => {
                let retained;
                let output = if let Some(Execution {
                    state: ExecutionState::Succeeded(value),
                    ..
                }) = live()
                {
                    Some(value.as_ref())
                } else {
                    retained = saved();
                    retained.as_ref()
                };
                let Some(text) = output.and_then(result_text) else {
                    self.local_error = Some(zh!("feedback.copyExpired").into());
                    return;
                };
                copy_feedback(window, text)
            }
            FeedbackChannel::Window if task.window_failed => if let Some(output) = live() {
                show_feedback_window(&title, output, cx)
            } else if let Some(saved) = saved() {
                let result = ResultWindow {
                    title: title.clone(),
                    id: id.to_owned(),
                    body: result_text(&saved)
                        .map(str::to_owned)
                        .unwrap_or_else(|| saved.to_string()),
                    file: result_file(&saved),
                    visibility: task.visibility.clone(),
                    expiry_wakeup: None,
                };
                open_feedback_window(result, cx)
            } else if task.code.is_some() {
                open_feedback_window(
                    ResultWindow {
                        title: title.clone(),
                        id: id.to_owned(),
                        body: format!(
                            "{} · {}",
                            task.status,
                            task.code.as_deref().unwrap_or_default()
                        ),
                        file: None,
                        visibility: None,
                        expiry_wakeup: None,
                    },
                    cx,
                )
            } else {
                self.local_error = Some(zh!("feedback.expiredResult").into());
                cx.notify();
                return;
            }
            .then_some(())
            .ok_or((FeedbackStatus::Retryable, zh!("feedback.windowFailed"))),
            FeedbackChannel::Notification if task.notification_failed => self
                .desktop
                .as_ref()
                .is_some_and(|desktop| {
                    desktop.show_notification(
                        &title,
                        &format!("{} · {}", task.status, format_args!(zh!("feedback.id"), id)),
                    )
                })
                .then_some(())
                .ok_or((FeedbackStatus::Retryable, zh!("feedback.unavailable"))),
            _ => return,
        };
        let status = match result {
            Ok(()) => FeedbackStatus::NoFailure,
            Err((status, reason)) => {
                self.local_error = Some(reason.into());
                status
            }
        };
        if !status.retryable() {
            self.feedback_retried.insert(key);
        }
        if (!status.retryable() || (channel == FeedbackChannel::Copy && status != task.copy_status))
            && self
                .commands
                .send(Command::FeedbackOutcome {
                    execution: id.into(),
                    channel,
                    status,
                })
                .is_err()
        {
            self.local_error = Some(zh!("palette.disconnected").into());
        }
        cx.notify();
    }

    pub(super) fn present_results(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.feedback_through;
        for item in self
            .state
            .activity
            .feedback
            .iter()
            .filter(|f| f.sequence > before)
            // Acknowledging only this prefix schedules another snapshot for the remainder.
            .take(8)
        {
            let plugin = &item.plugin;
            let e = &item.execution;
            let notify = self.state.activity.notifications_enabled(plugin);
            let pkg = self
                .state
                .packages
                .iter()
                .find(|p| p.manifest.plugin_id == *plugin);
            // A delayed output cannot inherit copy/window grants of a new installation.
            let same_package = pkg.map(|p| (&p.content_hash, &p.source))
                == item
                    .plan
                    .package_scope
                    .as_ref()
                    .map(|(hash, source)| (hash, source));
            let action = pkg.and_then(|p| {
                p.manifest
                    .actions
                    .iter()
                    .find(|a| a.action_id == e.action_id)
            });
            let title = pkg
                .zip(action)
                .map(|(p, a)| {
                    format!(
                        zh!("feedback.plugin"),
                        p.manifest.name,
                        p.manifest.action_title(a)
                    )
                })
                .unwrap_or_else(|| format!(zh!("feedback.plugin"), plugin, e.action_id));
            let mode = self.state.activity.feedback_mode(plugin, action);
            if !same_package {
                self.local_error = Some(zh!("feedback.sourceChanged").into());
                self.feedback_through = item.sequence;
                continue;
            }
            let presented = item.plan.permit.present(|access| {
                if let ExecutionState::Succeeded(value) = &e.state
                    && e.result_current()
                    && access.copy
                    && mode == "copy"
                    && item.plan.mode == "copy"
                    && let Some(text) = result_text(value)
                    && let Err((status, reason)) = copy_feedback(window, text)
                {
                    self.local_error = Some(reason.into());
                    let _ = self.commands.send(Command::FeedbackOutcome {
                        execution: e.id.clone(),
                        channel: FeedbackChannel::Copy,
                        status,
                    });
                }
                let window_permitted =
                    if action.and_then(|a| a.feedback.as_deref()) == Some("window") {
                        access.declared_window
                    } else {
                        access.window
                    };
                if mode == "window"
                    && item.plan.mode == "window"
                    && window_permitted
                    && e.result_current()
                {
                    if (self.state.activity.closing && !self.state.activity.choosing_exit)
                        || !show_feedback_window(&title, e, cx)
                    {
                        self.local_error = Some(zh!("feedback.windowFailed").into());
                        let _ = self.commands.send(Command::FeedbackOutcome {
                            execution: e.id.clone(),
                            channel: FeedbackChannel::Window,
                            status: FeedbackStatus::Retryable,
                        });
                    }
                }
                if item.plan.notify && access.notification && notify {
                    let status = match &e.state {
                        ExecutionState::Failed { code, .. } => {
                            format!(lesportal_ui::zh!("feedback.errorCode"), code = code)
                        }
                        state => state.label(),
                    };
                    if !self.desktop.as_ref().is_some_and(|desktop| {
                        desktop.show_notification(
                            &title,
                            &format!("{status} · {}", format_args!(zh!("feedback.id"), e.id)),
                        )
                    }) {
                        self.local_error = Some(zh!("feedback.unavailable").into());
                        let _ = self.commands.send(Command::FeedbackOutcome {
                            execution: e.id.clone(),
                            channel: FeedbackChannel::Notification,
                            status: FeedbackStatus::Retryable,
                        });
                    }
                }
            });
            if presented == Err(PermitError::Updating) {
                // A settings/upgrade commit is in progress. Its next published snapshot
                // will revisit this untouched item, preserving the exit feedback barrier.
                break;
            }
            self.feedback_through = item.sequence;
        }
        if self.feedback_through != before {
            let _ = self
                .commands
                .send(Command::FeedbackPresented(self.feedback_through));
        }
        self.feedback_retried.retain(|(id, channel)| {
            self.state
                .activity
                .tasks
                .iter()
                .any(|t| t.id == *id && t.channel_failed(*channel))
        });
    }
}

fn show_feedback_window(
    title: &str,
    execution: &Execution,
    cx: &mut Context<LibraryWindow>,
) -> bool {
    let result = ResultWindow {
        title: title.into(),
        id: execution.id.clone(),
        body: result_body(execution),
        file: match &execution.state {
            ExecutionState::Succeeded(value) => result_file(value),
            _ => None,
        },
        visibility: execution.result.clone(),
        expiry_wakeup: None,
    };
    open_feedback_window(result, cx)
}

fn open_feedback_window(mut result: ResultWindow, cx: &mut Context<LibraryWindow>) -> bool {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(size(px(540.), px(320.)), cx)),
        ..Default::default()
    };
    let owner = cx.entity();
    lesportal_ui::open_window(zh!("feedback.result"), options, cx, move |_, cx| {
        cx.new(|cx| {
            cx.observe(&owner, |view: &mut ResultWindow, _, cx| {
                view.sync_visibility(cx)
            })
            .detach();
            result.sync_visibility(cx);
            result
        })
    })
    .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{Catalog, activity::PolicyChange};

    #[test]
    fn open_results_and_history_snapshots_follow_revocation()
    -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        const PLUGIN: &str = "org.lesportal.example";
        let root = tempfile::tempdir()?;
        let catalog = Catalog::open(root.path())?;
        let db = catalog.connection()?;
        let hash = "0".repeat(64);
        let manifest =
            include_bytes!("../../../../examples/process-plugin/package/manifest.json").as_slice();
        db.execute("INSERT INTO installations(plugin_id,manifest,content_hash,source) VALUES(?1,?2,?3,'local')", rusqlite::params![PLUGIN, manifest, hash])?;
        let packages = catalog.list()?;
        let policy = |days| {
            catalog.set_activity_policy(PLUGIN, &hash, "local", &PolicyChange::Retention(days))
        };
        let mut connection = None;
        let mut submit = || {
            let id = uuid::Uuid::new_v4().to_string();
            let (_, lifetime) = catalog.record_submission(
                &mut connection,
                PLUGIN,
                &packages[0].manifest.actions[0],
                &id,
                &id,
                None,
                None,
                &serde_json::json!({}),
            )?;
            Ok::<_, String>((id, lifetime))
        };
        let window = |lifetime| ResultWindow {
            title: "fixture".into(),
            id: "fixture".into(),
            body: "synthetic result".into(),
            file: Some(root.path().join("synthetic.txt")),
            visibility: Some(lifetime),
            expiry_wakeup: None,
        };
        let assert_hidden = |mut view: ResultWindow| {
            assert!(view.discard_expired());
            assert_eq!(view.body, zh!("feedback.historyExpired"));
            assert!(view.file.is_none());
        };
        policy(7)?;
        let (id, lifetime) = submit()?;
        db.execute("UPDATE task_history SET window_failed=1, detail_output='{\"text\":\"synthetic result\"}' WHERE id=?1", [&id])?;
        let mut live_window = window(lifetime);
        let checked_file = live_window.visibility.clone().unwrap();
        let reveals = std::cell::Cell::new(0);
        assert!(reveal_checked_file(&checked_file, true, || reveals.set(1)).is_ok());
        assert_eq!(reveals.get(), 1);
        assert!(!live_window.discard_expired());
        let (retry, _) = catalog.feedback_task(PLUGIN, &id, FeedbackChannel::Window)?;
        assert!(retry.saved_feedback.is_some());
        let saved_window = window(retry.visibility.unwrap());
        let mut history = catalog.task_rows(Some(PLUGIN))?.pop().unwrap();
        assert!(history.detail.is_none());
        Catalog::load_task_detail(&db, &mut history)?;
        assert!(history.detail.is_some() && history.detail_current());
        policy(0)?;
        policy(7)?;
        // A successful metadata lookup completed before the policy change, but its
        // UI callback runs afterwards. The old path must never reach Explorer.
        assert_eq!(
            reveal_checked_file(&checked_file, true, || panic!("expired reveal")),
            Err(zh!("feedback.historyExpired"))
        );
        assert_hidden(live_window);
        assert_hidden(saved_window);
        assert!(!history.detail_current());

        let (id, _) = submit()?;
        db.execute(
            "UPDATE task_history SET window_failed=1,expires=unixepoch()-1 WHERE id=?1",
            [&id],
        )?;
        let (expired, _) = catalog.feedback_task(PLUGIN, &id, FeedbackChannel::Window)?;
        assert_hidden(window(expired.visibility.unwrap()));

        policy(0)?;
        let (_, lifetime) = submit()?;
        let session_window = window(lifetime);
        let session_row = catalog.task_rows(Some(PLUGIN))?.remove(0);
        assert!(session_row.session_feedback_current());
        catalog.clear_history(PLUGIN, Default::default())?;
        assert!(!session_row.session_feedback_current());
        assert_hidden(session_window);

        let (_, lifetime) = submit()?;
        let removed_window = window(lifetime);
        catalog.begin_uninstall(PLUGIN, true)?;
        catalog.uninstall(PLUGIN, true)?;
        assert_hidden(removed_window);
        Ok(())
    }
}
