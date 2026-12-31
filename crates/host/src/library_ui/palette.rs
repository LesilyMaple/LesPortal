mod activation;
mod editor;
pub(crate) mod icons;
mod motion;
mod operations;
mod placement;
mod result_list;
mod result_row;
pub(super) mod surface;
mod text_entry;
pub(super) use icons::{action_tile, kit_icon, plugin_icon, plugin_tile};
pub(super) use motion::SelectionMotion;
pub(super) use result_row::result_row_height;
pub(super) use text_entry::TextEntry;

use super::shortcut_recording::ShortcutRecording;
use super::*;
use crate::desktop::foreground::{Previous, Source};
use crate::{
    desktop::{Navigation, PanelActivation, TargetContext},
    library::{ActivityCommand, PanelCommand, PanelContext, PanelEntry, PanelReceipt, TargetId},
};
use editor::{EditMode, Editor};
use gpui_kit::component::input::{InputEvent, Rope};
use gpui_kit::{
    AnyWindowHandle, App, EntityInputHandler, Focusable, InputPreference, Keystroke, MouseButton,
    ScrollStrategy, Subscription, UniformListScrollHandle, WeakEntity, px, uniform_list,
};
use lesportal_protocol::ActionDefinition;
use lesportal_ui::{ScrollContainer, design};

pub(super) const DEFAULT_WIDTH: gpui_kit::Pixels = px(584.);
const DEFAULT_HEIGHT: gpui_kit::Pixels = px(400.);
pub(super) const DEFAULT_ROWS: f32 = 6.;

#[derive(Clone, Copy)]
pub(super) struct ParameterForm {
    pub has_fields: bool,
    pub can_save: bool,
    pub can_save_json: bool,
}

impl ParameterForm {
    pub(super) fn for_action(action: &ActionDefinition) -> Option<Self> {
        let input = &action.input;
        let has_fields = !input.properties().is_empty();
        // An open object with no declared fields can still be edited as raw JSON.
        let extra = input.allows_additional_properties();
        if !has_fields && !extra {
            return None;
        }
        let public = input.accepts_public_value();
        let can_save = public
            && input
                .properties()
                .values()
                .any(|f| f.accepts_public_value());
        Some(Self {
            has_fields,
            can_save,
            can_save_json: can_save || (extra && public),
        })
    }
}

impl LibraryWindow {
    pub(super) fn pending_panel_failure(&self, execution: &str, cx: &App) -> bool {
        self.palette
            .as_ref()
            .and_then(|(_, view)| view.upgrade())
            .is_some_and(|panel| {
                panel
                    .read(cx)
                    .handoff
                    .as_ref()
                    .is_some_and(|source| source.pending_panel_failure(execution))
            })
    }

    fn activate_palette(
        &self,
        activation: &PanelActivation,
        context: &TargetContext,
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
                            p.context = context.clone().into();
                            p.pressed = None;
                            p.filter(false, None);
                            if let Some(target) = &p.context.windows.foreground {
                                target.present(hwnd);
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
        if matches!(start, PaletteStart::Normal) && self.activate_palette(&activation, &context, cx)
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
        let options = placement::options(&candidates, &start, cx);
        let owner = cx.weak_entity();
        let owner_window = window.window_handle();
        let previous = activation.previous();
        let state = self.state.clone();
        let commands = self.commands.clone();
        let opening = lesportal_ui::open_floating_window(
            lesportal_ui::zh!("palette.title"),
            options,
            cx,
            move |w, app| {
                app.new(|cx| {
                    Palette::new(
                        state,
                        candidates,
                        commands,
                        (owner, owner_window),
                        previous,
                        context,
                        start,
                        w,
                        cx,
                    )
                })
            },
        );
        cx.spawn_in(window, async move |view, cx| {
            let result = opening.await;
            let handle = result.as_ref().ok().map(|(handle, _)| *handle);
            let kept = cx.update(|window, app| {
                view.update(app, |view, cx| {
                    if !activation.is_latest() || view.state.activity.closing {
                        return false;
                    }
                    match result {
                        Ok((handle, palette)) => {
                            view.palette = Some((handle, palette.downgrade()));
                            view.sync_palette(cx);
                            if handle
                                .update(cx, |_, w, app| {
                                    palette.update(app, |p, cx| {
                                        p.begin_activation(activation.clone(), false, w, cx);
                                    });
                                })
                                .is_ok()
                            {
                                return true;
                            }
                            view.palette = None;
                        }
                        Err(error) => {
                            crate::platform_log::record_failure("panel_create", &error.to_string());
                        }
                    }
                    activation::report(
                        &view.commands,
                        &activation,
                        false,
                        "create_window",
                        "unavailable",
                        None,
                    );
                    let text = lesportal_ui::zh!("host.palette.openFailed");
                    if window.is_window_active() {
                        view.local_error = Some(text.into());
                        cx.notify();
                    } else {
                        topmost_hint::attention(topmost_hint::HintKey::PanelOpen, text, None);
                    }
                    false
                })
            });
            if !matches!(kept, Ok(Ok(true))) {
                activation.cancel();
                if let Some(handle) = handle {
                    let _ = handle.update(cx, |_, w, _| w.remove_window());
                }
            }
        })
        .detach();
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
                let reorder = self.state.panel_ranking_changed(&p.state) && p.needle.is_empty();
                p.state = self.state.clone();
                if changed {
                    p.candidates = candidates;
                    p.filter(false, None);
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
                    p.filter(false, None);
                }
                p.settle_menu_save();
                cx.notify();
            })
            .is_err()
        {
            self.palette = None;
        }
    }

    pub(super) fn palette_service_ended(&self, cx: &mut Context<Self>) {
        if let Some((_, palette)) = &self.palette {
            let _ = palette.update(cx, |p, cx| {
                if p.menu_save.take().is_some() {
                    p.error = Some(lesportal_ui::zh!("palette.disconnected").into());
                    cx.notify();
                }
            });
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
}

// The palette and wheel search these same five fields. Only the wheel
// additionally matches configuration IDs. Keep the display labels untouched.
#[derive(Clone)]
pub(super) struct SearchLabels([Option<Box<str>>; 3]);

pub(super) fn folded_label(text: &str) -> Option<Box<str>> {
    if text.is_ascii() && !text.bytes().any(|b| b.is_ascii_uppercase()) {
        return None;
    }
    let folded = text.to_lowercase();
    (folded != text).then(|| folded.into_boxed_str())
}

impl SearchLabels {
    pub(super) fn new(entry: &PanelEntry) -> Self {
        let labels: [&str; 3] = [&entry.title, &entry.action_title, &entry.plugin_name];
        Self(labels.map(folded_label))
    }

    pub(super) fn fields<'a>(&'a self, entry: &'a PanelEntry) -> [&'a str; 5] {
        let [title, action, plugin] = &self.0;
        [
            title.as_deref().unwrap_or(&entry.title),
            action.as_deref().unwrap_or(&entry.action_title),
            plugin.as_deref().unwrap_or(&entry.plugin_name),
            // Manifest IDs already use lowercase ASCII.
            &entry.target.plugin,
            &entry.target.action,
        ]
    }
}

#[derive(Clone)]
pub(super) struct Candidate {
    pub(super) use_query: bool,
    pub(super) entry: PanelEntry,
    search: SearchLabels,
    display_title: String,
}
impl Candidate {
    fn search_fields(&self) -> [&str; 5] {
        self.search.fields(&self.entry)
    }

    fn exact_name(&self, needle: &str) -> bool {
        // The original index joined fields with LF before calling lines().
        // An ending CR therefore formed CRLF with the following separator.
        self.search_fields().into_iter().any(|field| {
            field
                .split('\n')
                .any(|line| line.strip_suffix('\r').unwrap_or(line) == needle)
        })
    }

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
            let search = SearchLabels::new(&entry);
            Candidate {
                entry,
                search,
                use_query: false,
                display_title: String::new(),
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
    result_row::prepare_titles(&mut candidates);
    candidates
}

// Both keys are trimmed and lowercased once per edit. Submission keeps the original text.
fn search_index(
    candidates: &[Candidate],
    needle: &str,
    context: &PanelContext,
    state: &LibraryState,
    previous_needle: Option<&str>,
    visible: &mut Vec<usize>,
) {
    let ordinary = candidates.partition_point(|c| !c.use_query);
    if needle.is_empty() {
        // Show every registered action. Use captured context to break ties
        // without hiding actions that may need extra input.
        visible.clear();
        visible.extend(0..ordinary);
        visible.sort_by_cached_key(|&i| {
            let entry = &candidates[i].entry;
            let rank = state.panel_ranking(&entry.target);
            std::cmp::Reverse((
                state
                    .activity
                    .desktop
                    .home_order
                    .rank(rank.favorite, rank.uses, rank.last_used),
                entry.context_match(context),
            ))
        });
        return;
    }
    // A trimmed multiline query cannot match any individual line. Keep every
    // explicit text route, including when the preceding query was a prefix.
    if needle.contains('\n') {
        visible.clear();
        visible.extend(ordinary..candidates.len());
        return;
    }
    let matches = |i: usize| {
        candidates[i]
            .search_fields()
            .into_iter()
            .any(|field| field.contains(needle))
    };
    if previous_needle.is_some_and(|previous| !previous.is_empty() && needle.starts_with(previous))
    {
        visible.retain(|&i| i < ordinary && matches(i));
    } else {
        visible.clear();
        visible.extend((0..ordinary).filter(|&i| matches(i)));
    }
    // Explicit text routes follow ordinary matches and require actual text.
    visible.extend((ordinary..candidates.len()).filter(|&i| !candidates[i].exact_name(needle)));
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuAction {
    Favorite,
    Parameters,
    Rename,
    Bind,
    Unbind,
}

struct MenuSave {
    request: u64,
    reply: async_channel::Receiver<Result<(), String>>,
}

pub(super) struct Palette {
    previous: Previous,
    activation: Option<PanelActivation>,
    layer: Option<activation::Layer>,
    handoff: Option<Arc<Source>>,
    state: Arc<LibraryState>,
    commands: CommandSender,
    owner: (WeakEntity<LibraryWindow>, AnyWindowHandle),
    context: PanelContext,
    query: TextEntry,
    last_query: Rope,
    needle: String,
    candidates: Arc<Vec<Candidate>>,
    visible: Vec<usize>,
    selected: Option<Choice>,
    row_hint: usize,
    pressed: Option<Choice>,
    placement: placement::Placement,
    menu: Option<MenuAction>,
    menu_save: Option<MenuSave>,
    editor: Option<Editor>,
    shortcut_recording: Option<ShortcutRecording>,
    shortcut_focus: gpui_kit::FocusHandle,
    confirm: Option<String>,
    cancel_focus: gpui_kit::FocusHandle,
    pending: bool,
    error: Option<String>,
    inline_failure: Option<(String, PanelFailure)>,
    scroll: UniformListScrollHandle,
    menu_scroll: Entity<gpui_kit::ScrollHandle>,
    query_rows: usize,
    highlight: SelectionMotion,
    text_scale: f32,
    held_commands: std::collections::HashSet<String>,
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
            source.cancel("panel_drop");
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
        commands: CommandSender,
        owner: (WeakEntity<LibraryWindow>, AnyWindowHandle),
        previous: Previous,
        context: TargetContext,
        start: PaletteStart,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = TextEntry::plain("", lesportal_ui::zh!("palette.query"), w, cx);
        query.on_change(w, cx, |p, w, cx| {
            let query = p.query.query_text(cx);
            if &p.last_query == query {
                return;
            }
            let text = std::borrow::Cow::<str>::from(query);
            let previous = std::mem::replace(&mut p.needle, text.trim().to_lowercase());
            p.last_query = query.clone();
            p.menu = None;
            p.shortcut_recording = None;
            p.pressed = None;
            p.error = None;
            ScrollContainer::cancel(w, cx);
            p.filter(true, Some(&previous));
            cx.notify();
        });
        cx.observe_window_activation(w, |p, w, cx| {
            if w.is_window_active() {
                let scale = lesportal_ui::system_text_scale();
                if p.text_scale != scale {
                    p.text_scale = scale;
                    cx.notify();
                }
            }
            if p.activation.is_none() && p.handoff.is_none() {
                p.sync_layer(w, cx);
            }
            if !w.is_window_active() {
                p.held_commands.clear();
                p.inline_failure.take();
                if p.activation.is_some() {
                    // The native verification owns cancellation and cleanup until it completes.
                    return;
                }
                if let Some(source) = &p.handoff {
                    if source.released() || source.expected_target() || !source.cancelled() {
                        return;
                    }
                    source.cancel("panel_blur");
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
            if w.window_handle() != own {
                return;
            }
            let _ = view.update(app, |p, cx| {
                // GPUI dispatches key bindings before the native window procedure.
                let key = &event.keystroke;
                let handled = event.input_preference != InputPreference::CharacterInput
                    && p.on_key(key, w, cx);
                if handled || (p.handoff.is_some() && !key.modifiers.alt && !key.modifiers.platform)
                {
                    ScrollContainer::cancel(w, cx);
                    cx.stop_propagation();
                    w.prevent_default();
                }
            });
        });
        if let Some(target) = &context.windows.foreground {
            target.present(crate::desktop::interaction::Origin::new(w).hwnd());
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
            last_query: Rope::new(),
            needle: String::new(),
            candidates,
            visible: vec![],
            selected: None,
            row_hint: 0,
            pressed: None,
            placement: Default::default(),
            menu: None,
            menu_save: None,
            editor: None,
            shortcut_recording: None,
            shortcut_focus: cx.focus_handle(),
            confirm: None,
            cancel_focus: cx.focus_handle(),
            pending: false,
            error: None,
            inline_failure: None,
            scroll: UniformListScrollHandle::new(),
            menu_scroll: cx.new(|_| gpui_kit::ScrollHandle::new()),
            query_rows: 3,
            highlight: SelectionMotion::default(),
            text_scale: lesportal_ui::system_text_scale(),
            held_commands: Default::default(),
            _keys: keys,
        };
        p.filter(true, None);
        p.query.focus_handle(cx).focus(w, cx);
        if let PaletteStart::Edit(id) = start {
            if let Some(c) = p.candidates.iter().find(|c| c.entry.target == id) {
                p.selected = Some(c.choice());
                p.open_editor(EditMode::Parameters, w, cx);
            } else {
                p.error = Some(lesportal_ui::zh!("palette.unavailable").into());
            }
        }
        p
    }
    fn filter(&mut self, reset: bool, previous: Option<&str>) {
        self.highlight = SelectionMotion::default();
        search_index(
            &self.candidates,
            &self.needle,
            &self.context,
            &self.state,
            previous,
            &mut self.visible,
        );
        // Asynchronous refresh preserves even an unavailable selection until explicit navigation.
        if reset || self.selected.is_none() {
            self.row_hint = 0;
            self.selected = self.visible.first().map(|&i| self.candidates[i].choice());
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        } else if let Some(index) = self.selected_index() {
            // Reordering after a favorite change must keep the Enter target visible.
            self.row_hint = index;
            self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        } else if self.menu.take().is_some() {
            self.shortcut_recording = None;
        }
    }
    // A stale row after sorting, a catalogue refresh or a delayed click can
    // never select the new occupant. Only the full choice identifies a target.
    fn hinted_candidate(&self, choice: &Choice) -> Option<&Candidate> {
        let candidate = self.candidates.get(*self.visible.get(self.row_hint)?)?;
        candidate.matches_choice(choice).then_some(candidate)
    }
    fn candidate(&self, c: &Choice) -> Option<&Candidate> {
        self.hinted_candidate(c)
            .or_else(|| self.candidates.iter().find(|e| e.matches_choice(c)))
    }
    fn current(&self) -> Option<&Candidate> {
        self.selected.as_ref().and_then(|c| self.candidate(c))
    }
    fn selected_index(&self) -> Option<usize> {
        self.visible_index(self.selected.as_ref()?)
    }
    fn visible_index(&self, choice: &Choice) -> Option<usize> {
        if self.hinted_candidate(choice).is_some() {
            return Some(self.row_hint);
        }
        self.visible
            .iter()
            .position(|&i| self.candidates[i].matches_choice(choice))
    }
    fn visible_choice(&self) -> Option<&Candidate> {
        self.selected_index()
            .map(|i| &self.candidates[self.visible[i]])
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
        let previous = self.selected_index();
        let index = match (previous, next) {
            (Some(i), true) => (i + 1).min(last),
            (Some(i), false) => i.saturating_sub(1),
            (None, true) => 0,
            (None, false) => last,
        };
        self.highlight.step(previous, index);
        self.row_hint = index;
        self.selected = Some(self.candidates[self.visible[index]].choice());
        self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        self.error = None;
    }
    fn restore_focus(&self, w: &mut Window, cx: &mut Context<Self>) {
        let focus = match &self.editor {
            Some(editor) => editor
                .inputs()
                .last()
                .map(|input| input.focus_handle(cx))
                .unwrap_or_else(|| self.cancel_focus.clone()),
            None => self.query.focus_handle(cx),
        };
        focus.focus(w, cx);
    }
    fn leave_editor(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.editor = None;
        self.query.focus_handle(cx).focus(w, cx);
    }
    fn on_key(&mut self, key: &Keystroke, w: &mut Window, cx: &mut Context<Self>) -> bool {
        // The pre-binding interceptor has no KeyDownEvent::is_held. Consume repeats
        // even if the first press changed focus, the menu, or the modifier state.
        // A shifted digit can arrive as "!" on press and "1" on release.
        let binding = cx.keyboard_mapper().map_key_equivalent(key.clone(), true);
        if self.held_commands.contains(binding.key()) {
            return true;
        }
        if self.shortcut_recording.is_some() {
            return false;
        }
        let Some(nav) = self.state.activity.desktop.navigation(key, |binding| {
            cx.keyboard_mapper().map_key_equivalent(binding, true)
        }) else {
            return false;
        };
        let handled = self.navigate_key(nav, w, cx);
        if handled && !matches!(nav, Navigation::Previous | Navigation::Next) {
            self.held_commands.insert(binding.key().to_owned());
        }
        handled
    }

    fn navigate_key(&mut self, nav: Navigation, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(source) = &self.handoff {
            if matches!(nav, Navigation::Close) {
                source.cancel("panel_close");
                w.remove_window();
            }
            return true;
        }
        // Leave the composition editor in control of Enter, Esc and the arrows.
        if self.query.composing(w, cx)
            || self
                .editor
                .as_ref()
                .is_some_and(|editor| editor.inputs().any(|input| input.composing(w, cx)))
        {
            return false;
        }
        if self.menu_save.is_some() {
            return true;
        }
        if matches!(nav, Navigation::Close) {
            if self.pending {
                return true;
            }
            if let Some(token) = self.confirm.take() {
                let _ = self
                    .commands
                    .send(Command::Activity(ActivityCommand::Dismiss(token)));
                self.restore_focus(w, cx);
            } else if self.editor.is_some() {
                self.leave_editor(w, cx);
            } else if self.menu.take().is_some() {
                self.restore_focus(w, cx);
            } else if self.query.query_text(cx).len() != 0 {
                self.query.clear(w, cx);
                self.restore_focus(w, cx);
            } else {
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
                // Return Enter and subsequent typing to the query first.
                if !query_focused {
                    self.query.focus_handle(cx).focus(w, cx);
                }
                if let Some(action) = self.menu {
                    let items = self.menu_actions();
                    let current = items.iter().position(|(item, _)| *item == action);
                    let last = items.len().saturating_sub(1);
                    let index = if next {
                        current.map_or(0, |i| (i + 1).min(last))
                    } else {
                        current.map_or(last, |i| i.saturating_sub(1))
                    };
                    if let Some((item, _)) = items.get(index) {
                        self.menu = Some(*item);
                        self.menu_scroll.read(cx).scroll_to_item(index);
                    }
                } else {
                    self.move_selection(next);
                }
            }
            Navigation::Menu => {
                if self.menu.take().is_none() {
                    self.open_menu(w, cx);
                } else {
                    self.restore_focus(w, cx);
                }
            }
            Navigation::Submit if query_focused => {
                if let Some(action) = self.menu {
                    self.apply_menu(action, w, cx);
                    return true;
                } else if let Some(c) = self.selected.clone() {
                    self.submit(c, None, w, cx);
                } else if self.candidates.is_empty() {
                    self.show_library(w, cx);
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
                        v.navigate(ShellPage::Catalog, cx);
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
        if self.busy() {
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
        let command = Command::FromSurface(
            Arc::downgrade(&origin),
            Box::new(Command::Panel(build(send))),
        );
        // Keep the submitted frame on screen while live state (including
        // rankings and confirmation tokens) continues to update underneath.
        let frame = lesportal_ui::HandoffFrame::hold(w);
        ScrollContainer::cancel(w, cx);
        self.pressed = None;
        self.error = None;
        self.pending = true;
        self.handoff = Some(source.clone());
        cx.notify();
        let commands = self.commands.clone();
        let layer = self.layer.clone();
        cx.spawn_in(w, async move |view, cx| {
            // Release on every exit, after hiding the panel or installing the
            // confirmation, cancellation or failure state for the next paint.
            let _frame = frame;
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
                // The native call can reenter the panel. A dismissal that won
                // the race stays silent, as does ordinary layer cleanup.
                if matches!(
                    view.read_with(cx, |p, _| p
                        .handoff
                        .as_ref()
                        .is_some_and(|s| Arc::ptr_eq(s, &source))),
                    Ok(true)
                ) {
                    if !source.done() {
                        source.cancel("panel_lower_failed");
                        topmost_hint::attention(
                            topmost_hint::HintKey::PanelSubmit,
                            lesportal_ui::zh!("host.palette.submitBlocked"),
                            None,
                        );
                    }
                    let _ = cx.update(|w, _| w.remove_window());
                }
                return;
            }
            let command = Command::from_desktop(Some(source.clone()), command);
            let receipt = if commands.send(command).is_err() {
                Err(lesportal_ui::zh!("palette.disconnected").into())
            } else {
                recv.recv()
                    .await
                    .unwrap_or_else(|_| Err(lesportal_ui::zh!("palette.noReceipt").into()))
            };
            let outcome = if matches!(&receipt, Ok(PanelReceipt::Submitted(_)) | Err(_))
                && source.enrolled()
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
                                p.show_handoff_failure(
                                    &source,
                                    lesportal_ui::zh!("host.task.activate").into(),
                                    w,
                                    cx,
                                );
                            }
                        }
                        Ok(PanelReceipt::Submitted(_execution)) => {
                            let target = p.context.windows.foreground.as_ref();
                            if let Some(target) = target {
                                target.release(origin.hwnd());
                            }
                            origin.hide_transient();
                            if let Some(target) = target {
                                target.retire();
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
                            let message = crate::library::public_error("panel_command", &e);
                            if source.enrolled() {
                                p.show_handoff_failure(&source, message, w, cx);
                            } else {
                                p.error = Some(message);
                            }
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
    fn show_handoff_failure(
        &mut self,
        source: &Source,
        message: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut receipt) = source.take_panel_failure() else {
            return;
        };
        if !w.is_window_active()
            || source.released()
            || !matches!(
                self.owner.0.update(cx, |owner, _| receipt.reserve(owner)),
                Ok(true)
            )
        {
            return;
        }
        self.error = Some(message.clone());
        self.inline_failure = Some((message, receipt));
    }

    fn submit(&mut self, c: Choice, input: Option<Value>, w: &mut Window, cx: &mut Context<Self>) {
        if self.visible_index(&c).is_none() {
            if self.candidate(&c).is_none() {
                self.stale(cx);
                return;
            }
            if self.editor.is_none() {
                self.error = Some(lesportal_ui::zh!("palette.filtered").into());
                cx.notify();
                return;
            }
        }
        let mut context = self.context.clone();
        if c.use_query && input.is_none() {
            context.palette_text = Some(String::from(self.query.query_text(cx)));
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
        let Some(index) = self.selected_index() else {
            self.stale(cx);
            return;
        };
        ScrollContainer::cancel(w, cx);
        self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        self.error = None;
        self.pressed = None;
        self.menu = self.menu_actions().first().map(|(action, _)| *action);
        self.menu_scroll.read(cx).scroll_to_item(0);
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
        let label = match error {
            Some(reason) => design::error(format!("{status} · {reason}"), 1., cx),
            None => design::hint(status.to_owned(), cx),
        };
        Some(label.min_w_0().max_w_full().whitespace_normal())
    }

    fn action_definition(&self, target: &TargetId) -> Option<&ActionDefinition> {
        self.state
            .packages
            .iter()
            .find(|p| p.manifest.plugin_id == target.plugin)?
            .manifest
            .actions
            .iter()
            .find(|a| a.action_id == target.action)
    }

    fn menu_actions(&self) -> Vec<(MenuAction, String)> {
        let Some(c) = self.current() else {
            return vec![];
        };
        let e = &c.entry;
        let parameters = self
            .action_definition(&e.target)
            .and_then(ParameterForm::for_action)
            .filter(|form| form.has_fields && !e.target.is_script())
            .map(|form| {
                let label = if form.can_save {
                    lesportal_ui::zh!("palette.parameters")
                } else {
                    lesportal_ui::zh!("form.only")
                };
                (MenuAction::Parameters, label.to_owned())
            });
        if c.use_query {
            return parameters.into_iter().collect();
        }
        let mut ops = vec![(
            MenuAction::Favorite,
            if self.state.favorites.contains(&e.target) {
                lesportal_ui::zh!("palette.unfavorite")
            } else {
                lesportal_ui::zh!("palette.favorite")
            }
            .into(),
        )];
        ops.extend(parameters);
        if e.target.config.is_some() && !e.target.is_script() {
            ops.push((
                MenuAction::Rename,
                lesportal_ui::zh!("palette.rename").into(),
            ));
        }
        let bound = self.menu_binding();
        let label = if self.shortcut_recording.is_some() {
            lesportal_ui::zh!("shortcut.pressKeys").into()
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
        if self.busy() || self.menu.is_none() {
            return;
        }
        let Some(c) = self.visible_choice() else {
            self.menu = None;
            self.stale(cx);
            return;
        };
        // An asynchronous update can remove Bind and move Unbind into its place.
        // Keep the menu open, but never dispatch a replacement from the old slot.
        if !self.menu_actions().iter().any(|(item, _)| *item == action) {
            return;
        }
        let choice = c.choice();
        let enabled = !self.state.favorites.contains(&choice.id);
        if !matches!(action, MenuAction::Bind) {
            self.shortcut_recording = None;
            self.menu = None;
        }
        match action {
            MenuAction::Favorite => self.save_menu_action(
                |r| PanelCommand::Favorite {
                    target: choice.id,
                    enabled,
                    reply: Some(r),
                },
                w,
                cx,
            ),
            MenuAction::Unbind => self.save_menu_action(
                |r| PanelCommand::Bind {
                    target: choice.id,
                    key: None,
                    expected_contract: None,
                    reply: Some(r),
                },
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
        self.menu = Some(MenuAction::Bind);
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
                    Ok(Some(key)) if p.candidate(&choice).is_some() => {
                        return p.save_menu_action(
                            |reply| PanelCommand::Bind {
                                target: choice.id,
                                key: Some(key),
                                expected_contract: Some(choice.contract),
                                reply: Some(reply),
                            },
                            w,
                            cx,
                        );
                    }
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

    // Menu writes block activation but keep the search field editable and results legible.
    fn busy(&self) -> bool {
        self.pending || self.menu_save.is_some()
    }

    fn save_menu_action(
        &mut self,
        build: impl FnOnce(async_channel::Sender<Result<(), String>>) -> PanelCommand,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy() {
            return;
        }
        self.pressed = None;
        if self.menu.is_none() {
            self.restore_focus(w, cx);
        }
        let (send, reply) = async_channel::bounded(1);
        let request = self
            .owner
            .0
            .update(cx, |owner, _| owner.target_edits.next_request());
        if let Ok(request) = request
            && self
                .commands
                .send(Command::FromCatalog(request, build(send)))
                .is_ok()
        {
            self.menu_save = Some(MenuSave { request, reply });
            self.error = None;
        } else {
            self.error = Some(lesportal_ui::zh!("palette.disconnected").into());
        }
        cx.notify();
    }

    fn settle_menu_save(&mut self) {
        // An older snapshot can arrive after the reply. Consume it only with
        // the snapshot that also contains the updated favorites or bindings.
        if let Some(save) = &self.menu_save
            && save.request <= self.state.catalog_ack
        {
            let result = save
                .reply
                .try_recv()
                .unwrap_or_else(|_| Err(lesportal_ui::zh!("palette.noReply").into()));
            self.menu_save = None;
            if let Err(reason) = result {
                self.error = Some(crate::library::public_error("panel_command", &reason));
            }
        }
    }

    fn mutate(
        &mut self,
        build: impl FnOnce(async_channel::Sender<Result<(), String>>) -> PanelCommand,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy() {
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
                            if p.menu.is_none() {
                                p.leave_editor(w, cx);
                            }
                        }
                        Err(e) => {
                            p.error = Some(crate::library::public_error("panel_command", &e));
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

    fn result_area(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui_kit::Div {
        let mut body = div()
            .m(design::LIST_INSET)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_hidden();
        if !self.visible.is_empty() {
            body = body.child(self.result_rows(window, cx));
        } else {
            let title = if !self.state.writable && self.state.notice.is_some() {
                lesportal_ui::zh!("palette.errorTitle")
            } else if !self.state.writable {
                lesportal_ui::zh!("palette.loadingTitle")
            } else if self.candidates.is_empty() {
                lesportal_ui::zh!("palette.empty")
            } else {
                lesportal_ui::zh!("palette.noMatch")
            };
            let mut empty = design::empty(Label::new(title));
            if self.candidates.is_empty() && self.state.writable {
                empty = empty.content(
                    design::empty_content().child(
                        design::window_button("palette-import")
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
        let layout = surface::Layout::for_window(window, self);
        self.sync_height(window, layout.extra_height, cx);
        let mut page = if self.confirm.is_some() || self.editor.is_some() {
            design::compact_page()
        } else {
            design::field().size_full().gap_0()
        }
        .id("command-palette")
        .capture_key_up(cx.listener(|p, event: &gpui_kit::KeyUpEvent, _, cx| {
            if !p.held_commands.is_empty() {
                let binding = cx
                    .keyboard_mapper()
                    .map_key_equivalent(event.keystroke.clone(), true);
                p.held_commands.remove(binding.key());
            }
        }))
        .map(|page| design::PanelEntrance::Commands.reveal(page, window, cx))
        .map(|root| design::window_font(root, cx))
        .text_color(cx.theme().foreground);
        if self.confirm.is_some() {
            let title = self
                .current()
                .map(|c| c.display_title.as_str())
                .unwrap_or(lesportal_ui::zh!("palette.target"));
            let heading =
                design::card_title(Label::new(lesportal_ui::zh!("palette.confirmHeading")), 1.);
            let prompt = design::field()
                .id("palette-risk-prompt")
                .flex_1()
                .min_h_0()
                .pr(design::SCROLL_GUTTER)
                .child(
                    Label::new(format!(
                        lesportal_ui::zh!("palette.confirmTitle"),
                        title = title
                    ))
                    .whitespace_normal(),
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
                    design::window_button("confirm-panel-risk")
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
                    design::window_button("decline-panel-risk")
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
            page = page
                .child(surface::heading(heading, self.busy(), window, cx))
                .child(ScrollContainer::vertical(prompt).with_scrollbar());
        } else if let Some(editor) = &self.editor {
            page = page
                .child(surface::heading(
                    design::card_title(Label::new(editor.heading()), 1.).truncate(),
                    self.busy(),
                    window,
                    cx,
                ))
                .child(editor.view(self.pending, cx));
        } else {
            if self.query.is_expanded() && self.query_rows != layout.query_rows {
                self.query_rows = layout.query_rows;
                self.query.limit_rows(self.query_rows, cx);
            }
            let header = surface::Header { busy: self.busy() }.render(
                &self.query,
                layout.selection,
                self.candidates.last().is_some_and(|c| c.use_query),
                self.text_scale,
                window,
                cx,
            );
            page = page
                .relative()
                .child(header)
                .child(self.result_area(window, cx));
            if let Some(action) = self.menu {
                page = page.child(self.operations(action, layout.error_height, window, cx));
            }
        }
        if let Some((message, receipt)) = self.inline_failure.take()
            && self.error.as_ref() == Some(&message)
            && !self.pending
            && window.is_window_active()
        {
            window.on_next_frame(move |window, _| {
                if window.is_window_active() {
                    receipt.presented();
                }
            });
        }
        if let Some(reason) = layout.error {
            page = page.child(
                ScrollContainer::vertical(
                    div()
                        .id("panel-local-error")
                        .max_h(layout.error_height)
                        .px(design::space::XL)
                        .pb(design::COMPACT_INSET)
                        .child(design::error(reason, 1., cx)),
                )
                .with_scrollbar(),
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
        search_index(&index, "echo", &context, &state, None, &mut visible);
        assert!(visible.iter().all(|&i| !index[i].use_query));
        search_index(&index, "ec", &context, &state, None, &mut visible);
        assert!(index[*visible.last().unwrap()].use_query);
        search_index(
            &index,
            "echo\r\n\r\nkeep this",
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
