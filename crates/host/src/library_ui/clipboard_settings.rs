//! Plugin-owned clipboard state. This page never opens the history database.
use super::*;
use crate::main_style;
use gpui_kit::{App, Div, Pixels, Point, component::WindowExt, px};
use lesportal_protocol::clipboard::{
    CleanScope as Scope, ClipboardRequest as Request, ClipboardSettings as Settings, Stats,
};
use lesportal_ui::zh;
use std::collections::BTreeMap;

fn size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1_048_576 {
        format!("{:.0} KB", bytes as f64 / 1024.)
    } else {
        format!("{:.1} MB", bytes as f64 / 1_048_576.)
    }
}

fn summary(stats: &Stats) -> String {
    format!(
        "共 {} 条记录，内容约 {}。其中图片 {} 张，占用 {}。",
        stats.count,
        size(stats.bytes),
        stats.images,
        size(stats.image_bytes)
    )
}

fn storage_summary(stats: &Stats, scale: f32, cx: &App) -> Div {
    let metric = |label: &'static str, value: String| {
        design::compact_field()
            .flex_1()
            .min_w(px(136.) * scale)
            .max_w_full()
            .child(design::muted(label, scale, cx))
            .child(design::medium_body(Label::new(value), scale).whitespace_normal())
    };
    design::actions()
        .gap(design::GROUP_GAP)
        .child(metric(
            "全部记录",
            format!("{} 条 · {}", stats.count, size(stats.bytes)),
        ))
        .child(metric(
            "其中图片（含缩略图）",
            format!("{} 张 · {}", stats.images, size(stats.image_bytes)),
        ))
        .child(metric("历史库占用", size(stats.disk_bytes)))
}

fn scope_label(scope: Scope) -> &'static str {
    match scope {
        Scope::Days30 => "30 天前的未固定记录",
        Scope::Days90 => "90 天前的未固定记录",
        Scope::Normal => "全部未固定记录",
        Scope::All => "全部记录（含固定）",
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Target {
    hash: String,
    source: String,
    generation: u64,
    background: bool,
}

pub(super) struct Page {
    target: Target,
    settings: Option<Settings>,
    pending: Option<Pending>,
    error: Option<String>,
    errors: BTreeMap<Field, String>,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Field {
    Pause,
    Paste,
}

struct Pending {
    field: Option<Field>,
    slow: bool,
    _timer: Option<gpui_kit::Task<()>>,
    // Dropping the page detaches it from the reply, even on a same-package revisit.
    _task: gpui_kit::Task<()>,
}

impl Page {
    // Only one request can own the clipboard session at a time.
    fn busy(&self) -> bool {
        self.pending.is_some()
    }

    fn feedback(&self, field: &Field, scale: f32, cx: &App) -> Option<Div> {
        let saving = self
            .pending
            .as_ref()
            .is_some_and(|p| p.slow && p.field.as_ref() == Some(field));
        design::save_feedback(
            saving,
            self.errors.get(field).map(String::as_str),
            scale,
            cx,
        )
    }
}

impl LibraryWindow {
    fn clipboard_target(&self) -> Option<Target> {
        let ShellPage::Plugin(id) = &self.page else {
            return None;
        };
        let package = self.package()?;
        if *id != package.manifest.plugin_id
            || !package.supports_clipboard_settings()
            || !package.enabled
            || self.state.activity.closing
            || self.settings_blocked_reason(package).is_some()
        {
            return None;
        }
        let generation = self
            .state
            .sessions
            .get(id)
            .filter(|s| matches!(s.phase, SessionPhase::Ready { .. }))
            .map_or(0, |s| s.generation);
        Some(Target {
            hash: package.content_hash.clone(),
            source: package.source.clone(),
            generation,
            background: self.state.runtime.background_enabled(package),
        })
    }

    pub(super) fn sync_clipboard_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.clipboard_target() else {
            self.clipboard_page = None;
            return;
        };
        if let Some(page) = &mut self.clipboard_page {
            // The initial read may have started an on-demand session.
            if page.pending.is_some() && page.target.generation == 0 {
                page.target.generation = target.generation;
            }
            if page.target == target {
                return;
            }
            // An idle or failed on-demand process should stay stopped until a user
            // explicitly refreshes, instead of being restarted by its own exit.
            if page.target.generation != 0
                && target.generation == 0
                && page.target.hash == target.hash
                && page.target.source == target.source
                && page.target.background == target.background
            {
                page.pending = None;
                page.settings = None;
                page.target = target;
                page.error = Some("剪贴板会话已结束，请刷新以重新连接。".into());
                return;
            }
        }
        self.clipboard_page = Some(Page {
            target,
            settings: None,
            pending: None,
            error: None,
            errors: BTreeMap::new(),
        });
        self.request_clipboard(Request::Read, None, None, window, cx);
    }

    fn request_clipboard(
        &mut self,
        request: Request,
        field: Option<Field>,
        at: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.clipboard_target() else {
            return;
        };
        let Some(page) = &mut self.clipboard_page else {
            return;
        };
        if page.target != target
            || page.busy()
            || (request != Request::Read
                && (self.pending.is_some() || target.generation == 0 || page.settings.is_none()))
        {
            return;
        }
        let (reply, response) = async_channel::bounded(1);
        let command = Command::ClipboardSettings {
            hash: target.hash,
            source: target.source,
            generation: target.generation,
            request: request.clone(),
            reply,
        };
        if self.commands.send(command).is_err() {
            let reason = zh!("library.serviceEnded").to_owned();
            if let Some(field) = field {
                page.errors.insert(field, reason);
            } else {
                page.error = Some(reason);
            }
            cx.notify();
            return;
        }
        if let Some(field) = &field {
            page.errors.remove(field);
        } else {
            page.error = None;
        }
        let feedback = field.clone();
        let task = cx.spawn_in(window, async move |owner, cx| {
            let result = response.recv().await.unwrap_or_else(|_| {
                Err(format!(
                    "CLIPBOARD_STATE_CHANGED · {}",
                    zh!("library.serviceEnded")
                ))
            });
            let _ = cx.update(|window, app| {
                let _ = owner.update(app, |view, cx| {
                    let Some(page) = &mut view.clipboard_page else {
                        return;
                    };
                    page.pending = None;
                    match result {
                        Ok((generation, settings)) => {
                            if page.target.generation != 0 && page.target.generation != generation {
                                view.request_clipboard(Request::Read, None, None, window, cx);
                                return;
                            }
                            if request == Request::Read {
                                page.errors.clear();
                            }
                            let preview = settings.preview;
                            let revision = settings.revision;
                            page.settings = Some(settings);
                            if let (Request::Preview(scope), Some(at)) = (request, at) {
                                view.confirm_clipboard_clear(
                                    scope, preview, revision, at, window, cx,
                                );
                            }
                        }
                        Err(error) => {
                            let advice = crate::library::public_error("plugin_setting", &error);
                            // A partial state change or a failed stats read after a write
                            // invalidates the old controls and cleanup preview.
                            if let Some(field) = feedback
                                && !error.starts_with("CLIPBOARD_STATS_UNAVAILABLE · ")
                                && !error.starts_with("CLIPBOARD_STATE_CHANGED · ")
                            {
                                page.errors.insert(field, advice);
                            } else {
                                page.error = Some(advice);
                                page.settings = None;
                            }
                        }
                    }
                    cx.notify();
                });
            });
        });
        // The session accepts one request at a time. Keep the last confirmed
        // controls visible while a preference is being saved.
        page.pending = Some(Pending {
            field: field.clone(),
            slow: false,
            _timer: field.is_some().then(|| {
                Self::delayed_save(cx, move |view| {
                    if let Some(pending) = view
                        .clipboard_page
                        .as_mut()
                        .and_then(|p| p.pending.as_mut())
                        && pending.field == field
                    {
                        pending.slow = true;
                    }
                })
            }),
            _task: task,
        });
        cx.notify();
    }

    fn clipboard_control_available(&self, target: &Target) -> bool {
        self.pending.is_none()
            && self
                .clipboard_page
                .as_ref()
                .is_some_and(|page| !page.busy())
            && self.clipboard_target().as_ref() == Some(target)
    }

    pub(super) fn clipboard_settings_page(
        &self,
        package: &InstalledPackage,
        cx: &mut Context<Self>,
    ) -> Div {
        let scale = self.manager.text_scale;
        let heading = |text: &'static str| design::card_title(Label::new(text), scale);
        let blocked = self.settings_blocked_reason(package).or_else(|| {
            (!package.enabled).then_some("启用剪贴板历史后，可在此管理记录、回贴和历史占用。")
        });
        if let Some(reason) = blocked {
            return self
                .surfaces
                .card(cx)
                .child(heading("记录与回贴"))
                .child(design::muted(reason, scale, cx));
        }
        let Some(page) = &self.clipboard_page else {
            return self
                .surfaces
                .card(cx)
                .child(design::muted("正在读取设置…", scale, cx));
        };
        let loading = page.pending.as_ref().is_some_and(|p| p.field.is_none());
        let disabled = page.busy() || self.pending.is_some();
        let starting = page.target.generation == 0;
        let button =
            |id: &'static str, label: &'static str, request: Request, cx: &mut Context<Self>| {
                let target = page.target.clone();
                main_style::button(id)
                    .label(label)
                    .disabled(disabled || (starting && request != Request::Read))
                    .on_click(cx.listener(move |view, event, window, cx| {
                        if view.clipboard_control_available(&target) {
                            view.request_clipboard(
                                request.clone(),
                                matches!(request, Request::Pause(_)).then_some(Field::Pause),
                                Some(modal::origin(event)),
                                window,
                                cx,
                            );
                        }
                    }))
            };
        let target = page.target.clone();
        let permissions = main_style::button("clipboard-permissions")
            .ghost()
            .label(zh!("plugin.info.runtime"))
            // Inspecting permissions does not submit another clipboard request.
            .disabled(self.pending.is_some() || loading)
            .on_click(cx.listener(move |view, event, window, cx| {
                if view.pending.is_none()
                    && view.clipboard_target().as_ref() == Some(&target)
                    && view
                        .clipboard_page
                        .as_ref()
                        .is_some_and(|page| page.pending.as_ref().is_none_or(|p| p.field.is_some()))
                {
                    view.show_plugin_info(
                        detail::InfoTab::Runtime,
                        None,
                        Some(modal::origin(event)),
                        window,
                        cx,
                    );
                }
            }));
        let refresh = button(
            "clipboard-refresh",
            if loading { "正在处理…" } else { "刷新" },
            Request::Read,
            cx,
        )
        .ghost();
        let card = self
            .surfaces
            .card(cx)
            .when_some(page.error.clone(), |card, error| {
                card.child(design::error(error, scale, cx))
            });
        let Some(settings) = &page.settings else {
            return card
                .child(
                    design::form_row()
                        .flex_wrap()
                        .child(heading("记录与回贴"))
                        .child(design::actions().child(permissions).child(refresh)),
                )
                .child(design::muted(
                    if loading {
                        "正在读取剪贴板设置…"
                    } else {
                        "请刷新以重新读取设置和历史占用。"
                    },
                    scale,
                    cx,
                ));
        };
        let (status, explanation, action) = if !settings.authorized {
            (
                "后台未开启",
                "前往「权限与运行」允许后台运行，才能记录新内容。已有记录仍可使用。",
                None,
            )
        } else if settings.paused {
            (
                "已暂停记录",
                "已有记录仍可使用。恢复后从下一次复制开始记录。",
                Some("恢复记录"),
            )
        } else if !settings.listening {
            (
                "记录未启动",
                "当前无法记录新内容。请重试记录，已有记录仍可使用。",
                Some("重试记录"),
            )
        } else {
            (
                "正在记录",
                "关闭浮窗后仍会记录。暂停不影响查看已有记录。",
                Some("暂停记录"),
            )
        };
        let running = settings.authorized && settings.listening && !settings.paused;
        let controls = design::actions()
            .child(refresh)
            .child(permissions.when(!settings.authorized, |b| b.outline()))
            .when_some(action, |row, action| {
                row.child(
                    button("clipboard-pause", action, Request::Pause(running), cx).when_else(
                        running,
                        |b| b.outline(),
                        |b| b.primary(),
                    ),
                )
            });
        let recording = design::field()
            .child(
                design::form_row()
                    .flex_wrap()
                    .child(
                        design::actions()
                            .child(heading("后台记录"))
                            .child(design::count_badge(status, scale, cx)),
                    )
                    .child(controls),
            )
            .child(
                design::compact_field()
                    .child(design::muted(explanation, scale, cx))
                    .child(design::muted(zh!("official.clipboard"), scale, cx)),
            )
            .children(page.feedback(&Field::Pause, scale, cx));
        let target = page.target.clone();
        let paste = design::switch("clipboard-auto-paste")
            .checked(settings.auto_paste)
            .disabled(disabled || starting)
            .on_change(cx.listener(move |view, enabled: &bool, window, cx| {
                if view.clipboard_control_available(&target) {
                    view.request_clipboard(
                        Request::AutoPaste(*enabled),
                        Some(Field::Paste),
                        None,
                        window,
                        cx,
                    );
                }
            }));
        let card = card
            .child(recording)
            .child(design::divided_group(cx).child(design::switch_row(
                "clipboard-auto-paste",
                "回贴到原窗口",
                "选择记录后，尝试粘贴到呼出面板前的窗口。关闭后只复制。",
                paste,
                scale,
                cx,
            )))
            .children(page.feedback(&Field::Paste, scale, cx));
        let stats = settings.stats;
        let mut storage = self
            .surfaces
            .card(cx)
            .child(heading("历史占用"))
            .child(storage_summary(&stats, scale, cx));
        if !stats.pending {
            let mut scopes = design::actions();
            for (id, scope, label) in [
                ("clipboard-days30", Scope::Days30, "30 天前…"),
                ("clipboard-days90", Scope::Days90, "90 天前…"),
                ("clipboard-unpinned", Scope::Normal, "全部未固定记录…"),
            ] {
                scopes = scopes.child(
                    button(id, label, Request::Preview(scope), cx)
                        .outline()
                        .accessibility_label(format!("预览清理{}", scope_label(scope))),
                );
            }
            storage = storage.child(
                design::divided_group(cx)
                    .child(design::section_title("清理未固定记录", scale))
                    .child(design::muted(
                        "按复制时间选择范围，确认前可预览数量和大小。固定项会保留。",
                        scale,
                        cx,
                    ))
                    .child(scopes),
            );
        }
        let clear = self
            .surfaces
            .card(cx)
            .when(stats.pending, |card| {
                card.child(design::error(
                    "上次清空尚未完成，请继续清空后再使用历史记录。",
                    scale,
                    cx,
                ))
            })
            .child(
                design::form_row()
                    .flex_wrap()
                    .child(
                        design::compact_field()
                            .child(design::section_title("清空历史", scale))
                            .child(design::muted("包括固定项，清空后无法恢复。", scale, cx)),
                    )
                    .child(
                        button(
                            "clipboard-clear-all",
                            if stats.pending {
                                "继续清空…"
                            } else {
                                "清空全部记录…"
                            },
                            Request::Preview(Scope::All),
                            cx,
                        )
                        .danger()
                        .outline(),
                    ),
            );
        design::card_stack().child(card).child(storage).child(clear)
    }

    fn confirm_clipboard_clear(
        &mut self,
        scope: Scope,
        preview: Option<Stats>,
        revision: u64,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(page) = &mut self.clipboard_page else {
            return;
        };
        let Some(preview) = preview else {
            page.error = Some("无法确认清理范围，请重新选择。".into());
            return;
        };
        if window.has_active_dialog(cx) || !window.is_window_active() || self.exit_requested {
            return;
        }
        let owner = cx.entity();
        let form = cx.new(|cx| {
            cx.observe(&owner, |_: &mut ClearForm, _, cx| cx.notify())
                .detach();
            ClearForm {
                owner,
                target: page.target.clone(),
                scope,
                revision,
                preview,
                show_changed: false,
            }
        });
        modal::open_confirm(
            form,
            "确认清理剪贴板历史",
            px(500.),
            at,
            ClearForm::footer,
            |_, _, _| true,
            window,
            cx,
        );
    }
}

struct ClearForm {
    owner: Entity<LibraryWindow>,
    target: Target,
    scope: Scope,
    revision: u64,
    preview: Stats,
    show_changed: bool,
}

impl ClearForm {
    fn current(&self, view: &LibraryWindow) -> bool {
        !view.exit_requested
            && view.pending.is_none()
            && view.clipboard_target().as_ref() == Some(&self.target)
            && view.clipboard_page.as_ref().is_some_and(|page| {
                page.pending.is_none()
                    && page.settings.as_ref().is_some_and(|s| {
                        s.revision == self.revision && s.preview == Some(self.preview)
                    })
            })
    }

    fn resume(&self) -> bool {
        self.scope == Scope::All && self.preview.pending
    }

    fn footer(form: &Entity<Self>, cx: &App) -> Div {
        let state = form.read(cx);
        let id = form.entity_id();
        let confirm = form.clone();
        let empty = state.preview.count == 0 && !state.resume();
        design::actions()
            .justify_end()
            .child(
                main_style::button("clipboard-cancel")
                    .outline()
                    .label(zh!("library.cancel"))
                    .on_click(move |_, window, cx| {
                        modal::close(id, window, cx);
                    }),
            )
            .child(
                main_style::button("clipboard-confirm")
                    .danger()
                    .label(if state.resume() {
                        "继续清空"
                    } else {
                        "确认清理"
                    })
                    .disabled(empty || !state.current(state.owner.read(cx)))
                    .on_click(move |_, window, cx| {
                        let state = confirm.read(cx);
                        let owner = state.owner.clone();
                        let request = Request::Clean(state.scope, state.revision);
                        if empty || !state.current(owner.read(cx)) {
                            return;
                        }
                        if !modal::close(id, window, cx) {
                            return;
                        }
                        owner.update(cx, |view, cx| {
                            view.request_clipboard(request, None, None, window, cx)
                        });
                    }),
            )
    }
}

impl Render for ClearForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let owner = self.owner.read(cx);
        if !modal::closing(cx.entity_id(), cx) {
            self.show_changed = !self.current(owner);
        }
        let scale = owner.manager.text_scale;
        let warning = if self.scope == Scope::All {
            "清空会永久删除全部历史和固定项，无法撤销。原文件和系统剪贴板内容不受影响。"
        } else {
            "清理会永久删除上述记录，无法撤销。固定项、原文件和系统剪贴板内容不受影响。"
        };
        design::group()
            .child(design::section_title(scope_label(self.scope), scale))
            .child(design::body(Label::new(summary(&self.preview)), scale).whitespace_normal())
            .child(design::muted(warning, scale, cx))
            .when(self.show_changed, |body| {
                body.child(design::error(
                    "设置或记录已变化，请取消后重新选择清理范围。",
                    scale,
                    cx,
                ))
            })
    }
}
