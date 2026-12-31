mod list;
mod maintenance;
mod records;
mod row;
mod status;
mod update_source;

use super::*;
use crate::main_style;
use gpui_kit::{
    App, Div, Pixels,
    assets::IconName,
    component::{input::InputEvent, menu::DropdownMenu},
    px,
};
use lesportal_ui::{design, system_text_scale, zh};
use std::cell::OnceCell;

pub(super) struct ManagerList {
    // The outer cell avoids allocating rows when neither the list nor the
    // sidebar needs them. Each package is evaluated on its first lookup.
    summaries: OnceCell<Vec<OnceCell<status::Summary>>>,
    search: OnceCell<Vec<list::SearchFields>>,
    query: Entity<InputState>,
    filter: &'static str,
    kind: &'static str,
    sort: &'static str,
    // A one-shot request. Resolve the index against the next rendered, sorted list.
    reveal: Option<String>,
    pub(super) located: Option<String>,
    pub(super) text_scale: f32,
    // Preserve a measured fallback until the window has more room.
    stack_through: Option<Pixels>,
    retained_open: bool,
    force_open: bool,
}

pub(super) fn plugin_identity(id: &str, text: Div, cx: &App) -> Div {
    design::inline_row()
        .w_full()
        .gap(design::GROUP_GAP)
        .child(palette::plugin_tile(id, cx))
        .child(text.flex_1().min_w_0())
}

pub(super) fn plugin_controls(stacked: bool) -> Div {
    design::inline_row()
        .justify_end()
        .when(stacked, |d| d.w_full().flex_wrap())
        .when(!stacked, |d| d.flex_none())
}

pub(super) fn has_settings(p: &InstalledPackage) -> bool {
    let m = &p.manifest;
    !m.settings.is_empty()
        || !p.unavailable_settings.is_empty()
        || p.supports_translation_settings()
        || p.supports_recording_settings()
        || p.supports_clipboard_settings()
        || (m.plugin_id == lesportal_protocol::SCRIPT_PLUGIN
            && m.optional_features
                .iter()
                .chain(&m.required_features)
                .any(|f| f == lesportal_protocol::script_editor::FEATURE))
}

impl ManagerList {
    pub(super) fn sync_packages(&mut self, previous: &LibraryState, next: &LibraryState) {
        self.summaries.take();
        // Only immutable manifest fields survive a new status snapshot. An
        // install, removal, reorder or replacement invalidates their indices.
        if self.search.get().is_some()
            && (previous.packages.len() != next.packages.len()
                || previous.packages.iter().zip(&next.packages).any(|(a, b)| {
                    a.manifest.plugin_id != b.manifest.plugin_id
                        || a.content_hash != b.content_hash
                        || a.source != b.source
                }))
        {
            self.search.take();
        }
    }

    pub(super) fn new(window: &mut Window, cx: &mut Context<LibraryWindow>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(zh!("manager.find")));
        cx.observe_window_activation(window, |view, window, cx| {
            if window.is_window_active() {
                let scale = system_text_scale();
                if scale != view.manager.text_scale {
                    view.manager.text_scale = scale;
                    cx.notify();
                }
            }
        })
        .detach();
        cx.subscribe_in(&query, window, |view, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                view.manager.located = None;
                view.manager_scroll.read(cx).scroll_to_item(0);
                cx.notify();
            }
        })
        .detach();
        Self {
            summaries: OnceCell::new(),
            search: OnceCell::new(),
            query,
            text_scale: system_text_scale(),
            stack_through: None,
            retained_open: false,
            force_open: false,
            filter: "all",
            kind: "all",
            sort: "name",
            reveal: None,
            located: None,
        }
    }
}

impl LibraryWindow {
    pub(super) fn plugin_read_status(&self) -> Option<(&'static str, &'static str)> {
        if self.state.writable {
            None
        } else if matches!(self.state.notice, Some(Err(_))) {
            Some((zh!("library.readFailed"), zh!("library.readHelp")))
        } else {
            Some((zh!("library.loading"), zh!("library.loadingHint")))
        }
    }

    pub(super) fn manage_plugin(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_manager_target(id, None, window, cx);
    }

    pub(super) fn open_manager_target(
        &mut self,
        id: &str,
        tab: Option<super::detail::InfoTab>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.script_editor.is_some()
            && self.guard_script_leave(
                super::script_settings::Leave::Manage(id.to_owned(), tab),
                cx,
            )
        {
            return;
        }
        self.navigate(ShellPage::Manage, cx);
        if self.page != ShellPage::Manage {
            return;
        }
        let Some(index) = self
            .state
            .packages
            .iter()
            .position(|p| p.manifest.plugin_id == id)
        else {
            return;
        };
        if self.selected != id {
            self.select(id.to_owned(), window, cx);
        }
        if !self.matches_manager_filter(index, &self.manager_query(cx)) {
            self.clear_manager_search(window, cx);
        }
        self.manager.located = Some(id.to_owned());
        self.manager.reveal = Some(id.to_owned());
        if let Some(tab) = tab {
            self.open_managed_info(id, tab, window, cx);
        }
        cx.notify();
    }

    pub(super) fn manager_import_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let owner = cx.weak_entity();
        main_style::button("library-import")
            .disabled(
                !self.state.writable
                    || self.pending.is_some()
                    || self.picking
                    || self.state.activity.closing
                    || self.uninstall_delete_data.is_some(),
            )
            .primary()
            .icon(palette::kit_icon(IconName::Plus))
            .label(zh!("manager.import"))
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for (zip, label) in [
                    (true, zh!("manager.importZip")),
                    (false, zh!("manager.importDirectory")),
                ] {
                    let owner = owner.clone();
                    menu = menu.item(design::menu_item(label).on_click(move |_, win, app| {
                        let _ =
                            owner.update(app, |v, cx| v.pick_package_source(None, zip, win, cx));
                    }));
                }
                menu
            })
    }

    pub(super) fn stack_plugin_controls(&self, window: &Window) -> bool {
        let width = window.viewport_size().width;
        self.manager
            .stack_through
            .is_some_and(|limit| width <= limit)
            || width - super::shell::sidebar_layout(window).1 < px(825.) * self.manager.text_scale
    }

    pub(super) fn plugin_row_surface(
        &self,
        segment: design::ListSegment,
        stacked: bool,
        content: design::SplitContent,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let owner = cx.weak_entity();
        design::split_list_segment(
            self.surfaces,
            content,
            segment,
            stacked,
            move |window, app| {
                let width = window.viewport_size().width;
                let owner = owner.clone();
                app.defer(move |app| {
                    let _ = owner.update(app, |view, cx| {
                        if view.manager.stack_through.is_none_or(|limit| width > limit) {
                            view.manager.stack_through = Some(width);
                            cx.notify();
                        }
                    });
                });
            },
            cx,
        )
    }

    pub(super) fn plugin_manager(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let scale = self.manager.text_scale;
        let results = self.filtered_plugins(cx);
        let total = self.state.packages.len();
        let count = if results.items.len() == total {
            format!(zh!("manager.count"), total)
        } else {
            format!(zh!("manager.showing"), results.items.len(), total)
        };
        let head = design::form_row()
            .flex_wrap()
            .flex_none()
            .child(
                design::actions()
                    .child(design::page_title(
                        Label::new(zh!("manager.heading")),
                        scale,
                    ))
                    .child(design::muted(count, scale, cx)),
            )
            .child(
                design::actions()
                    .when(self.state.official.available, |d| {
                        d.child(self.official_refresh(cx))
                    })
                    .child(self.manager_import_menu(cx)),
            );
        let mut page = design::group().flex_1().min_h_0().child(head);
        let pane = window.viewport_size().width - super::shell::sidebar_layout(window).1;
        let tools = design::group()
            .child(self.manager_filters(&results, pane, cx))
            .children(self.official_tools(results.visible_updates, cx));
        let short = window.viewport_size().height < px(640.) * scale || pane < px(820.) * scale;
        let scroll_tools = if short {
            Some(tools)
        } else {
            page = page.child(tools.flex_none());
            None
        };
        page.child(self.installed_list(results.items, scroll_tools, window, cx))
    }
}
