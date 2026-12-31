mod tasks;
use super::activity::{failure_text, task_names};
use super::*;
use crate::catalog::activity::{FeedbackChannel, FeedbackStatus, PermitError, SessionResult};
use crate::main_style;
use crate::{library::ActivityCommand, session::Execution};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::{App, KeyDownEvent, WindowBounds, WindowOptions, assets::IconName, px, size};
use lesportal_ui::{Appearance, MaterialPreference, ScrollContainer, design, zh};
use std::{
    io,
    path::{Component as PathComponent, Path, PathBuf, Prefix},
};
pub(super) use tasks::TaskFeedback;

fn appearance_path() -> io::Result<PathBuf> {
    crate::installation::appearance_file()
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

    pub(super) fn control(
        &self,
        prefs: Appearance,
        window: &mut Window,
        cx: &mut Context<LibraryWindow>,
    ) -> Option<(&'static str, Slider, String)> {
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
        Some((label, design::slider(slider, label), display))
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

fn output_summary(output: &Value) -> String {
    if let Some(text) = result_text(output) {
        return text.to_owned();
    }
    if let Some(path) = result_file(output)
        && let Some(name) = path.file_name()
    {
        return name.to_string_lossy().into_owned();
    }
    match output.get("outcome").and_then(Value::as_str) {
        Some("saved") => zh!("result.saved"),
        Some("copied") => zh!("result.copied"),
        Some("pinned") => zh!("result.pinned"),
        Some("pasteSent") => zh!("result.pasted"),
        Some("clipboardChanged") => zh!("hint.clipboardChanged"),
        Some("copiedForManualPaste") => zh!("hint.paste"),
        _ => zh!("result.done"),
    }
    .into()
}

fn result_body(execution: &Execution) -> String {
    match &execution.state {
        ExecutionState::Succeeded(output) => output_summary(output),
        ExecutionState::Failed { code, .. } => failure_text(code).into(),
        other => other.label(),
    }
}

#[derive(Default)]
struct Reveal {
    pending: Option<Arc<()>>,
    unavailable: bool,
}

impl Reveal {
    fn label(&self) -> &'static str {
        if self.unavailable {
            zh!("host.task.retryReveal")
        } else {
            zh!("feedback.file")
        }
    }

    fn message(&self, scale: f32, cx: &App) -> Option<gpui_kit::Div> {
        self.unavailable.then(|| {
            design::feedback_row(
                design::FeedbackTone::Error,
                zh!("host.task.revealUnavailable"),
                scale,
                cx,
            )
        })
    }

    fn start<V: 'static>(
        &mut self,
        id: String,
        path: PathBuf,
        visibility: SessionResult,
        cx: &mut Context<V>,
        owner: impl Fn(&mut V) -> Option<&mut Reveal> + 'static,
    ) {
        if self.pending.is_some() || !visibility.current() {
            return;
        }
        // A fresh token also invalidates a slow lookup if the same result is
        // collapsed, reopened, or displayed again after leaving this page.
        let request = Arc::new(());
        self.pending = Some(request.clone());
        cx.notify();
        let lookup = cx.background_executor().spawn(async move {
            let usable = visibility.current() && path.is_file();
            (path, usable, visibility)
        });
        cx.spawn(async move |view, cx| {
            let (path, usable, visibility) = lookup.await;
            let _ = view.update(cx, |view, cx| {
                let Some(state) = owner(view) else {
                    cx.notify();
                    return;
                };
                if !state
                    .pending
                    .as_ref()
                    .is_some_and(|active| Arc::ptr_eq(active, &request))
                {
                    return;
                }
                state.pending = None;
                state.unavailable =
                    reveal_checked_file(&visibility, usable, || cx.reveal_path(&path)).is_err();
                if state.unavailable {
                    crate::platform_log::record("reveal_result_file", Some(&id), None);
                }
                cx.notify();
            });
        })
        .detach();
    }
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

impl LibraryWindow {
    fn owns_result(&self, id: &str) -> bool {
        self.page == ShellPage::Tasks
            && !self.exit_requested
            && !self.state.activity.closing
            && self.task_feedback.expanded(id)
            && self
                .state
                .activity
                .tasks
                .iter()
                .any(|task| task.id == id && task.session_feedback_current())
    }

    pub(super) fn task_result(
        &self,
        execution: &Execution,
        scale: f32,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let mut row = design::field().child(
            design::auxiliary(Label::new(result_body(execution)), scale).whitespace_normal(),
        );
        if let ExecutionState::Succeeded(value) = &execution.state
            && let Some(path) = result_file(value)
            && let Some(visibility) = execution.result.clone()
        {
            let id = execution.id.clone();
            let reveal = &self.task_feedback.reveal;
            row = row.children(reveal.message(scale, cx)).child(
                main_style::button("reveal-result")
                    .outline()
                    .disabled(reveal.pending.is_some())
                    .label(reveal.label())
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if !view.owns_result(&id) {
                            return;
                        }
                        let execution = id.clone();
                        view.task_feedback.reveal.start(
                            id.clone(),
                            path.clone(),
                            visibility.clone(),
                            cx,
                            move |v| {
                                v.owns_result(&execution)
                                    .then_some(&mut v.task_feedback.reveal)
                            },
                        );
                    })),
            );
        }
        row
    }
}
struct ResultWindow {
    title: String,
    id: String,
    body: String,
    file: Option<PathBuf>,
    visibility: Option<SessionResult>,
    reveal: Reveal,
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
            self.reveal = Reveal::default();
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.discard_expired();
        let scale = lesportal_ui::system_text_scale();
        // This window is prepared hidden. Give Esc a local target without
        // activating the native window before the result permit is rechecked.
        let focus = window.use_keyed_state("result-focus", cx, |w, cx| {
            let focus = cx.focus_handle();
            focus.focus(w, cx);
            focus
        });
        let title = self.title.clone();
        let label = design::emphasized_auxiliary(div().w_full().min_w_0(), scale)
            .id("result-title")
            .truncate()
            .text_ellipsis_middle()
            .child(title.clone())
            .tooltip(move |w, cx| design::tooltip(title.clone(), w, cx));
        let mut header = design::inline_row().flex_none().child(
            div()
                .flex_1()
                .min_w_0()
                .child(lesportal_ui::floating_header(label, window, cx)),
        );
        if self.file.is_some() && self.visibility.is_some() {
            let label = self.reveal.label();
            let locate = if window.viewport_size().width < px(360.) * scale {
                design::icon_button("result-file")
                    .icon(lesportal_ui::kit_icon(IconName::FolderSearch))
                    .accessibility_label(label)
                    .tooltip(label)
            } else {
                design::tool_button("result-file").ghost().label(label)
            };
            header = header.child(
                locate
                    .tab_stop(true)
                    .disabled(self.reveal.pending.is_some())
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if view.discard_expired() {
                            cx.notify();
                            return;
                        }
                        if let (Some(path), Some(visibility)) = (&view.file, &view.visibility) {
                            view.reveal.start(
                                view.id.clone(),
                                path.clone(),
                                visibility.clone(),
                                cx,
                                |v| (!v.discard_expired()).then_some(&mut v.reveal),
                            );
                        }
                    })),
            );
        }
        let close = design::icon_button("result-close")
            .icon(lesportal_ui::kit_icon(IconName::Close))
            .accessibility_label("关闭结果窗口")
            .tooltip("关闭结果窗口  Esc")
            .tab_stop(true)
            .on_click(|_, window, _| window.remove_window());
        let page = design::compact_field()
            .id("result-view")
            .track_focus(focus.read(cx))
            .on_key_down(|event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
                    cx.stop_propagation();
                    window.prevent_default();
                    if !event.is_held {
                        window.remove_window();
                    }
                }
            })
            .size_full()
            .min_h_0()
            .p(design::COMPACT_PADDING)
            .child(header.child(close))
            .text_color(cx.theme().foreground);
        let content = design::group()
            .id("result-scroll")
            .flex_1()
            .min_h_0()
            .mr(-design::COMPACT_PADDING)
            .children(self.reveal.message(scale, cx));
        let body = design::body(Label::new(self.body.clone()), scale)
            .whitespace_normal()
            .flex_none();
        page.child(ScrollContainer::vertical(content.child(body)).with_subtle_scrollbar())
    }
}

impl LibraryWindow {
    pub(super) fn requested_appearance(&self) -> Appearance {
        self.material_strength
            .pending
            .unwrap_or_else(Appearance::current)
    }

    pub(super) fn change_appearance(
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
            crate::platform_log::record("appearance_queue", None, None);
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
                            if view.local_error.as_deref() == Some(zh!("theme.saveFailed")) {
                                view.local_error = None;
                            }
                            prefs.apply(cx);
                            let _ = view.commands.send(Command::AppearanceSaved);
                            window.refresh();
                        }
                        failure => {
                            let code = failure
                                .ok()
                                .and_then(Result::err)
                                .and_then(|e| e.raw_os_error());
                            crate::platform_log::record("appearance_save", None, code);
                            if view.page == ShellPage::Settings {
                                view.local_error = Some(zh!("theme.saveFailed").into());
                            } else {
                                topmost_hint::attention(
                                    topmost_hint::HintKey::Appearance,
                                    zh!("theme.saveFailed"),
                                    None,
                                );
                            }
                        }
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
        let mut row = design::filters();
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
                design::filter_button(("feedback-mode", i), mode == value, cx)
                    .label(title)
                    .disabled(self.pending.is_some())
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
        design::field()
            .child(design::section_title(
                zh!("feedback.title"),
                self.manager.text_scale,
            ))
            .child(row)
            .child(design::muted(
                zh!("feedback.copyScope"),
                self.manager.text_scale,
                cx,
            ))
            .child(
                main_style::button("feedback-notify")
                    .outline()
                    .selected(notify)
                    .toggled(notify)
                    .label(zh!("feedback.notify"))
                    .disabled(self.pending.is_some())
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

    fn retry_error(
        &mut self,
        scope: &Arc<()>,
        id: &str,
        channel: FeedbackChannel,
        reason: impl Into<String>,
    ) {
        if self.page == ShellPage::Tasks
            && Arc::ptr_eq(scope, &self.task_feedback.scope)
            && self.state.activity.tasks.iter().any(|task| task.id == id)
        {
            self.task_feedback.retry_failed(id, channel, reason.into());
        } else {
            topmost_hint::attention(
                topmost_hint::HintKey::Retry(id.into(), channel),
                zh!("hint.feedbackRetry"),
                Some(id),
            );
        }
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
        let scope = self.task_feedback.scope.clone();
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
            crate::platform_log::record("feedback_request", Some(id), None);
            self.retry_error(&scope, id, channel, zh!("palette.disconnected"));
        } else {
            cx.spawn_in(window, async move |view, cx| {
                let task = receiver.recv().await.unwrap_or_else(|_| {
                    crate::platform_log::record("feedback_reply", Some(&key.0), None);
                    Err(zh!("palette.disconnected").into())
                });
                let _ = cx.update(|window, app| {
                    view.update(app, |view, cx| {
                        view.feedback_loading.remove(&key);
                        if !view.state.activity.closing {
                            match task {
                                Ok((task, permit)) => {
                                    if !permit.try_retry(channel, || {
                                        view.send_feedback_retry(
                                            task,
                                            channel,
                                            permit.clone(),
                                            scope.clone(),
                                            window,
                                            cx,
                                        )
                                    }) {
                                        crate::platform_log::record(
                                            "feedback_changed",
                                            Some(&key.0),
                                            None,
                                        );
                                        view.retry_error(
                                            &scope,
                                            &key.0,
                                            channel,
                                            zh!("feedback.retryChanged"),
                                        );
                                    }
                                }
                                Err(reason) => view.retry_error(&scope, &key.0, channel, reason),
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
        permit: crate::catalog::activity::FeedbackPermit,
        scope: Arc<()>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let id = task.id.as_str();
        let title = task_names(&self.state, &task.plugin, &task.action);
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
                    crate::platform_log::record("feedback_copy_expired", Some(id), None);
                    self.retry_error(&scope, id, channel, zh!("feedback.copyExpired"));
                    return;
                };
                copy_feedback(window, text)
            }
            FeedbackChannel::Window if task.window_failed => {
                let result = if let Some(output) = live() {
                    feedback_result(&title, output)
                } else if let Some(saved) = saved() {
                    ResultWindow {
                        title,
                        id: id.to_owned(),
                        body: output_summary(&saved),
                        file: result_file(&saved),
                        visibility: task.visibility.clone(),
                        reveal: Reveal::default(),
                        expiry_wakeup: None,
                    }
                } else if let Some(code) = &task.code {
                    ResultWindow {
                        title,
                        id: id.to_owned(),
                        body: failure_text(code).into(),
                        file: None,
                        visibility: None,
                        reveal: Reveal::default(),
                        expiry_wakeup: None,
                    }
                } else {
                    crate::platform_log::record("feedback_window_expired", Some(id), None);
                    self.retry_error(&scope, id, channel, zh!("feedback.expiredResult"));
                    cx.notify();
                    return;
                };
                let id = id.to_owned();
                self.feedback_loading.insert((id.clone(), channel));
                let opening = open_feedback_window(result, cx);
                cx.spawn(async move |view, cx| {
                    let mut ready = opening.await.ok().map(|(handle, _)| handle);
                    let _ = view.update(cx, |view, cx| {
                        view.feedback_loading.remove(&(id.clone(), channel));
                        if !view.state.activity.closing
                            && !permit.try_retry(channel, || {
                                let result = reveal_feedback(&mut ready, cx).then_some(()).ok_or((
                                    FeedbackStatus::Retryable,
                                    zh!("feedback.windowFailed"),
                                ));
                                view.finish_feedback_retry(&scope, &task, channel, result, cx);
                            })
                        {
                            view.retry_error(&scope, &id, channel, zh!("feedback.retryChanged"));
                        }
                        cx.notify();
                    });
                    if let Some(handle) = ready {
                        let _ = handle.update(cx, |_, w, _| w.remove_window());
                    }
                })
                .detach();
                return;
            }
            FeedbackChannel::Notification if task.notification_failed => self
                .desktop
                .as_ref()
                .is_some_and(|desktop| {
                    desktop.show_notification(
                        &title,
                        task.code
                            .as_deref()
                            .map(failure_text)
                            .unwrap_or(&task.status),
                    )
                })
                .then_some(())
                .ok_or((FeedbackStatus::Retryable, zh!("feedback.unavailable"))),
            _ => return,
        };
        self.finish_feedback_retry(&scope, &task, channel, result, cx);
    }

    fn finish_feedback_retry(
        &mut self,
        scope: &Arc<()>,
        task: &crate::catalog::activity::TaskRow,
        channel: FeedbackChannel,
        result: Result<(), (FeedbackStatus, &'static str)>,
        cx: &mut Context<Self>,
    ) {
        let id = task.id.as_str();
        let key = (id.to_owned(), channel);
        let status = match result {
            Ok(()) => {
                if Arc::ptr_eq(scope, &self.task_feedback.scope) {
                    self.task_feedback.retry_succeeded(id, channel);
                }
                FeedbackStatus::NoFailure
            }
            Err((status, reason)) => {
                crate::platform_log::record("feedback_retry", Some(id), None);
                self.retry_error(scope, id, channel, reason);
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
            crate::platform_log::record("feedback_outcome", Some(id), None);
            self.retry_error(scope, id, channel, zh!("palette.disconnected"));
        }
        cx.notify();
    }

    pub(super) fn present_results(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.task_feedback.retain_visible(&self.state);
        if !self.opening_feedback {
            self.present_ready_results(None, window, cx);
        }
    }

    // A result window is created hidden. Recheck the current package, permit and
    // result immediately before showing it, without holding the permit across await.
    fn present_ready_results(
        &mut self,
        mut ready: Option<(u64, Option<gpui_kit::AnyWindowHandle>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut opening = None;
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
            let title = task_names(&self.state, plugin, &e.action_id);
            let mode = self.state.activity.feedback_mode(plugin, action);
            if !same_package {
                crate::platform_log::record("feedback_source_changed", Some(&e.id), None);
                self.feedback_through = item.sequence;
                continue;
            }
            // An inline failure can still be waiting for its first frame. Its owner
            // will either confirm presentation or arrange a fallback on drop.
            let claimed = self.announcement_claimed(&e.id) || self.pending_panel_failure(&e.id, cx);
            let presented = item.plan.permit.present(|access| {
                let mut handled = claimed;
                let mut delivery_issue = None;
                if let ExecutionState::Succeeded(value) = &e.state
                    && e.result_current()
                    && access.copy
                    && mode == "copy"
                    && item.plan.mode == "copy"
                    && let Some(text) = result_text(value)
                    && let Err((status, reason)) = copy_feedback(window, text)
                {
                    crate::platform_log::record("copy_feedback", Some(&e.id), None);
                    delivery_issue = Some((FeedbackChannel::Copy, reason));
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
                if !handled
                    && mode == "window"
                    && item.plan.mode == "window"
                    && window_permitted
                    && e.result_current()
                {
                    let shown = if self.state.activity.closing && !self.state.activity.choosing_exit
                    {
                        false
                    } else if let Some((sequence, handle)) = &mut ready
                        && *sequence == item.sequence
                    {
                        reveal_feedback(handle, cx)
                    } else {
                        let task = open_feedback_window(feedback_result(&title, e), cx);
                        opening = Some((item.sequence, task));
                        return;
                    };
                    if !shown {
                        crate::platform_log::record("open_result_window", Some(&e.id), None);
                        delivery_issue =
                            Some((FeedbackChannel::Window, zh!("feedback.windowFailed")));
                        let _ = self.commands.send(Command::FeedbackOutcome {
                            execution: e.id.clone(),
                            channel: FeedbackChannel::Window,
                            status: FeedbackStatus::Retryable,
                        });
                    } else if item.plan.attention {
                        handled = topmost_hint::remember(&mut self.announced, &e.id);
                    }
                }
                let attention = delivery_issue.map(|(_, reason)| reason).or_else(|| {
                    if !item.plan.attention {
                        return None;
                    }
                    Some(match &e.state {
                        ExecutionState::Failed { code, .. } => failure_text(code),
                        _ => zh!("hint.interrupted"),
                    })
                });
                if !handled && item.plan.notify && access.notification && notify {
                    // System notifications never include the plugin's raw result or error string.
                    let status = attention
                        .map(str::to_owned)
                        .unwrap_or_else(|| match &e.state {
                            ExecutionState::Failed { code, .. } => failure_text(code).into(),
                            state => state.label(),
                        });
                    if self
                        .desktop
                        .as_ref()
                        .is_some_and(|desktop| desktop.show_notification(&title, &status))
                    {
                        handled = true;
                        topmost_hint::remember(&mut self.announced, &e.id);
                    } else {
                        crate::platform_log::record(
                            "notify_result",
                            Some(&e.id),
                            io::Error::last_os_error().raw_os_error(),
                        );
                        let _ = self.commands.send(Command::FeedbackOutcome {
                            execution: e.id.clone(),
                            channel: FeedbackChannel::Notification,
                            status: FeedbackStatus::Retryable,
                        });
                    }
                }
                if !handled
                    && !self.state.activity.closing
                    && let Some(text) = attention
                {
                    if self.page == ShellPage::Tasks
                        && window.is_window_active()
                        && self.state.activity.tasks.iter().any(|task| task.id == e.id)
                    {
                        self.task_feedback.failure(
                            &e.id,
                            delivery_issue.map(|(channel, _)| channel),
                            text,
                        );
                        topmost_hint::remember(&mut self.announced, &e.id);
                    } else {
                        let cause = match (delivery_issue, &e.state) {
                            (Some((channel, _)), _) => topmost_hint::Cause::Delivery(channel),
                            (_, ExecutionState::Failed { code, .. }) => {
                                topmost_hint::Cause::Failed(code.clone())
                            }
                            _ => topmost_hint::Cause::Interrupted,
                        };
                        topmost_hint::automatic(
                            &mut self.pending_announcements,
                            topmost_hint::HintKey::Task(plugin.clone(), e.action_id.clone(), cause),
                            text,
                            &e.id,
                        );
                    }
                }
            });
            if opening.is_some() || presented == Err(PermitError::Updating) {
                // A settings/upgrade commit is in progress. Its next published snapshot
                // will revisit this untouched item, preserving the exit feedback barrier.
                break;
            }
            self.feedback_through = item.sequence;
        }
        if let Some((_, Some(handle))) = ready {
            let _ = handle.update(cx, |_, w, _| w.remove_window());
        }
        if let Some((sequence, task)) = opening {
            self.opening_feedback = true;
            cx.spawn_in(window, async move |view, cx| {
                let mut ready = task.await.ok().map(|(handle, _)| handle);
                let _ = cx.update(|window, app| {
                    view.update(app, |view, cx| {
                        view.opening_feedback = false;
                        view.present_ready_results(Some((sequence, ready.take())), window, cx);
                        cx.notify();
                    })
                });
                if let Some(handle) = ready {
                    let _ = handle.update(cx, |_, w, _| w.remove_window());
                }
            })
            .detach();
        }
        if self.feedback_through != before {
            let _ = self
                .commands
                .send(Command::FeedbackPresented(self.feedback_through));
        }
        if let Some(through) = self.state.activity.exit_feedback_barrier
            && self
                .state
                .activity
                .feedback
                .last()
                .is_none_or(|item| item.sequence <= self.feedback_through)
        {
            let _ = self.commands.send(Command::ExitFeedbackDrained(through));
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

fn reveal_feedback(ready: &mut Option<gpui_kit::AnyWindowHandle>, cx: &mut App) -> bool {
    ready
        .take()
        .is_some_and(|handle| handle.update(cx, |_, w, _| w.activate_window()).is_ok())
}

fn feedback_result(title: &str, execution: &Execution) -> ResultWindow {
    ResultWindow {
        title: title.into(),
        id: execution.id.clone(),
        body: result_body(execution),
        file: match &execution.state {
            ExecutionState::Succeeded(value) => result_file(value),
            _ => None,
        },
        visibility: execution.result.clone(),
        reveal: Reveal::default(),
        expiry_wakeup: None,
    }
}

fn open_feedback_window(
    mut result: ResultWindow,
    cx: &mut Context<LibraryWindow>,
) -> gpui_kit::Task<gpui_kit::Result<(gpui_kit::AnyWindowHandle, Entity<ResultWindow>)>> {
    let options = WindowOptions {
        show: false,
        focus: false,
        window_bounds: Some(WindowBounds::centered(None, size(px(540.), px(320.)), cx)),
        ..Default::default()
    };
    let owner = cx.entity();
    lesportal_ui::open_floating_window(zh!("feedback.result"), options, cx, move |_, cx| {
        cx.new(|cx| {
            cx.observe(&owner, |view: &mut ResultWindow, _, cx| {
                view.sync_visibility(cx)
            })
            .detach();
            result.sync_visibility(cx);
            result
        })
    })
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
            reveal: Reveal::default(),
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
