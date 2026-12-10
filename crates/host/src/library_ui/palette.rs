mod activation;
mod editor;
mod text_entry;
pub(super) use text_entry::TextEntry;

use super::shortcut_recording::ShortcutRecording;
use super::*;
use crate::desktop::foreground::{Previous, Source};
use crate::{
    desktop::{Navigation, PanelActivation, TargetContext},
    library::{ActivityCommand, PanelCommand, PanelContext, PanelEntry, PanelReceipt, TargetId},
};
use editor::{EditMode, Editor};
use gpui_kit::component::{input::InputEvent, list::ListItem};
use gpui_kit::{
    AnyWindowHandle, App, EntityInputHandler, Focusable, InputPreference, Keystroke, MouseButton,
    ScrollStrategy, Subscription, UniformListScrollHandle, WeakEntity, WindowBounds, WindowOptions,
    px, size, uniform_list,
};
use lesportal_ui::{ReadingSurface, ScrollContainer};

impl LibraryWindow {
    pub(super) fn activate_palette(
        &self,
        activation: &PanelActivation,
        targets: impl FnOnce() -> crate::desktop::WindowTargets,
        cx: &mut Context<Self>,
    ) -> bool {
        // A request may return from selection capture after a newer entrance was delivered.
        if !activation.is_latest() {
            activation.cancel();
            return true;
        }
        self.palette.as_ref().is_some_and(|(handle, view)| {
            handle
                .update(cx, |_, window, app| {
                    view.update(app, |p, cx| {
                        // An explicit second invocation must not steal the first plugin's handoff.
                        if p.handoff.is_some() {
                            activation.cancel();
                            return;
                        }
                        let hwnd = lesportal_ui::foreground_window_handle(window) as usize;
                        if crate::desktop::foreground::front() != hwnd
                            && activation.check(hwnd).is_ok()
                        {
                            p.context.windows = targets();
                            if let Some(chord) = &p.context.windows.chord {
                                chord.present(hwnd);
                            }
                            p.previous = activation.previous();
                        }
                        p.begin_activation(activation.clone(), true, window, cx);
                    })
                })
                .is_ok_and(|view| view.is_ok())
        })
    }

    pub(super) fn open_palette(
        &mut self,
        context: TargetContext,
        edit: Option<TargetId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let start = edit.map_or(PaletteStart::Normal, PaletteStart::Edit);
        self.open_palette_with(context, start, window, cx);
    }

    pub(super) fn open_palette_with(
        &mut self,
        context: TargetContext,
        start: PaletteStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.present_palette(context, start, PanelActivation::host(), window, cx);
    }

    pub(super) fn present_palette(
        &mut self,
        context: TargetContext,
        start: PaletteStart,
        activation: PanelActivation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.activity.closing {
            activation.cancel();
            return;
        }
        if matches!(start, PaletteStart::Normal)
            && self.activate_palette(&activation, || context.windows.clone(), cx)
        {
            return;
        }
        if let Err(error) = activation.check(0) {
            activation::report_error(&self.commands, &activation, false, error);
            activation.cancel();
            return;
        }
        let candidates = self.home.index(&self.state, cx);
        if !activation.is_latest() {
            activation.cancel();
            return;
        }
        if let Some((handle, _)) = self.palette.take() {
            let _ = handle.update(cx, |_, w, _| w.remove_window());
        }
        let options = WindowOptions {
            focus: false,
            window_bounds: Some(WindowBounds::centered(size(px(584.), px(400.)), cx)),
            window_min_size: Some(size(px(360.), px(270.))),
            ..Default::default()
        };
        let owner = cx.weak_entity();
        let owner_window = window.window_handle();
        let previous = activation.previous();
        let opened =
            lesportal_ui::open_window(lesportal_ui::zh!("palette.title"), options, cx, |w, app| {
                app.new(|cx| {
                    let mut p = Palette::new(
                        self.state.clone(),
                        candidates,
                        self.commands.clone(),
                        (owner, owner_window),
                        previous,
                        context,
                        start,
                        w,
                        cx,
                    );
                    p.begin_activation(activation.clone(), false, w, cx);
                    p
                })
            });
        match opened {
            Ok((handle, p)) => {
                self.palette = Some((handle, p.downgrade()));
            }
            Err(e) => {
                activation.cancel();
                activation::report(
                    &self.commands,
                    &activation,
                    false,
                    "create_window",
                    "unavailable",
                    None,
                );
                self.local_error = Some(format!(lesportal_ui::zh!("palette.openFailed"), e = e));
                cx.notify();
            }
        }
    }
    pub(super) fn sync_palette(&mut self, cx: &mut Context<Self>) {
        if self.state.activity.closing {
            if let Some((handle, _)) = self.palette.take() {
                let _ = handle.update(cx, |_, w, _| w.remove_window());
            }
            return;
        }
        let Some((_, palette)) = &self.palette else {
            return;
        };
        let candidates = self.home.index(&self.state, cx);
        if palette
            .update(cx, |p, cx| {
                let changed = !Arc::ptr_eq(&p.candidates, &candidates);
                let reorder = self.state.panel_ranking_changed(&p.state)
                    && p.last_query.trim().is_empty()
                    && !p.browse_all;
                p.state = self.state.clone();
                if changed {
                    p.candidates = candidates;
                    p.filter(false, None, cx);
                    if p.shortcut_recording.is_some()
                        && !p.current().is_some_and(|c| {
                            p.state.entrypoint_enabled(
                                &c.entry.target,
                                lesportal_protocol::ActionEntrypoint::Shortcut,
                            )
                        })
                    {
                        p.shortcut_recording = None;
                        if p.current().is_some() {
                            p.error = Some(lesportal_ui::zh!("shortcut.entrypointDisabled").into());
                        } else {
                            p.stale(cx);
                        }
                    }
                } else if reorder {
                    p.filter(false, None, cx);
                }
                cx.notify();
            })
            .is_err()
        {
            self.palette = None;
        }
    }
}

#[derive(Clone, Eq, PartialEq)]
pub(super) struct Choice {
    use_query: bool,
    id: TargetId,
    contract: String,
}

pub(super) enum PaletteStart {
    Normal,
    Edit(TargetId),
    Preview {
        query: String,
        selected: Choice,
        browse_all: bool,
    },
}

#[derive(Clone)]
pub(super) struct Candidate {
    pub(super) use_query: bool,
    pub(super) entry: PanelEntry,
    search: String,
}
impl Candidate {
    fn matches_choice(&self, c: &Choice) -> bool {
        self.use_query == c.use_query
            && self.entry.target == c.id
            && self.entry.contract == c.contract
    }
    pub(super) fn row_title(&self) -> String {
        if self.use_query {
            format!(
                lesportal_ui::zh!("palette.useText"),
                title = self.entry.title
            )
        } else {
            self.entry.title.clone()
        }
    }

    pub(super) fn choice(&self) -> Choice {
        Choice {
            use_query: self.use_query,
            id: self.entry.target.clone(),
            contract: self.entry.contract.clone(),
        }
    }
}

pub(super) fn build_index(state: &LibraryState) -> Vec<Candidate> {
    let mut entries = state.panel_entries();
    entries.sort_by(|a, b| a.title.cmp(&b.title).then_with(|| a.target.cmp(&b.target)));
    let mut candidates: Vec<_> = entries
        .into_iter()
        .map(|entry| {
            let search = format!(
                "{}\n{}\n{}\n{}\n{}",
                entry.title,
                entry.action_title,
                entry.plugin_name,
                entry.target.plugin,
                entry.target.action
            )
            .to_lowercase();
            Candidate {
                entry,
                search,
                use_query: false,
            }
        })
        .collect();
    let text_actions: Vec<_> = candidates
        .iter()
        .filter(|c| c.entry.palette_text_field.is_some())
        .cloned()
        .map(|mut c| {
            c.use_query = true;
            c
        })
        .collect();
    candidates.extend(text_actions);
    candidates
}

pub(super) fn search_index(
    candidates: &[Candidate],
    query: &str,
    browse_all: bool,
    context: &PanelContext,
    state: &LibraryState,
    previous_query: Option<&str>,
    visible: &mut Vec<usize>,
) {
    let needle = query.trim().to_lowercase();
    let ordinary = candidates.partition_point(|c| !c.use_query);
    let narrowing = previous_query.is_some_and(|previous| {
        let previous = previous.trim().to_lowercase();
        !previous.is_empty() && needle.starts_with(&previous)
    });
    if narrowing {
        visible.retain(|&i| {
            i < ordinary
                && candidates[i]
                    .search
                    .lines()
                    .any(|name| name.contains(&needle))
        });
    } else {
        visible.clear();
        visible.extend(
            candidates[..ordinary]
                .iter()
                .enumerate()
                .filter_map(|(i, c)| {
                    let entry = &c.entry;
                    let matched = if !needle.is_empty() || browse_all {
                        c.search.lines().any(|name| name.contains(&needle))
                    } else {
                        entry.context_match(context).is_some_and(|applies| {
                            let rank = state.panel_ranking(&entry.target);
                            applies || rank.favorite || rank.uses > 0 || rank.last_used > 0
                        })
                    };
                    matched.then_some(i)
                }),
        );
    }
    if !needle.is_empty() {
        // Explicit text routes follow normal matches. Looking up this command by its
        // full name or identifier keeps its ordinary invocation and original selection.
        visible.extend(
            (ordinary..candidates.len())
                .filter(|&i| !candidates[i].search.lines().any(|name| name == needle)),
        );
    } else if !browse_all {
        visible.sort_by_cached_key(|&i| {
            let target = &candidates[i].entry.target;
            let rank = state.panel_ranking(target);
            std::cmp::Reverse(state.activity.desktop.home_order.rank(
                rank.favorite,
                rank.uses,
                rank.last_used,
            ))
        });
    }
}

#[derive(Clone, Copy)]
enum MenuAction {
    Favorite,
    Parameters,
    Rename,
    Bind,
    Unbind,
}

pub(super) struct Palette {
    previous: Previous,
    activation: Option<PanelActivation>,
    layer: Option<activation::Layer>,
    handoff: Option<Arc<Source>>,
    state: Arc<LibraryState>,
    commands: Sender<Command>,
    owner: (WeakEntity<LibraryWindow>, AnyWindowHandle),
    context: PanelContext,
    query: TextEntry,
    last_query: String,
    candidates: Arc<Vec<Candidate>>,
    visible: Vec<usize>,
    selected: Option<Choice>,
    pressed: Option<Choice>,
    browse_all: bool,
    menu: Option<usize>,
    editor: Option<Editor>,
    shortcut_recording: Option<ShortcutRecording>,
    shortcut_focus: gpui_kit::FocusHandle,
    confirm: Option<String>,
    cancel_focus: gpui_kit::FocusHandle,
    pending: bool,
    error: Option<String>,
    info: Option<String>,
    scroll: UniformListScrollHandle,
    _keys: Subscription,
}

impl Drop for Palette {
    fn drop(&mut self) {
        if let Some(request) = self.activation.take() {
            request.cancel();
        }
        if let Some(source) = self.handoff.take()
            && !source.released()
            && !source.expected_target()
            && !source.transitioning()
        {
            source.cancel();
        }
        if let Some(token) = self.confirm.take() {
            let _ = self
                .commands
                .send(Command::Activity(ActivityCommand::Dismiss(token)));
        }
    }
}

impl Palette {
    fn new(
        state: Arc<LibraryState>,
        candidates: Arc<Vec<Candidate>>,
        commands: Sender<Command>,
        owner: (WeakEntity<LibraryWindow>, AnyWindowHandle),
        previous: Previous,
        context: TargetContext,
        start: PaletteStart,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial_query = match &start {
            PaletteStart::Preview { query, .. } => query.clone(),
            _ => String::new(),
        };
        let query = TextEntry::plain(&initial_query, lesportal_ui::zh!("palette.query"), w, cx);
        query.on_change(w, cx, |p, w, cx| {
            let query = p.query.value(cx).to_string();
            if p.last_query == query {
                return;
            }
            let previous = std::mem::replace(&mut p.last_query, query);
            p.browse_all = false;
            p.menu = None;
            p.shortcut_recording = None;
            p.pressed = None;
            p.error = None;
            p.info = None;
            ScrollContainer::cancel(w, cx);
            p.filter(true, Some(&previous), cx);
            cx.notify();
        });
        cx.observe_window_activation(w, |p, w, cx| {
            if p.activation.is_none() && p.handoff.is_none() {
                p.sync_layer(w, cx);
            }
            if !w.is_window_active() {
                if p.activation.is_some() {
                    // The native verification owns cancellation and cleanup until it completes.
                    return;
                }
                if let Some(source) = &p.handoff {
                    if source.released() || source.expected_target() || !source.cancelled() {
                        return;
                    }
                    source.cancel();
                }
                if p.state.activity.desktop.close_on_blur {
                    w.remove_window();
                }
            }
        })
        .detach();
        // Intercept this window's navigation before the focused input's key bindings.
        let own = w.window_handle();
        let view = cx.weak_entity();
        let keys = cx.intercept_keystrokes(move |event, w, app| {
            if w.window_handle() != own || event.input_preference == InputPreference::CharacterInput
            {
                return;
            }
            let _ = view.update(app, |p, cx| {
                if p.on_key(&event.keystroke, w, cx) {
                    ScrollContainer::cancel(w, cx);
                    cx.stop_propagation();
                    w.prevent_default();
                }
            });
        });
        let info = context.unavailable.clone();
        if let Some(chord) = &context.windows.chord {
            chord.present(crate::desktop::interaction::Origin::new(w).hwnd());
        }
        let mut p = Self {
            previous,
            activation: None,
            layer: None,
            handoff: None,
            state,
            commands,
            owner,
            context: context.into(),
            query,
            last_query: initial_query,
            candidates,
            visible: vec![],
            selected: None,
            pressed: None,
            browse_all: matches!(
                start,
                PaletteStart::Preview {
                    browse_all: true,
                    ..
                }
            ),
            menu: None,
            editor: None,
            shortcut_recording: None,
            shortcut_focus: cx.focus_handle(),
            confirm: None,
            cancel_focus: cx.focus_handle(),
            pending: false,
            error: None,
            info,
            scroll: UniformListScrollHandle::new(),
            _keys: keys,
        };
        p.filter(true, None, cx);
        p.query.focus_handle(cx).focus(w, cx);
        if let PaletteStart::Edit(id) = start {
            if let Some(c) = p.candidates.iter().find(|c| c.entry.target == id) {
                p.selected = Some(c.choice());
                p.open_editor(EditMode::Parameters, w, cx);
            } else {
                p.error = Some(lesportal_ui::zh!("palette.unavailable").into());
            }
        } else if let PaletteStart::Preview { selected, .. } = start {
            p.selected = Some(selected);
            if let Some(row) = p
                .visible
                .iter()
                .position(|&i| Some(p.candidates[i].choice()) == p.selected)
            {
                p.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
            } else {
                p.stale(cx);
            }
        }
        p
    }
    fn filter(&mut self, reset: bool, previous: Option<&str>, cx: &mut Context<Self>) {
        search_index(
            &self.candidates,
            &self.query.value(cx),
            self.browse_all,
            &self.context,
            &self.state,
            previous,
            &mut self.visible,
        );
        // Asynchronous refresh preserves even an unavailable selection until explicit navigation.
        if reset || self.selected.is_none() {
            self.selected = self.visible.first().map(|&i| self.candidates[i].choice());
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
    }
    fn candidate(&self, c: &Choice) -> Option<&Candidate> {
        self.candidates.iter().find(|e| e.matches_choice(c))
    }
    fn current(&self) -> Option<&Candidate> {
        self.selected.as_ref().and_then(|c| self.candidate(c))
    }
    fn stale(&mut self, cx: &mut Context<Self>) {
        self.error = Some(
            self.selected
                .as_ref()
                .and_then(|c| self.state.panel_input(&c.id).err())
                .unwrap_or_else(|| lesportal_ui::zh!("palette.stale").into()),
        );
        cx.notify();
    }
    fn move_selection(&mut self, next: bool) {
        let Some(last) = self.visible.len().checked_sub(1) else {
            return;
        };
        let index = self.selected.as_ref().and_then(|c| {
            self.visible
                .iter()
                .position(|i| self.candidates[*i].matches_choice(c))
        });
        let index = match (index, next) {
            (Some(i), true) => (i + 1).min(last),
            (Some(i), false) => i.saturating_sub(1),
            (None, true) => 0,
            (None, false) => last,
        };
        self.selected = Some(self.candidates[self.visible[index]].choice());
        self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        self.error = None;
    }
    fn restore_focus(&self, w: &mut Window, cx: &mut Context<Self>) {
        let input = self
            .editor
            .as_ref()
            .and_then(|e| e.inputs().last())
            .unwrap_or_else(|| self.query.clone());
        input.focus_handle(cx).focus(w, cx);
    }
    fn leave_editor(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.editor = None;
        self.query.focus_handle(cx).focus(w, cx);
    }
    fn on_key(&mut self, key: &Keystroke, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.shortcut_recording.is_some() {
            return false;
        }
        let Some(nav) = self.state.activity.desktop.navigation(key, |binding| {
            cx.keyboard_mapper().map_key_equivalent(binding, true)
        }) else {
            return false;
        };
        // Leave the composition editor in control of Enter, Esc and the arrows.
        let mut inputs = vec![self.query.clone()];
        if let Some(editor) = &self.editor {
            inputs.extend(editor.inputs());
        }
        if inputs.into_iter().any(|input| input.composing(w, cx)) {
            return false;
        }
        if matches!(nav, Navigation::Close) {
            if self.pending {
                if let Some(source) = &self.handoff {
                    source.cancel();
                    w.remove_window();
                }
                return true;
            }
            if let Some(token) = self.confirm.take() {
                let _ = self
                    .commands
                    .send(Command::Activity(ActivityCommand::Dismiss(token)));
                self.restore_focus(w, cx);
            } else if self.editor.is_some() {
                self.leave_editor(w, cx);
            } else if self.menu.take().is_none() {
                w.remove_window();
            }
            cx.notify();
            return true;
        }
        if self.pending || self.confirm.is_some() || self.editor.is_some() {
            return false;
        }
        let query_focused = self.query.focus_handle(cx).is_focused(w);
        match nav {
            Navigation::Focus => self.query.focus_handle(cx).focus(w, cx),
            Navigation::Previous | Navigation::Next => {
                let next = matches!(nav, Navigation::Next);
                if let Some(i) = self.menu {
                    if self.shortcut_focus.is_focused(w) {
                        self.query.focus_handle(cx).focus(w, cx);
                    }
                    self.menu = Some(if next {
                        (i + 1).min(self.menu_actions().len().saturating_sub(1))
                    } else {
                        i.saturating_sub(1)
                    });
                } else {
                    self.move_selection(next);
                }
            }
            Navigation::Menu => {
                if self.menu.take().is_none() {
                    self.open_menu(w, cx);
                }
            }
            Navigation::Submit if query_focused => {
                if let Some(i) = self.menu {
                    if let Some((a, _)) = self.menu_actions().get(i) {
                        self.apply_menu(*a, w, cx);
                    }
                } else if let Some(c) = self.selected.clone() {
                    self.submit(c, None, w, cx);
                } else if self.candidates.is_empty() {
                    self.show_library(w, cx);
                } else if self.query.value(cx).trim().is_empty() {
                    self.browse_all = true;
                    self.filter(true, None, cx);
                }
            }
            _ => return false,
        }
        cx.notify();
        true
    }
    fn show_library(&self, w: &mut Window, cx: &mut Context<Self>) {
        self.show_library_page(false, w, cx);
    }

    fn show_library_page(&self, scripts: bool, w: &mut Window, cx: &mut Context<Self>) {
        let (owner, handle) = self.owner.clone();
        let layer = self.layer.clone();
        let commands = self.commands.clone();
        let generation = PanelActivation::latest_id();
        let layer_id = layer.as_ref().map(activation::Layer::id);
        let hwnd = lesportal_ui::foreground_window_handle(w) as usize;
        cx.spawn_in(w, async move |view, cx| {
            let current = || generation == PanelActivation::latest_id();
            if !current()
                || crate::desktop::foreground::front() != hwnd
                || !view
                    .read_with(cx, |p, _| {
                        p.layer.as_ref().map(activation::Layer::id) == layer_id
                    })
                    .unwrap_or(false)
            {
                return;
            }
            if let Some(layer) = layer {
                layer.lower(&commands);
            }
            if !current()
                || crate::desktop::foreground::front() != hwnd
                || cx.update(|w, _| w.remove_window()).is_err()
                || !current()
            {
                return;
            }
            let desktop = handle.update(cx, |_, w, app| {
                owner.update(app, |v, cx| {
                    if scripts {
                        v.open_script_settings(w, cx);
                    } else {
                        v.navigate(ShellPage::Manage, cx);
                    }
                    if v.desktop.is_none() {
                        w.activate_window();
                    }
                    cx.notify();
                    v.desktop.clone()
                })
            });
            if let Ok(Ok(Some(desktop))) = desktop
                && current()
            {
                desktop.reveal();
            }
        })
        .detach();
    }
    fn await_submit(
        &mut self,
        build: impl FnOnce(async_channel::Sender<Result<PanelReceipt, String>>) -> PanelCommand,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending {
            return;
        }
        if let Some(request) = self.activation.take() {
            let hwnd = lesportal_ui::foreground_window_handle(w) as usize;
            if crate::desktop::foreground::front() != hwnd || request.check(hwnd).is_err() {
                self.activation = Some(request);
                return;
            }
            request.cancel();
        }
        let (send, recv) = async_channel::bounded(1);
        let origin = crate::desktop::interaction::Origin::new(w);
        let source = Source::panel(self.previous, origin.clone());
        let command = Command::FromForeground(
            source.clone(),
            Box::new(Command::FromSurface(
                Arc::downgrade(&origin),
                Box::new(Command::Panel(build(send))),
            )),
        );
        self.error = None;
        self.pending = true;
        self.handoff = Some(source.clone());
        cx.notify();
        let commands = self.commands.clone();
        let layer = self.layer.clone();
        cx.spawn_in(w, async move |view, cx| {
            if !matches!(
                view.read_with(cx, |p, _| p
                    .handoff
                    .as_ref()
                    .is_some_and(|s| Arc::ptr_eq(s, &source))),
                Ok(true)
            ) {
                return;
            }
            if source.done() {
                let _ = cx.update(|w, app| {
                    view.update(app, |p, cx| {
                        p.handoff = None;
                        p.pending = false;
                        p.sync_layer(w, cx);
                        cx.notify();
                    })
                });
                return;
            }
            // Retire the panel's temporary Z order before a plugin can create its window.
            if layer.is_some_and(|layer| !layer.lower(&commands)) {
                source.cancel();
                let _ = cx.update(|w, _| w.remove_window());
                return;
            }
            let receipt = if commands.send(command).is_err() {
                Err(lesportal_ui::zh!("palette.disconnected").into())
            } else {
                recv.recv()
                    .await
                    .unwrap_or_else(|_| Err(lesportal_ui::zh!("palette.noReceipt").into()))
            };
            let outcome = if matches!(&receipt, Ok(PanelReceipt::Submitted(_))) && source.enrolled()
            {
                Some(source.completion.recv().await.unwrap_or("unavailable"))
            } else {
                None
            };
            let orphan = match &receipt {
                Ok(PanelReceipt::Confirmation(t)) => Some(t.clone()),
                _ => None,
            };
            let shown = cx.update(|w, app| {
                view.update(app, |p, cx| {
                    p.pending = false;
                    p.handoff = None;
                    match receipt {
                        Ok(PanelReceipt::Submitted(_))
                            if outcome.is_some_and(|s| !matches!(s, "activated" | "legacy")) =>
                        {
                            if source.released()
                                || (outcome == Some("cancelled")
                                    && p.state.activity.desktop.close_on_blur)
                            {
                                w.remove_window();
                            } else if outcome != Some("cancelled") {
                                let title = p
                                    .current()
                                    .map_or(lesportal_ui::zh!("palette.target"), |choice| {
                                        choice.entry.title.as_str()
                                    });
                                p.error = Some(format!(
                                    lesportal_ui::zh!("foreground.failed"),
                                    title = title
                                ));
                            }
                        }
                        Ok(PanelReceipt::Submitted(_execution)) => {
                            let chord = p.context.windows.chord.as_ref();
                            if let Some(chord) = chord {
                                chord.release(origin.hwnd());
                            }
                            origin.hide_transient();
                            if let Some(chord) = chord {
                                chord.retire();
                            }
                            w.remove_window();
                        }
                        Ok(PanelReceipt::ScriptSettings) => {
                            p.show_library_page(true, w, cx);
                            return;
                        }
                        Ok(PanelReceipt::Confirmation(token)) => {
                            p.confirm = Some(token);
                            p.cancel_focus.focus(w, cx);
                            p.menu = None;
                        }
                        Err(e) => {
                            p.error = Some(e);
                            p.restore_focus(w, cx);
                        }
                    }
                    p.sync_layer(w, cx);
                    cx.notify();
                })
            });
            if !matches!(shown, Ok(Ok(())))
                && let Some(t) = orphan
            {
                let _ = commands.send(Command::Activity(ActivityCommand::Dismiss(t)));
            }
        })
        .detach();
    }
    fn submit(&mut self, c: Choice, input: Option<Value>, w: &mut Window, cx: &mut Context<Self>) {
        if self.candidate(&c).is_none() {
            self.stale(cx);
            return;
        }
        if self.editor.is_none()
            && !self
                .visible
                .iter()
                .any(|&i| self.candidates[i].matches_choice(&c))
        {
            self.error = Some(lesportal_ui::zh!("palette.filtered").into());
            cx.notify();
            return;
        }
        let mut context = self.context.clone();
        if c.use_query && input.is_none() {
            context.palette_text = Some(self.query.value(cx).to_string());
        }
        self.await_submit(
            |reply| PanelCommand::Submit {
                target: c.id,
                contract: c.contract,
                input,
                context,
                reply,
            },
            w,
            cx,
        );
    }
    fn open_menu(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.current().is_none() {
            self.stale(cx);
            return;
        }
        self.error = None;
        self.menu = Some(0);
        self.query.focus_handle(cx).focus(w, cx);
        cx.notify();
    }
    fn menu_binding(&self) -> Option<&crate::catalog::activity::Binding> {
        let target = &self.current()?.entry.target;
        self.state.activity.bindings.iter().find(|b| {
            b.plugin == target.plugin && b.action == target.action && b.config == target.config
        })
    }

    fn menu_registration_status(&self, cx: &App) -> Option<Label> {
        if self.pending || self.shortcut_recording.is_some() {
            return None;
        }
        let binding = self.menu_binding()?;
        let owner = self.owner.0.upgrade()?;
        let owner = owner.read(cx);
        let registered = owner
            .desktop
            .as_ref()
            .map(|d| d.registered_keys())
            .unwrap_or_default();
        let (status, error) = owner.shortcut_registration(binding, &registered);
        let (text, color) = match error {
            Some(reason) => (format!("{status} · {reason}"), cx.theme().danger),
            None => (status.to_owned(), cx.theme().muted_foreground),
        };
        Some(
            Label::new(text)
                .min_w_0()
                .max_w_full()
                .whitespace_normal()
                .text_size(lesportal_ui::SECONDARY_TEXT_SIZE)
                .text_color(color),
        )
    }

    fn menu_actions(&self) -> Vec<(MenuAction, String)> {
        let Some(c) = self.current() else {
            return vec![];
        };
        if c.use_query {
            return vec![(
                MenuAction::Parameters,
                lesportal_ui::zh!("palette.parameters").into(),
            )];
        }
        let e = &c.entry;
        let mut ops = vec![(
            MenuAction::Favorite,
            if self.state.favorites.contains(&e.target) {
                lesportal_ui::zh!("palette.unfavorite")
            } else {
                lesportal_ui::zh!("palette.favorite")
            }
            .into(),
        )];
        if !e.target.is_script() {
            ops.push((
                MenuAction::Parameters,
                lesportal_ui::zh!("palette.parameters").into(),
            ));
        }
        if e.target.config.is_some() && !e.target.is_script() {
            ops.push((
                MenuAction::Rename,
                lesportal_ui::zh!("palette.rename").into(),
            ));
        }
        let bound = self.menu_binding();
        let label = if self.shortcut_recording.is_some() {
            lesportal_ui::zh!("shortcut.pressKeys").into()
        } else if self.pending {
            lesportal_ui::zh!("shortcut.saving").into()
        } else if let Some(binding) = bound {
            format!(
                "{} · {}",
                lesportal_ui::zh!("detail.changeShortcut"),
                binding.key
            )
        } else {
            lesportal_ui::zh!("palette.bind").into()
        };
        if self
            .state
            .entrypoint_enabled(&e.target, lesportal_protocol::ActionEntrypoint::Shortcut)
        {
            ops.push((MenuAction::Bind, label));
        }
        if bound.is_some() {
            ops.push((
                MenuAction::Unbind,
                lesportal_ui::zh!("palette.unbind").into(),
            ));
        }
        ops
    }
    fn apply_menu(&mut self, action: MenuAction, w: &mut Window, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        let Some(c) = self.current() else {
            self.stale(cx);
            return;
        };
        let choice = c.choice();
        let enabled = !self.state.favorites.contains(&choice.id);
        if !matches!(action, MenuAction::Bind) {
            self.shortcut_recording = None;
            self.menu = None;
        }
        match action {
            MenuAction::Favorite => self.mutate(
                |r| PanelCommand::Favorite {
                    target: choice.id,
                    enabled,
                    reply: Some(r),
                },
                lesportal_ui::zh!("palette.favoriteSaved"),
                w,
                cx,
            ),
            MenuAction::Unbind => self.mutate(
                |r| PanelCommand::Bind {
                    target: choice.id,
                    key: None,
                    expected_contract: None,
                    reply: Some(r),
                },
                lesportal_ui::zh!("palette.unbound"),
                w,
                cx,
            ),
            MenuAction::Parameters => self.open_editor(EditMode::Parameters, w, cx),
            MenuAction::Rename => self.open_editor(EditMode::Rename, w, cx),
            MenuAction::Bind => self.record_shortcut(choice, w, cx),
        }
    }
    fn record_shortcut(&mut self, choice: Choice, w: &mut Window, cx: &mut Context<Self>) {
        if self.shortcut_recording.take().is_some() {
            cx.notify();
            return;
        }
        if !self
            .state
            .entrypoint_enabled(&choice.id, lesportal_protocol::ActionEntrypoint::Shortcut)
        {
            self.error = Some(lesportal_ui::zh!("shortcut.entrypointDisabled").into());
            cx.notify();
            return;
        }
        self.error = None;
        self.info = None;
        self.menu = self
            .menu_actions()
            .iter()
            .position(|(action, _)| matches!(action, MenuAction::Bind));
        let recording = ShortcutRecording::start(
            w,
            cx,
            &self.shortcut_focus,
            self.commands.clone(),
            choice.id.plugin.clone(),
            Self::cancel_shortcut_recording,
            move |p, result, w, cx| {
                p.shortcut_recording = None;
                if p.menu.is_none() || p.selected.as_ref() != Some(&choice) {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(Some(key)) if p.candidate(&choice).is_some() => p.mutate(
                        |reply| PanelCommand::Bind {
                            target: choice.id,
                            key: Some(key),
                            expected_contract: Some(choice.contract),
                            reply: Some(reply),
                        },
                        lesportal_ui::zh!("form.bound"),
                        w,
                        cx,
                    ),
                    Ok(Some(_)) => p.stale(cx),
                    Ok(None) => {}
                    Err(reason) => p.error = Some(reason),
                }
                cx.notify();
            },
        );
        match recording {
            Ok(recording) => self.shortcut_recording = Some(recording),
            Err(reason) => self.error = Some(reason),
        }
        cx.notify();
    }
    fn cancel_shortcut_recording(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.shortcut_recording = None;
        cx.notify();
    }
    fn mutate(
        &mut self,
        build: impl FnOnce(async_channel::Sender<Result<(), String>>) -> PanelCommand,
        ok: &'static str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending {
            return;
        }
        let (tx, rx) = async_channel::bounded(1);
        if self.commands.send(Command::Panel(build(tx))).is_err() {
            self.error = Some(lesportal_ui::zh!("palette.disconnected").into());
            cx.notify();
            return;
        }
        self.pending = true;
        self.error = None;
        cx.notify();
        cx.spawn_in(w, async move |view, cx| {
            let result = rx
                .recv()
                .await
                .unwrap_or_else(|_| Err(lesportal_ui::zh!("palette.noReply").into()));
            let _ = cx.update(|w, app| {
                view.update(app, |p, cx| {
                    p.pending = false;
                    match result {
                        Ok(()) => {
                            p.info = Some(ok.into());
                            if p.menu.is_none() {
                                p.leave_editor(w, cx);
                            }
                        }
                        Err(e) => {
                            p.error = Some(e);
                            if p.menu.is_none() {
                                p.restore_focus(w, cx);
                            }
                        }
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }

    fn result_rows(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let render = cx.processor(|p, range: std::ops::Range<usize>, _, cx| {
            range
                .map(|i| {
                    let c = &p.candidates[p.visible[i]];
                    let e = &c.entry;
                    let choice = c.choice();
                    let selected = p.selected.as_ref() == Some(&choice);
                    let down = choice.clone();
                    let up = choice.clone();
                    let mut detail = vec![e.plugin_name.as_str()];
                    if e.target.config.is_some() {
                        detail.push(&e.action_title);
                    }
                    let rank = p.state.panel_ranking(&e.target);
                    if rank.favorite {
                        detail.push(lesportal_ui::zh!("palette.favorite"));
                    }
                    if rank.uses > 0 {
                        detail.push(lesportal_ui::zh!("palette.recent"));
                    }
                    if rank.uses > 1 {
                        detail.push(lesportal_ui::zh!("palette.frequent"));
                    }
                    if !c.use_query && e.context_match(&p.context) == Some(true) {
                        detail.push(lesportal_ui::zh!("palette.contextual"));
                    }
                    let description = detail.join(" · ");
                    let title = c.row_title();
                    ListItem::new(format!("target-{:?}-{}", e.target, c.use_query))
                        .accessibility_label(format!("{title} · {description}"))
                        .selected(selected)
                        .h(lesportal_ui::RESULT_ROW_HEIGHT)
                        .w_full()
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .child(Label::new(title).truncate())
                                .child(
                                    Label::new(description)
                                        .truncate()
                                        .text_size(lesportal_ui::SECONDARY_TEXT_SIZE)
                                        .text_color(cx.theme().muted_foreground),
                                ),
                        )
                        .when(selected, |row| {
                            row.child(
                                Label::new(
                                    p.state
                                        .activity
                                        .desktop
                                        .nav_key(Navigation::Submit)
                                        .to_owned(),
                                )
                                .text_size(lesportal_ui::SECONDARY_TEXT_SIZE)
                                .text_color(cx.theme().muted_foreground),
                            )
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |p, _, w, cx| {
                                if p.pending {
                                    return;
                                }
                                p.shortcut_recording = None;
                                p.selected = Some(down.clone());
                                p.pressed = Some(down.clone());
                                p.query.focus_handle(cx).focus(w, cx);
                                p.error = None;
                                cx.notify();
                            }),
                        )
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(move |p, _, w, cx| {
                                if p.pressed.take().as_ref() == Some(&up) {
                                    p.submit(up.clone(), None, w, cx);
                                }
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |p, _, w, cx| {
                                if p.pending {
                                    return;
                                }
                                p.shortcut_recording = None;
                                p.selected = Some(choice.clone());
                                p.open_menu(w, cx);
                            }),
                        )
                })
                .collect::<Vec<_>>()
        });
        let list = uniform_list("palette-results", self.visible.len(), render)
            .flex_grow(1.)
            .min_h(px(0.));
        ScrollContainer::uniform_list(list, &self.scroll)
    }

    fn result_area(&self, window: &Window, cx: &mut Context<Self>) -> gpui_kit::Div {
        let mut body = div()
            .bg(ReadingSurface::List.color(window, cx))
            .flex()
            .flex_col()
            .flex_grow(1.)
            .min_h(px(0.))
            .overflow_hidden();
        if !self.visible.is_empty() {
            body = body.child(self.result_rows(cx));
        } else {
            let (title, description) = if !self.state.writable && self.state.notice.is_some() {
                (
                    lesportal_ui::zh!("palette.errorTitle"),
                    lesportal_ui::zh!("palette.errorHint"),
                )
            } else if !self.state.writable {
                (
                    lesportal_ui::zh!("palette.loadingTitle"),
                    lesportal_ui::zh!("palette.loadingHint"),
                )
            } else if self.candidates.is_empty() {
                (
                    lesportal_ui::zh!("palette.empty"),
                    lesportal_ui::zh!("palette.emptyHint"),
                )
            } else if self.query.value(cx).trim().is_empty() {
                (
                    lesportal_ui::zh!("palette.homeEmpty"),
                    lesportal_ui::zh!("palette.homeHint"),
                )
            } else {
                (
                    lesportal_ui::zh!("palette.noMatch"),
                    lesportal_ui::zh!("palette.matchHint"),
                )
            };
            let mut empty = Empty::new().header(
                EmptyHeader::new()
                    .title(EmptyTitle::new().child(Label::new(title)))
                    .description(EmptyDescription::new().child(Label::new(description))),
            );
            if self.candidates.is_empty() {
                empty = empty.content(
                    EmptyContent::new().child(
                        Button::new("palette-import")
                            .outline()
                            .label(lesportal_ui::zh!("palette.import"))
                            .on_click(cx.listener(|p, _, w, cx| p.show_library(w, cx))),
                    ),
                );
            }
            body = body.child(empty);
        }
        body.on_mouse_up(
            MouseButton::Left,
            cx.listener(|p, _, _, _| p.pressed = None),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|p, _, _, _| {
                p.pressed = None;
            }),
        )
    }
}

impl Render for Palette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut page = div()
            .id("command-palette")
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .font_family("Microsoft YaHei UI")
            .text_color(cx.theme().foreground)
            .p_3();
        if self.confirm.is_some() {
            let title = self
                .current()
                .map(|c| c.entry.title.as_str())
                .unwrap_or(lesportal_ui::zh!("palette.target"));
            page = page
                .child(
                    Label::new(format!(
                        lesportal_ui::zh!("palette.confirmTitle"),
                        title = title
                    ))
                    .text_lg(),
                )
                .child(Label::new(lesportal_ui::zh!("palette.risk")))
                .children(
                    self.state
                        .activity
                        .prompt
                        .as_ref()
                        .filter(|p| self.confirm.as_ref() == Some(&p.token))
                        .and_then(|p| p.action_notice.clone())
                        .map(Label::new),
                )
                .child(
                    Button::new("confirm-panel-risk")
                        .primary()
                        .label(lesportal_ui::zh!("palette.confirm"))
                        .disabled(
                            self.pending
                                || !self
                                    .state
                                    .activity
                                    .prompt
                                    .as_ref()
                                    .is_some_and(|p| self.confirm.as_ref() == Some(&p.token)),
                        )
                        .on_click(cx.listener(|p, _, w, cx| {
                            if let Some(token) = p.confirm.take() {
                                p.await_submit(
                                    |reply| PanelCommand::Confirm { token, reply },
                                    w,
                                    cx,
                                );
                            }
                        })),
                )
                .child(
                    Button::new("decline-panel-risk")
                        .track_focus(&self.cancel_focus)
                        .outline()
                        .label(lesportal_ui::zh!("palette.cancel"))
                        .on_click(cx.listener(|p, _, w, cx| {
                            if let Some(token) = p.confirm.take() {
                                let _ = p
                                    .commands
                                    .send(Command::Activity(ActivityCommand::Dismiss(token)));
                            }
                            p.restore_focus(w, cx);
                            cx.notify();
                        })),
                );
        } else if let Some(editor) = &self.editor {
            page = page.child(editor.view(self.pending, cx));
        } else {
            page = page
                .child(self.query.control(
                    lesportal_ui::zh!("palette.queryLabel"),
                    self.candidates.last().is_some_and(|c| c.use_query),
                    self.pending,
                    |input| input.bg(cx.theme().colors.list).cleanable(true),
                ))
                .child(self.result_area(window, cx));
            if let Some(menu) = self.menu {
                let mut actions = div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .p_2()
                    .border_1()
                    .border_color(cx.theme().border);
                for (i, (action, label)) in self.menu_actions().into_iter().enumerate() {
                    let button = Button::new(("palette-operation", i))
                        .outline()
                        .disabled(self.pending)
                        .when(matches!(action, MenuAction::Bind), |button| {
                            button.track_focus(&self.shortcut_focus)
                        })
                        .selected(i == menu)
                        .toggled(i == menu)
                        .label(label)
                        .on_click(cx.listener(move |p, _, w, cx| p.apply_menu(action, w, cx)));
                    if matches!(action, MenuAction::Bind) {
                        actions =
                            actions.child(
                                div()
                                    .flex()
                                    .when(self.shortcut_recording.is_some(), |target| {
                                        target.on_mouse_down_out(cx.listener(|p, _, w, cx| {
                                            p.cancel_shortcut_recording(w, cx)
                                        }))
                                    })
                                    .child(button),
                            );
                        actions = actions.children(self.menu_registration_status(cx));
                    } else {
                        actions = actions.child(button);
                    }
                }
                page = page.child(actions);
            }
            let mut controls = div().flex().flex_wrap().items_center().gap_2();
            if !self.candidates.is_empty() {
                controls = controls.child(
                    Button::new("browse-actions")
                        .ghost()
                        .label(if self.browse_all {
                            lesportal_ui::zh!("palette.home")
                        } else {
                            lesportal_ui::zh!("palette.browse")
                        })
                        .disabled(self.pending)
                        .on_click(cx.listener(|p, _, w, cx| {
                            let browse = !p.browse_all;
                            p.last_query.clear();
                            if !p.query.value(cx).is_empty() {
                                p.query.clear(w, cx);
                            }
                            p.menu = None;
                            p.shortcut_recording = None;
                            p.error = None;
                            p.browse_all = browse;
                            p.filter(true, None, cx);
                            p.query.focus_handle(cx).focus(w, cx);
                            cx.notify();
                        })),
                );
            }
            controls = controls.child(
                Button::new("palette-more")
                    .outline()
                    .label(lesportal_ui::zh!("palette.more"))
                    .disabled(self.current().is_none() || self.pending)
                    .on_click(cx.listener(|p, _, w, cx| {
                        if p.menu.take().is_some() {
                            p.shortcut_recording = None;
                            cx.notify();
                        } else {
                            p.open_menu(w, cx);
                        }
                    })),
            );
            let keys = &self.state.activity.desktop;
            controls = controls.child(
                Label::new(format!(
                    lesportal_ui::zh!("palette.keys"),
                    keys.nav_key(Navigation::Submit),
                    keys.nav_key(Navigation::Menu),
                    keys.nav_key(Navigation::Close)
                ))
                .text_xs()
                .text_color(cx.theme().muted_foreground),
            );
            page = page.child(controls);
        }
        if self.selected.is_some() && self.current().is_none() && self.error.is_none() {
            page = page.child(
                Label::new(lesportal_ui::zh!("palette.selectAgain"))
                    .text_size(lesportal_ui::SECONDARY_TEXT_SIZE)
                    .text_color(cx.theme().danger),
            );
        }
        if let Some(reason) = &self.error {
            page = page.child(
                Label::new(reason.clone())
                    .text_size(lesportal_ui::SECONDARY_TEXT_SIZE)
                    .text_color(cx.theme().danger),
            );
        } else if let Some(info) = &self.info {
            page = page.child(
                Label::new(info.clone())
                    .text_size(lesportal_ui::SECONDARY_TEXT_SIZE)
                    .text_color(cx.theme().muted_foreground),
            );
        }
        page
    }
}

#[cfg(test)]
mod text_route_tests {
    use super::*;
    use serde_json::json;

    fn package(id: &str, accepts_text: bool) -> InstalledPackage {
        let mut raw: Value = serde_json::from_slice(include_bytes!(
            "../../../../examples/process-plugin/package/manifest.json"
        ))
        .unwrap();
        raw["pluginId"] = json!(id);
        raw["runtime"] = json!({"mode":"onDemand"});
        raw["requiredFeatures"]
            .as_array_mut()
            .unwrap()
            .push(json!("runtime.control"));
        if accepts_text {
            raw["optionalFeatures"]
                .as_array_mut()
                .unwrap()
                .push(json!("palette.textInput"));
            raw["extensions"]["palette.textInput"] =
                json!({"echo":{"field":"text","match":"nonEmptyText"}});
        }
        InstalledPackage {
            manifest: serde_json::from_value(raw).unwrap(),
            enabled: true,
            source: String::from("fixture"),
            content_hash: String::from("synthetic"),
            configs: Default::default(),
            named_configs: Default::default(),
            unavailable_configs: Default::default(),
            settings: Default::default(),
            unavailable_settings: vec![],
            saved_secrets: vec![],
            pending_uninstall: None,
        }
    }

    #[test]
    fn command_and_text_candidates_keep_distinct_identity_through_search_and_preview() {
        let mut state = LibraryState::default();
        state.packages = vec![package("example.a", true), package("example.b", false)];
        let index = build_index(&state);
        let echo = |c: &&Candidate| c.entry.target.action == "echo";
        let routes = index.iter().filter(echo).collect::<Vec<_>>();
        assert_eq!(routes.len(), 3);
        assert_eq!(routes[0].row_title(), routes[1].row_title());
        assert!(!routes[0].matches_choice(&routes[1].choice()));
        assert!(!routes[0].matches_choice(&routes[2].choice()));
        let mut visible = vec![];
        let context = PanelContext::default();
        search_index(&index, "echo", false, &context, &state, None, &mut visible);
        assert!(visible.iter().all(|&i| !index[i].use_query));
        search_index(&index, "ec", false, &context, &state, None, &mut visible);
        assert!(index[*visible.last().unwrap()].use_query);
        search_index(
            &index,
            "echo\r\n\r\nkeep this",
            false,
            &context,
            &state,
            Some("ec"),
            &mut visible,
        );
        assert_eq!(visible.len(), 1);
        let preview_choice = index[visible[0]].choice();
        assert!(routes[2].matches_choice(&preview_choice));
        assert!(!routes[1].matches_choice(&preview_choice));
    }
}
