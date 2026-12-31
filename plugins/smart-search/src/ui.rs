use crate::{
    Failure, native,
    route::{Engine, Plan, recognize},
    session::Ticket,
};
use gpui_kit::{
    assets::IconName,
    component::{
        button::ButtonVariants,
        input::{InputEvent, InputState},
        label::Label,
    },
    prelude::*,
    *,
};
use lesportal_ui::design::Disableable;
use lesportal_ui::{ScrollContainer, design, floating_header, kit_icon};

pub(super) struct Request {
    pub ticket: Ticket,
    pub text: String,
    pub engine: Engine,
    pub plan: Result<Plan, Failure>,
}

/// Direct links and file selections never initialize a graphics context.
pub(super) fn run(requests: async_channel::Receiver<Request>) {
    let Ok(first) = requests.recv_blocking() else {
        return;
    };
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            gpui_kit::init(cx);
            gpui_kit::component::set_locale("zh-CN");
            let path = std::env::var_os("LESPORTAL_APPEARANCE_FILE").map(Into::into);
            lesportal_ui::when_appearance_ready(path, cx, move |cx| {
                cx.spawn(async move |cx| {
                    open(first, cx).await;
                    while let Ok(request) = requests.recv().await {
                        open(request, cx).await;
                    }
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
        });
}

async fn open(request: Request, cx: &mut AsyncApp) {
    let ticket = request.ticket.clone();
    if ticket.closed.is_closed() {
        return;
    }
    let opening = cx.update(|cx| {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(520.), px(200.)), cx)),
            window_min_size: Some(size(px(360.), px(200.))),
            ..Default::default()
        };
        lesportal_ui::open_floating_window("智能搜索", options, cx, move |w, cx| {
            cx.new(|cx| Search::new(request, w, cx))
        })
    });
    match opening.await {
        Ok((handle, view)) => {
            if handle
                .update(cx, |_, w, cx| {
                    if ticket.closed.is_closed() {
                        w.remove_window();
                        return;
                    }
                    w.activate_window();
                    view.read(cx).input.read(cx).focus_handle(cx).focus(w, cx);
                })
                .is_err()
            {
                ticket.finish(Err(Failure::new(
                    "WINDOW_FOCUS_FAILED",
                    "窗口已关闭，请重新触发智能搜索。",
                )));
                return;
            }
            cx.spawn(async move |cx| {
                let _ = ticket.closed.recv().await;
                let _ = handle.update(cx, |_, w, _| w.remove_window());
            })
            .detach();
        }
        Err(_) if ticket.closed.is_closed() => {}
        Err(error) => {
            let mut failure = Failure::new("WINDOW_OPEN_FAILED", "无法打开智能搜索，请重新触发。");
            failure.code = error
                .downcast_ref::<std::io::Error>()
                .and_then(|e| e.raw_os_error())
                .map(|n| n as u32);
            ticket.finish(Err(failure));
        }
    }
}

struct Search {
    ticket: Ticket,
    engine: Engine,
    input: Entity<InputState>,
    plan: Result<Plan, Failure>,
    text: SharedString,
    revision: u64,
    share_copied: bool,
    busy: bool,
    failure: Option<Failure>,
    done: bool,
}

impl Search {
    fn new(request: Request, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let text: SharedString = if request.text.contains(['\r', '\n']) {
            request.text.replace(['\r', '\n'], " ").into()
        } else {
            request.text.into()
        };
        let input = cx.new(|cx| {
            let mut input = InputState::new(w, cx).placeholder("输入关键词、网址、路径或算式");
            if !text.is_empty() {
                input.set_value(text.clone(), w, cx);
            }
            input
        });
        cx.subscribe_in(
            &input,
            w,
            |v, field, event: &InputEvent, w, cx| match event {
                InputEvent::Change => {
                    let input = field.read(cx);
                    if input.text() == v.text.as_str() {
                        return;
                    }
                    v.text = input.value();
                    v.revision = v.revision.wrapping_add(1);
                    v.share_copied = false;
                    v.plan = recognize(&v.text, &v.engine);
                    v.failure = None;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => v.submit(w, cx),
                _ => {}
            },
        )
        .detach();
        let handle = w.window_handle();
        let view = cx.weak_entity();
        cx.intercept_keystrokes(move |event, w, cx| {
            if w.window_handle() != handle
                || event.keystroke.key != "escape"
                || event.input_preference == InputPreference::CharacterInput
            {
                return;
            }
            let _ = view.update(cx, |v, cx| {
                if !v
                    .input
                    .update(cx, |field, cx| field.marked_text_range(w, cx).is_some())
                {
                    cx.stop_propagation();
                    w.prevent_default();
                    w.remove_window();
                }
            });
        })
        .detach();
        Self {
            ticket: request.ticket,
            engine: request.engine,
            input,
            plan: request.plan,
            text,
            revision: 0,
            share_copied: false,
            busy: false,
            failure: None,
            done: false,
        }
    }

    fn finish(&mut self, outcome: &'static str, w: &mut Window) {
        self.done = true;
        self.ticket.finish(Ok(outcome));
        w.remove_window();
    }

    fn failed(&mut self, err: Failure, cx: &mut Context<Self>) {
        self.busy = false;
        self.ticket.report(err);
        self.failure = Some(err);
        cx.notify();
    }

    fn submit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.done || self.ticket.closed.is_closed() {
            return;
        }
        let plan = match self.plan.clone() {
            Ok(Plan::Input) => return,
            Err(error) => return self.failed(error, cx),
            Ok(plan) => plan,
        };
        if !self.share_copied
            && let Plan::Calculation(text) | Plan::Share { code: text, .. } = &plan
        {
            if let Err(error) = native::copy(lesportal_ui::foreground_window_handle(w), text) {
                return self.failed(error, cx);
            }
            if matches!(plan, Plan::Calculation(_)) {
                return self.finish("copied", w);
            }
            // Opening a browser may fail after the clipboard has already changed.
            self.share_copied = true;
        }
        let revision = self.revision;
        self.busy = true;
        self.failure = None;
        cx.notify();
        let closed = self.ticket.closed.clone();
        let task = cx
            .background_executor()
            .spawn(async move { (!closed.is_closed()).then(|| plan.launch()) });
        cx.spawn_in(w, async move |view, cx| {
            let Some(result) = task.await else { return };
            let _ = cx.update(|w, cx| {
                view.update(cx, |v, cx| {
                    if revision != v.revision {
                        if let Err(err) = result {
                            v.ticket.report(err);
                        }
                        v.busy = false;
                        cx.notify();
                        return;
                    }
                    match result {
                        Ok(kind) => v.finish(kind, w),
                        Err(err) => v.failed(err, cx),
                    }
                })
            });
        })
        .detach();
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        if !self.done && !self.ticket.closed.is_closed() {
            self.ticket
                .finish(Ok(if matches!(self.plan, Ok(Plan::Calculation(_))) {
                    "calculated"
                } else {
                    "closed"
                }));
        }
    }
}

const SHARE_ACTION: &str = "复制提取码并打开";

fn web_host(link: &url::Url) -> String {
    // Include a custom port, never echo a query, fragment or credentials.
    link[url::Position::BeforeHost..url::Position::AfterPort].to_owned()
}

impl Search {
    fn preview(&self, cx: &App) -> (Div, &'static str) {
        let destination = |kind: &'static str, value: String| {
            let full = value.clone();
            design::inline_row()
                .child(design::hint(kind, cx).flex_none())
                .child(
                    div()
                        .id("destination")
                        .flex_1()
                        .min_w_0()
                        .tooltip(move |w, cx| design::tooltip(full.clone(), w, cx))
                        .child(design::medium_body(Label::new(value), 1.).truncate()),
                )
        };
        match &self.plan {
            Ok(Plan::Input) => (
                div().child(design::muted("输入后按 Enter 执行，按 Esc 关闭", 1., cx)),
                "搜索",
            ),
            Ok(Plan::Calculation(result)) => (
                design::inline_row()
                    .child(design::hint("计算结果", cx).flex_none())
                    .child(
                        design::card_title(Label::new(result.clone()), 1.)
                            .min_w_0()
                            .whitespace_normal(),
                    ),
                "复制结果",
            ),
            Ok(Plan::Share { link, code }) => (
                design::inline_row()
                    .child(design::hint(web_host(link), cx).min_w_0().truncate())
                    .child(
                        design::card_title(Label::new(format!("提取码 {code}")), 1.).flex_none(),
                    ),
                if self.share_copied {
                    "仅重试打开"
                } else {
                    SHARE_ACTION
                },
            ),
            Ok(Plan::Web { link, kind }) => match *kind {
                "search" => (destination("搜索引擎", web_host(link)), "搜索"),
                "video" => (
                    destination(
                        "哔哩哔哩视频",
                        link.path().trim_start_matches("/video/").to_owned(),
                    ),
                    "打开视频",
                ),
                "doi" => (
                    destination("DOI", link.path().trim_start_matches('/').to_owned()),
                    "打开 DOI",
                ),
                "share" => (destination("网盘分享", web_host(link)), "打开分享"),
                _ => (destination("打开网址", web_host(link)), "打开"),
            },
            Ok(Plan::Path(path)) => {
                // Identify the target without probing the filesystem as the user types.
                let value = match (path.file_name(), path.parent()) {
                    (Some(name), Some(parent)) => {
                        format!("{} · {}", name.to_string_lossy(), parent.display())
                    }
                    _ => path.display().to_string(),
                };
                (destination("资源管理器", value), "定位")
            }
            Err(err) => (div().child(design::error(err.message, 1., cx)), "执行"),
        }
    }
}

impl Render for Search {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (preview, button) = self.preview(cx);
        // The drag target never overlaps the editable text or its clear action.
        let grip = design::inline_row()
            .justify_center()
            .child(design::sized_icon(
                kit_icon(IconName::Search),
                design::ACTION_ICON_SIZE,
            ));
        let header = design::inline_row()
            .flex_none()
            .gap(design::GROUP_GAP)
            .child(
                div()
                    .id("search-drag")
                    .w(design::COMPACT_HEIGHT)
                    .flex_none()
                    .cursor(CursorStyle::OpenHand)
                    .tooltip(|w, cx| design::tooltip("拖动可移动窗口", w, cx))
                    .child(floating_header(grip, w, cx)),
            )
            .child(
                div().flex_1().min_w_0().child(
                    design::input(&self.input)
                        .aria_label("搜索内容")
                        .cleanable(true)
                        .disabled(self.busy),
                ),
            )
            .child(
                design::icon_button("close")
                    .icon(kit_icon(IconName::Close))
                    .accessibility_label("关闭智能搜索")
                    .tooltip("关闭智能搜索  Esc")
                    .tab_stop(true)
                    .on_click(|_, w, _| w.remove_window()),
            );
        // Reserve the longest action so recognition, launch and retry stay put.
        let submit_width =
            design::window_text_width(SHARE_ACTION, design::TYPE_AUXILIARY, w.text_system(), cx)
                + design::ROW_PADDING_X.pixels() * 2.;
        let controls = design::actions().justify_end().child(
            design::window_button("submit")
                .min_w(submit_width)
                .h(design::CONTROL_HEIGHT)
                .primary()
                .tab_stop(true)
                .label(if self.busy { "正在打开…" } else { button })
                .disabled(self.busy || matches!(self.plan, Ok(Plan::Input) | Err(_)))
                .on_click(cx.listener(|v, _, w, cx| v.submit(w, cx))),
        );
        let body = design::group()
            .child(
                design::result_surface(w, cx)
                    // Reserve one result line while the user types so the actions stay put.
                    .min_h(design::CARD_TITLE_LINE_HEIGHT + design::ROW_PADDING_Y * 2.)
                    .flex()
                    .items_center()
                    .child(preview.min_w_0().flex_1()),
            )
            .when_some(self.failure.filter(|_| self.plan.is_ok()), |body, error| {
                let message = if self.share_copied {
                    "提取码已复制，网页未打开。请检查默认浏览器后重试。"
                } else {
                    error.message
                };
                body.child(design::feedback_row(
                    design::FeedbackTone::Error,
                    message,
                    1.,
                    cx,
                ))
            })
            .child(controls);
        let results = div()
            .id("search-page")
            .flex_1()
            .min_h_0()
            .mr(-design::CARD_PADDING)
            .child(body);
        design::group()
            .size_full()
            .p(design::CARD_PADDING)
            .child(header)
            .child(ScrollContainer::vertical(results).with_scrollbar())
    }
}
