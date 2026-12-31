use super::{LibraryState, TargetId};
use gpui_kit::{AnyElement, App, Div, assets::IconName, component::Icon, prelude::*};
use lesportal_protocol::{SCRIPT_PLUGIN, TRANSLATION_PLUGIN};
use lesportal_ui::design::PluginBrand;
pub(in crate::library_ui) use lesportal_ui::kit_icon;
use lesportal_ui::{IconAppearance, IconCatalog, IconChoice, IconSurface, IconView, ScriptIcon};

// Plugin tiles and sidebar icons keep their own branding.
fn plugin_style(id: &str) -> (Option<IconName>, PluginBrand) {
    match id {
        "org.lesportal.screenshot" => (Some(IconName::Scan), PluginBrand::Screenshot),
        "org.lesportal.window-topmost" => (Some(IconName::Pin), PluginBrand::WindowTopmost),
        TRANSLATION_PLUGIN => (Some(IconName::Languages), PluginBrand::Translation),
        "org.lesportal.clipboard" => (Some(IconName::ClipboardClock), PluginBrand::Clipboard),
        "org.lesportal.file-unlocker" => (Some(IconName::FileLock), PluginBrand::Generic),
        crate::library::quick_preview::PLUGIN => (Some(IconName::Eye), PluginBrand::Generic),
        "org.lesportal.smart-search" => (Some(IconName::Search), PluginBrand::Generic),
        "org.lesportal.volume" => (Some(IconName::Volume2), PluginBrand::Volume),
        SCRIPT_PLUGIN => (Some(IconName::SquareTerminal), PluginBrand::ScriptActions),
        _ => (None, PluginBrand::Generic),
    }
}

pub(in crate::library_ui) fn plugin_icon(id: &str) -> Icon {
    plugin_style(id)
        .0
        .map(kit_icon)
        .unwrap_or_else(|| lesportal_ui::kit_icon(gpui_kit::assets::IconName::Cpu))
}

pub(crate) fn placeholder(target: &TargetId) -> IconChoice {
    IconChoice::Builtin(
        if target.config.is_some() {
            "settings"
        } else {
            "play"
        }
        .into(),
    )
}

impl LibraryState {
    fn default_choice(&self, target: &TargetId) -> IconChoice {
        if let Some(id) = self
            .packages
            .iter()
            .chain(&self.retained)
            .find(|p| p.manifest.plugin_id == target.plugin)
            .and_then(|p| p.manifest.action_icon(&target.action))
            .filter(|id| IconCatalog::contains(id))
        {
            return IconChoice::Builtin(id.to_owned());
        }
        plugin_style(&target.plugin)
            .0
            .and_then(|name| {
                let path = name.path();
                Some(IconChoice::Builtin(
                    path.strip_prefix("icons/")?
                        .strip_suffix(".svg")?
                        .to_owned(),
                ))
            })
            .unwrap_or_default()
    }

    /// Ignore only this exact target's manual layer when previewing Reset.
    pub(crate) fn inherited_icon(&self, target: &TargetId) -> IconAppearance {
        let mut parent = IconAppearance::default();
        if target.config.is_some() {
            if let Some(saved) = self
                .icons
                .get(&TargetId::action(&target.plugin, &target.action))
            {
                parent = saved.manual();
            }
            if target.is_script() {
                let script = self.icons.get(target);
                return ScriptIcon {
                    automatic: script.and_then(|s| s.automatic.clone()),
                    source_icon: script.and_then(|s| s.source_icon.clone()),
                    ..Default::default()
                }
                .appearance(&parent);
            }
        }
        if parent.choice == IconChoice::Default {
            parent.choice = self.default_choice(target);
        }
        parent
    }

    pub(crate) fn target_icon(&self, target: &TargetId) -> IconAppearance {
        let inherited = self.inherited_icon(target);
        match self.icons.get(target) {
            Some(saved) => saved.manual().resolved(&inherited),
            None => inherited,
        }
    }
}

pub(in crate::library_ui) fn with_placeholder(
    mut icon: IconAppearance,
    target: &TargetId,
) -> IconAppearance {
    if icon.choice == IconChoice::Default {
        icon.choice = placeholder(target);
    }
    icon
}

pub(in crate::library_ui) fn action_tile(
    state: &LibraryState,
    target: &TargetId,
    cx: &App,
) -> AnyElement {
    IconView::styled(
        &with_placeholder(state.target_icon(target), target),
        IconSurface::List,
        cx,
    )
}

/// Unlike the catalog, the variable-height plugin feature list is not virtual.
/// Avoid decoding images for hundreds of offscreen script rows.
pub(in crate::library_ui) fn visible_action_tile(
    state: std::sync::Arc<LibraryState>,
    target: TargetId,
) -> impl IntoElement {
    lesportal_ui::design::visible_action_icon(move || {
        with_placeholder(state.target_icon(&target), &target)
    })
}

pub(in crate::library_ui) fn plugin_tile(id: &str, cx: &App) -> Div {
    let (_, brand) = plugin_style(id);
    IconView::plugin_tile(plugin_icon(id), brand, cx)
}
