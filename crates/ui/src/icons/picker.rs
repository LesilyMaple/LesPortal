mod colors;

use super::{IconCatalog, IconChoice, IconHistory, IconView, bitmap};
use crate::{
    CompactControlSize, ReadingSurface, ScrollContainer,
    design::{self, Disableable, icon_tokens as tokens},
    main_window_button,
};
use colors::ColorPanel;
use gpui_kit::{
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
        input::{InputEvent, InputState},
        label::Label,
    },
    prelude::*,
    *,
};

#[derive(Clone, Debug)]
pub enum IconEvent {
    Apply(IconChoice),
    Cancel,
    History(IconHistory),
    Failed(&'static str, Option<i32>),
}

#[derive(Clone, Copy, PartialEq)]
enum Group {
    All,
    Recent,
    Favorites,
    Category(&'static str),
}
impl Group {
    fn label(self) -> &'static str {
        match self {
            Self::All => zh!("icons.all"),
            Self::Recent => zh!("icons.recent"),
            Self::Favorites => zh!("icons.favorite"),
            Self::Category(name) => name,
        }
    }
}

/// Place in a height-constrained, vertically scrollable flex column. The grid
/// takes the remaining space, keeping at least one row on short screens.
/// The owner handles Apply and history changes independently.
pub struct IconPicker {
    chosen: IconChoice,
    inherited: IconChoice,
    reset_label: &'static str,
    history: IconHistory,
    colors: Option<ColorPanel>,
    main: bool,
    search: Entity<InputState>,
    group: Group,
    matches: Vec<usize>,
    cursor: usize,
    columns: usize,
    scroll: UniformListScrollHandle,
    loading: bool,
    saving: bool,
    dialog_escape: bool,
    error: Option<String>,
    scope: FocusHandle,
    _keys: Subscription,
}
impl EventEmitter<IconEvent> for IconPicker {}
impl Focusable for IconPicker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.search.read(cx).focus_handle(cx)
    }
}

impl IconPicker {
    pub fn new(
        current: IconChoice,
        default_preview: IconChoice,
        reset_label: &'static str,
        mut history: IconHistory,
        main_window: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        history.normalize();
        let search = cx.new(|cx| InputState::new(w, cx).placeholder(zh!("icons.search")));
        cx.subscribe_in(&search, w, |v: &mut Self, _, event: &InputEvent, w, cx| {
            if matches!(event, InputEvent::Change) {
                if !v.search.read(cx).value().trim().is_empty() {
                    v.group = Group::All;
                }
                v.filter(cx);
                ScrollContainer::cancel(w, cx);
                cx.notify();
            }
        })
        .detach();
        let view = cx.weak_entity();
        let window = w.window_handle();
        let keys = cx.intercept_keystrokes(move |e, w, app| {
            if w.window_handle() != window
                || e.input_preference == InputPreference::CharacterInput
                || e.keystroke.modifiers != Default::default()
            {
                return;
            }
            let _ = view.update(app, |v: &mut Self, cx| {
                if !v.scope.contains_focused(w, cx) {
                    return;
                }
                let key = e.keystroke.key.as_str();
                if v.saving {
                    return;
                }
                let focused = v.search.read(cx).focus_handle(cx).is_focused(w);
                if (focused
                    && v.search
                        .update(cx, |state, cx| state.marked_text_range(w, cx).is_some()))
                    || v.composing_hex(w, cx)
                {
                    return;
                }
                if key == "escape" {
                    if !v.search.read(cx).value().is_empty() {
                        v.category(Group::All, w, cx);
                    } else if v.dialog_escape {
                        // As with Kit's DialogClose, defer dispatch until the picker
                        // can safely be read by the dialog's cancellation guard.
                        w.dispatch_action(Box::new(gpui_kit::base::actions::Cancel), cx);
                    } else {
                        cx.emit(IconEvent::Cancel);
                    }
                } else if focused && !v.loading && !v.matches.is_empty() {
                    // Leave Left/Right to the caret while typing. Walk all matches,
                    // including the middle columns, with Up/Down in that mode.
                    let step = if v.search.read(cx).value().is_empty() {
                        v.columns
                    } else {
                        1
                    };
                    match key {
                        "up" => v.cursor = v.cursor.saturating_sub(step),
                        "down" => v.cursor = (v.cursor + step).min(v.matches.len() - 1),
                        "left" if v.search.read(cx).value().is_empty() => {
                            v.cursor = v.cursor.saturating_sub(1)
                        }
                        "right" if v.search.read(cx).value().is_empty() => {
                            v.cursor = (v.cursor + 1).min(v.matches.len() - 1)
                        }
                        "enter" => (),
                        _ => return,
                    }
                    if key != "enter" || !v.search.read(cx).value().trim().is_empty() {
                        let id = IconCatalog::global().entries[v.matches[v.cursor]].id;
                        v.choose(IconChoice::Builtin(id.into()));
                    }
                    v.error = None;
                    if key == "enter" && !v.invalid_color() {
                        cx.emit(IconEvent::Apply(v.chosen.clone()));
                    }
                    v.scroll
                        .scroll_to_item(v.cursor / v.columns, ScrollStrategy::Nearest);
                    cx.notify();
                } else {
                    return;
                }
                cx.stop_propagation();
                w.prevent_default();
            });
        });
        let mut picker = Self {
            chosen: current,
            inherited: default_preview,
            reset_label,
            history,
            colors: None,
            main: main_window,
            search,
            group: Group::All,
            matches: vec![],
            cursor: 0,
            columns: tokens::grid_columns(w.viewport_size().width, crate::system_text_scale()),
            scroll: UniformListScrollHandle::new(),
            loading: false,
            saving: false,
            dialog_escape: false,
            error: None,
            scope: cx.focus_handle().tab_stop(false),
            _keys: keys,
        };
        picker.filter(cx);
        picker
    }

    pub fn focus(&self, w: &mut Window, cx: &mut App) {
        self.focus_handle(cx).focus(w, cx);
    }

    /// After clearing the search, let the enclosing dialog handle Escape.
    /// The Cancel button always emits an explicit IconEvent::Cancel.
    pub fn delegate_escape_to_dialog(&mut self) {
        self.dialog_escape = true;
    }

    /// Search, category and favorite changes do not change the icon draft.
    pub fn has_changes(&self, original: &super::IconAppearance) -> bool {
        self.invalid_color() || &self.appearance() != original
    }

    /// Lock edits and cancellation while the owner persists an applied icon.
    pub fn set_saving(&mut self, saving: bool, cx: &mut Context<Self>) {
        if self.saving != saving {
            self.saving = saving;
            cx.notify();
        }
    }

    fn busy(&self) -> bool {
        self.loading || self.saving
    }

    /// Reconcile an owner's confirmed history without emitting another edit.
    /// Preserve the preview, search, focus and scroll position during a save.
    pub fn sync_history(&mut self, mut history: IconHistory, cx: &mut Context<Self>) {
        if self.history == history {
            return;
        }
        history.normalize();
        let ids = match self.group {
            Group::Favorites if self.history.favorites != history.favorites => {
                Some(&history.favorites)
            }
            Group::Recent if self.history.recent != history.recent => Some(&history.recent),
            _ => None,
        };
        if let Some(ids) = ids {
            // filter() would reset the keyboard cursor and scroll to the top.
            let current = self.matches.get(self.cursor).copied();
            let catalog = IconCatalog::global();
            self.matches = ids
                .iter()
                .filter_map(|id| catalog.index.get(id.as_str()).copied())
                .collect();
            self.cursor = current
                .and_then(|id| self.matches.iter().position(|&item| item == id))
                .unwrap_or_else(|| self.cursor.min(self.matches.len().saturating_sub(1)));
        }
        if ids.is_some() || self.history.favorites != history.favorites {
            cx.notify();
        }
        self.history = history;
    }

    fn button(&self, id: impl Into<ElementId>) -> Button {
        if self.main {
            main_window_button(id)
        } else {
            design::window_button(id)
        }
    }

    fn text_button(&self, id: impl Into<ElementId>, label: &'static str, scale: f32) -> Button {
        let size = CompactControlSize::new(scale);
        self.button(id)
            .h(size.face_height())
            .accessibility_label(label)
            .child(size.text(div()).child(label))
    }

    fn filter_chip(
        &self,
        id: impl Into<ElementId>,
        label: &'static str,
        selected: bool,
        scale: f32,
        cx: &App,
    ) -> Button {
        design::filter_control(self.text_button(id, label, scale).small(), selected, cx)
            .when(selected, |b| b.font_weight(crate::design::WEIGHT_STRONG))
            .disabled(self.busy())
    }

    fn preview(&self) -> &IconChoice {
        if self.chosen == IconChoice::Default {
            &self.inherited
        } else {
            &self.chosen
        }
    }

    fn choose(&mut self, choice: IconChoice) {
        self.chosen = choice;
        let image = self.is_image();
        if let Some(colors) = &mut self.colors {
            colors.selection_changed(image);
        }
    }

    fn filter(&mut self, cx: &App) {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let cat = IconCatalog::global();
        self.matches = match self.group {
            Group::Favorites | Group::Recent => {
                let ids = if self.group == Group::Recent {
                    &self.history.recent
                } else {
                    &self.history.favorites
                };
                ids.iter()
                    .filter_map(|id| cat.index.get(id.as_str()).copied())
                    .collect()
            }
            _ => cat
                .entries
                .iter()
                .enumerate()
                .filter(|(i, item)| {
                    if let Group::Category(category) = self.group
                        && category != item.category
                    {
                        return false;
                    }
                    query
                        .split_whitespace()
                        .all(|term| cat.search[*i].contains(term))
                })
                .map(|(i, _)| i)
                .collect(),
        };
        self.cursor = if query.is_empty()
            && let IconChoice::Builtin(id) = self.preview()
        {
            self.matches
                .iter()
                .position(|&i| cat.entries[i].id == id)
                .unwrap_or(0)
        } else {
            0
        };
        self.scroll
            .scroll_to_item(self.cursor / self.columns, ScrollStrategy::Top);
    }
    fn category(&mut self, g: Group, w: &mut Window, cx: &mut Context<Self>) {
        self.group = g;
        self.search.update(cx, |s, cx| s.set_value("", w, cx));
        self.filter(cx);
        ScrollContainer::cancel(w, cx);
        self.focus(w, cx);
        cx.notify();
    }
    fn toggle_favorite(&mut self, cx: &mut Context<Self>) {
        let IconChoice::Builtin(id) = self.preview().clone() else {
            return;
        };
        if !IconCatalog::contains(&id) {
            return;
        }
        let fav = &mut self.history.favorites;
        if let Some(index) = fav.iter().position(|i| i == &id) {
            fav.remove(index);
        } else {
            fav.push(id);
        }
        if self.group == Group::Favorites {
            self.filter(cx);
        }
        cx.emit(IconEvent::History(self.history.clone()));
        cx.notify();
    }
    fn import(&mut self, exe: bool, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.loading = true;
        self.error = None;
        cx.notify();
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(
                if exe {
                    zh!("icons.program")
                } else {
                    zh!("icons.local")
                }
                .into(),
            ),
        });
        let worker = cx.background_executor().clone();
        cx.spawn(async move |weak, cx| {
            let result = match paths.await {
                Ok(Ok(Some(paths))) => match paths.into_iter().next() {
                    Some(path) => worker
                        .spawn(async move { bitmap::import(&path, exe) })
                        .await
                        .map(Some),
                    None => Ok(None),
                },
                Ok(Ok(None)) => Ok(None),
                _ => Err(bitmap::Failure(
                    "ICON_OPEN",
                    None,
                    zh!("icons.openFailed").into(),
                )),
            };
            let _ = weak.update(cx, |v, cx| {
                v.loading = false;
                match result {
                    Ok(Some(choice)) => v.choose(choice),
                    Ok(None) => (),
                    Err(bitmap::Failure(step, code, message)) => {
                        v.error = Some(message);
                        cx.emit(IconEvent::Failed(step, code));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn row(&self, row: usize, scale: f32, search_active: bool, cx: &mut Context<Self>) -> Div {
        let start = row * self.columns;
        let height = tokens::grid_stride(scale);
        let mut line = design::inline_row().w_full().h(height).gap_0();
        for (offset, &idx) in self.matches[start..].iter().take(self.columns).enumerate() {
            let entry = &IconCatalog::global().entries[idx];
            let choice = IconChoice::Builtin(entry.id.into());
            let selected = self.preview() == &choice;
            let cursor = self.cursor == start + offset;
            let glyph =
                IconView::render_content(&choice, tokens::GRID_GLYPH, cx.theme().foreground);
            let label = format!("{} · {}", entry.name, entry.id);
            // The search result marker and the tab stop are distinct. The
            // button alone paints its keyboard focus, including in plugin windows.
            let content = design::compact_field()
                .items_center()
                .justify_center()
                .w_full()
                .map(|d| design::current_item(d, search_active && cursor, cx))
                .pr(design::MARKER_WIDTH.pixels())
                .child(glyph)
                .child(
                    design::micro(Label::new(entry.name), scale)
                        .max_w_full()
                        .truncate()
                        .when(selected, |l| l.font_weight(crate::design::WEIGHT_STRONG)),
                );
            let tile = design::list_button(self.button(("lp-icon", idx)), selected, cx)
                .disabled(self.busy())
                .h(height - design::COMPACT_INSET.pixels())
                .p_0()
                .tab_stop(cursor)
                .accessibility_label(label.clone())
                .tooltip(label)
                .child(content)
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.choose(choice.clone());
                    v.error = None;
                    v.cursor = v.matches.iter().position(|&i| i == idx).unwrap_or(0);
                    cx.notify();
                }));
            line = line.child(
                div()
                    .w(relative(1. / self.columns as f32))
                    .min_w_0()
                    .px(design::COMPACT_INSET * 0.5)
                    .child(tile),
            );
        }
        line
    }
}

impl Render for IconPicker {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scale = crate::system_text_scale();
        let cols = tokens::grid_columns(w.viewport_size().width, scale);
        if cols != self.columns {
            self.columns = cols;
            self.scroll
                .scroll_to_item(self.cursor / cols, ScrollStrategy::Nearest);
        }
        let cat = IconCatalog::global();
        let mut head = design::actions();
        let current = if self.colors.is_some() {
            self.preview()
        } else {
            &self.chosen
        };
        let caption = match current {
            IconChoice::Builtin(id) => cat
                .find(id)
                .map_or(zh!("icons.imported"), |entry| entry.name),
            IconChoice::Png(_) => zh!("icons.imported"),
            IconChoice::Default => zh!("icons.default"),
        };
        if self.colors.is_some() {
            head = head.child(self.previews(scale, cx));
        } else {
            head = head.child(IconView::render_content(
                self.preview(),
                tokens::PREVIEW_GLYPH,
                cx.theme().foreground,
            ));
        }
        let caption = Label::new(if self.loading {
            zh!("icons.busy")
        } else {
            caption
        })
        .whitespace_normal();
        head = head.child(if self.main {
            design::body(caption, scale)
        } else {
            design::auxiliary(caption, scale)
        });
        if let IconChoice::Builtin(id) = self.preview()
            && IconCatalog::contains(id)
        {
            let favorite = self.history.favorites.contains(id);
            let action = if favorite {
                zh!("icons.removeFavorite")
            } else {
                zh!("icons.addFavorite")
            };
            head = head.child(
                self.filter_chip("lp-icons-star", action, favorite, scale, cx)
                    .on_click(cx.listener(|v, _, _, cx| v.toggle_favorite(cx))),
            );
        }
        head = head.child(div().flex_1()).child(
            self.text_button("lp-icons-reset", self.reset_label, scale)
                .ghost()
                .disabled(self.busy() || (self.appearance().is_default() && !self.invalid_color()))
                .on_click(cx.listener(|v, _, w, cx| {
                    v.choose(IconChoice::Default);
                    if let Some(panel) = &mut v.colors {
                        panel.reset();
                    }
                    v.error = None;
                    v.category(Group::All, w, cx);
                })),
        );
        let mut groups = design::inline_row()
            .id("lp-icon-groups")
            .w_full()
            .gap(design::COMPACT_INSET);
        for (i, g) in [Group::All, Group::Recent, Group::Favorites]
            .into_iter()
            .chain(cat.categories.iter().copied().map(Group::Category))
            .enumerate()
        {
            groups = groups.child(
                self.filter_chip(("lp-icons-group", i), g.label(), self.group == g, scale, cx)
                    .flex_shrink_0()
                    .on_click(cx.listener(move |v, _, w, cx| v.category(g, w, cx))),
            );
        }
        let height = tokens::grid_stride(scale);
        let count = self.matches.len().div_ceil(self.columns);
        let results = if count == 0 {
            div()
                .flex_1()
                .min_h(height)
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .child(design::muted(
                    match self.group {
                        Group::Recent => zh!("icons.emptyRecent"),
                        Group::Favorites => zh!("icons.emptyFavorites"),
                        _ => zh!("icons.noMatch"),
                    },
                    scale,
                    cx,
                ))
                .into_any_element()
        } else {
            let rows = uniform_list(
                "lp-icons-list",
                count,
                cx.processor(move |v, range: std::ops::Range<usize>, w, cx| {
                    let search = v.search.read(cx);
                    let search_active = !v.busy()
                        && w.is_window_active()
                        && search.focus_handle(cx).is_focused(w)
                        && !search.value().trim().is_empty();
                    range
                        .map(|row| v.row(row, scale, search_active, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .flex_1()
            .min_h(height);
            ScrollContainer::uniform_list(rows, &self.scroll)
                .with_scrollbar()
                .into_any_element()
        };
        let mut footer = design::actions();
        for (id, label, exe) in [
            ("lp-icons-file", zh!("icons.local"), false),
            ("lp-icons-exe", zh!("icons.program"), true),
        ] {
            footer = footer.child(
                self.text_button(id, label, scale)
                    .outline()
                    .disabled(self.busy())
                    .on_click(cx.listener(move |v, _, _, cx| v.import(exe, cx))),
            );
        }
        // Full reset also clears the paints. Let a locally coloured item
        // follow future glyph changes without re-entering its colours.
        if self.chosen != IconChoice::Default
            && self.colors.as_ref().is_some_and(|p| !p.style.is_default())
        {
            footer = footer.child(
                self.text_button("lp-icons-follow-glyph", zh!("icons.followGlyph"), scale)
                    .ghost()
                    .tooltip(zh!("icons.followGlyphHint"))
                    .accessibility_label(zh!("icons.followGlyphHint"))
                    .disabled(self.busy() || self.invalid_color())
                    .on_click(cx.listener(|v, _, w, cx| {
                        v.choose(IconChoice::Default);
                        v.error = None;
                        v.category(Group::All, w, cx);
                    })),
            );
        }
        footer = footer
            .child(div().flex_1())
            .child(
                self.text_button("lp-icons-cancel", zh!("icons.cancel"), scale)
                    .outline()
                    .disabled(self.saving)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(IconEvent::Cancel))),
            )
            .child(
                self.text_button("lp-icons-apply", zh!("icons.apply"), scale)
                    .primary()
                    .disabled(self.busy() || self.invalid_color())
                    .on_click(
                        cx.listener(|v, _, _, cx| cx.emit(IconEvent::Apply(v.chosen.clone()))),
                    ),
            );
        design::field()
            .track_focus(&self.scope)
            // Grow into spare room, but let the outer viewport scroll when
            // the controls and a single row cannot fit together.
            .flex_grow(1.)
            .flex_shrink_0()
            .w_full()
            .map(design::inset_list)
            .bg(ReadingSurface::List.color(w, cx))
            .child(head)
            .when(self.colors.is_some(), |d| {
                d.child(self.color_panel(scale, w, cx))
            })
            .child(
                design::compact_input(&self.search, CompactControlSize::new(scale))
                    .disabled(self.saving)
                    .cleanable(true)
                    .aria_label(zh!("icons.search")),
            )
            .child(ScrollContainer::horizontal(groups).with_scrollbar())
            .child(results)
            .when_some(self.error.clone(), |d, msg| {
                d.child(design::error(msg, scale, cx))
            })
            .child(footer)
    }
}
