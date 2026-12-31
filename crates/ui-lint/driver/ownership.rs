// Include Kit's public type aliases and wrappers which construct controls internally.
pub fn widget(owner: &str) -> Option<&'static str> {
    Some(match owner {
        "Checkbox" => "checkbox",
        "Switch" => "switch",
        "Radio" => "radio",
        "RadioGroup" => "radio_group",
        "TabBar" => "tab_bar",
        "Tab" => "tab",
        "Link" => "link",
        "PopupMenuItem" => "menu_item",
        "Tooltip" => "tooltip",
        "Progress" => "progress",
        "Empty" | "EmptyHeader" | "EmptyTitle" => "empty",
        "EmptyContent" => "empty_content",
        "DialogTitle" => "dialog_heading",
        _ => return None,
    })
}

// GPUI Kit generates these functions from its palette, including e.g. blue_500.
pub fn palette(name: &str) -> bool {
    let base = match name.rsplit_once('_') {
        Some((
            base,
            "50" | "100" | "200" | "300" | "400" | "500" | "600" | "700" | "800" | "900" | "950",
        )) => base,
        _ => name,
    };
    matches!(
        base,
        "slate"
            | "gray"
            | "zinc"
            | "neutral"
            | "stone"
            | "red"
            | "orange"
            | "amber"
            | "yellow"
            | "lime"
            | "green"
            | "emerald"
            | "teal"
            | "cyan"
            | "sky"
            | "blue"
            | "indigo"
            | "violet"
            | "purple"
            | "fuchsia"
            | "pink"
            | "rose"
    )
}

pub fn fixed_style(name: &str) -> bool {
    let n = name.strip_prefix("neg_").unwrap_or(name);
    short_spacing(n)
        || fixed_shortcut(n) && !n.match_indices('_').any(|(i, _)| geometry(&n[..i]))
        || n.starts_with("rounded_")
            && !matches!(
                n,
                "rounded_full"
                    | "rounded_none"
                    | "rounded_t"
                    | "rounded_b"
                    | "rounded_l"
                    | "rounded_r"
                    | "rounded_s"
                    | "rounded_e"
                    | "rounded_tl"
                    | "rounded_tr"
                    | "rounded_bl"
                    | "rounded_br"
            )
        || matches!(
            n,
            "leading_none"
                | "leading_tight"
                | "leading_snug"
                | "leading_normal"
                | "leading_relaxed"
                | "leading_loose"
                | "tracking_tighter"
                | "tracking_tight"
                | "tracking_normal"
                | "tracking_wide"
                | "tracking_wider"
                | "tracking_widest"
        )
}

pub fn component(name: &str) -> bool {
    matches!(
        name,
        "Button"
            | "Accordion"
            | "ButtonGroup"
            | "ButtonCustomVariant"
            | "ButtonVariant"
            | "ButtonRounded"
            | "DropdownButton"
            | "InputGroupButton"
            | "InputGroupInput"
            | "InputGroupTextarea"
            | "Input"
            | "Textarea"
            | "ListItem"
            | "Kbd"
            | "Slider"
            | "Scrollbar"
            | "UniformList"
            | "ScrollbarStyles"
            | "ScrollbarThumbStyle"
            | "ScrollbarTrackStyle"
            | "Style"
            | "StyleRefinement"
            | "TextStyle"
            | "TextStyleRefinement"
            | "BoxShadow"
    )
}

// Secondary styling APIs can bypass Styled and all of its checked setters.
pub fn style_override(name: &str) -> bool {
    matches!(
        name,
        "with_highlights"
            | "with_default_highlights"
            | "with_foreground_ranges"
            | "with_foreground"
            | "with_muted_foreground"
            | "with_folded_color"
            | "with_body_font_size"
            | "with_code_background"
            | "with_background"
            | "with_color"
            | "with_styles"
            | "with_list_style"
            | "with_loading_style"
            | "with_row_style"
            | "with_shimmer_style"
            | "with_stack_style"
            | "with_jump_button_style"
            | "with_inline_code_style"
            | "with_blockquote_style"
            | "header_style"
            | "indicator_style"
            | "label_style"
            | "separator_style"
            | "shortcut_style"
            | "sidebar_style"
            | "title_style"
            | "track_style"
            | "trigger_style"
            | "set_panel_style"
            | "set_editor_style"
            | "bar_color"
            | "dot_fill_color"
            | "dot_stroke_color"
            | "highlight_color"
            | "label_color"
            | "value_color"
            | "color_style"
            | "outline_background"
            | "set_client_corner_radii"
            | "with_font_family_overrides"
            | "apply_semantic_config"
            | "apply_semantic_config_str"
            | "apply_semantic_tokens"
            | "load_themes_from_str"
    )
}

pub fn method(entry: (&str, &str), name: &str, arity: usize) -> bool {
    let variant = matches!(
        entry,
        ("design.rs", "filter_control")
            | ("design/controls.rs", "row_button")
            | ("compact.rs", "compact_button")
    );
    let bar = entry == ("scroll/container.rs", "MountedViewport::scrollbar");
    match name {
        "with_highlights" if arity == 1 => entry == ("design/controls.rs", "source_excerpt"),
        name if style_override(name) => false,
        "radius" if arity > 0 => bar,
        "margin" | "margin_top" | "highlight" | "font_size" | "set_font" | "stroke_width"
        | "dot_size" | "icon_size" | "selection_color" | "line_through" | "with_text_system"
        | "debug" | "debug_below"
            if arity > 0 =>
        {
            false
        }
        "set_background_appearance" => matches!(
            entry,
            (
                "material.rs",
                "Binding::apply" | "Binding::solid" | "configure"
            )
        ),
        "with_size" => matches!(
            entry,
            ("design/controls.rs", "sized_icon" | "query_textarea") | ("input.rs", "Input::render")
        ),
        "hover" => matches!(entry, ("design.rs", "row_states" | "filter_control")),
        "active" => matches!(entry, ("design.rs", "pressed_and_focus" | "filter_control")),
        "shadow" if entry == ("design/controls.rs", "readonly_line_row") => true,
        "focus_visible" | "shadow" => matches!(
            entry,
            ("design.rs", "pressed_and_focus") | ("compact.rs", "main_window_button")
        ),
        "focus_ring" => matches!(
            entry,
            ("design.rs", "check_surface") | ("compact.rs", "main_window_button")
        ),
        "group_hover" | "group_active" => {
            matches!(
                entry,
                ("compact.rs", "compact_button") | ("titlebar.rs", "caption_button")
            ) || name == "group_hover" && entry == ("icons/style.rs", "IconView::editable")
        }
        "on_hover" => entry == ("design/panel.rs", "RowFace::render"),
        "shadow_none" => matches!(
            entry,
            ("compact.rs", "compact_button")
                | ("design/dialog_composition.rs", "DialogComposition::shell")
        ),
        "custom" => variant,
        "appearance" if arity == 0 => true, // IconPicker data getter
        "appearance"
            if matches!(
                entry,
                ("design/controls.rs", "query_textarea" | "readonly_textarea")
            ) =>
        {
            true
        }
        "bordered"
            if matches!(
                entry,
                (
                    "design/controls.rs",
                    "readonly_textarea" | "detail_accordion"
                )
            ) =>
        {
            true
        }
        "appearance" | "bordered" | "focus_bordered" => matches!(
            entry,
            ("input.rs", "Input::new")
                | ("design/controls.rs", "readonly_line")
                | ("design/media.rs", "annotation_input")
        ),
        "focus" => arity == 2, // focus(window, cx) moves focus, it does not style it.
        // HighlightStyleResolver::style(token) is a semantic theme lookup.
        "style"
            if arity == 1
                && matches!(
                    entry,
                    (
                        "design/controls.rs",
                        "SourceSyntax::styles" | "source_excerpt"
                    )
                ) =>
        {
            true
        }
        "style" => matches!(
            entry,
            ("design/runtime.rs", "snapshot")
                | ("design/media.rs", "overlay_root")
                | ("scroll/container.rs", "ScrollContainer::uniform_list")
        ),
        "styles" | "thumb" | "track" | "thumb_active" | "thumb_hover" | "track_hover"
        | "track_active" => bar,
        "scrollbar" => entry == ("scroll/input_region.rs", "InputRegion::prepaint"),
        "overflow_y_scroll" => matches!(
            entry,
            (
                "scroll/container.rs",
                "ScrollContainer::vertical" | "ScrollContainer::tracked_vertical"
            )
        ),
        "overflow_scroll" => entry == ("scroll/container.rs", "ScrollContainer::two_axis"),
        "track_scroll" => matches!(
            entry,
            (
                "scroll/container.rs",
                "ScrollContainer::two_axis"
                    | "ScrollContainer::tracked_vertical"
                    | "ScrollContainer::render"
                    | "ScrollContainer::uniform_list"
            )
        ),
        "overflow_x_scroll" => entry == ("scroll/container.rs", "ScrollContainer::horizontal"),
        "paddings"
        | "margins"
        | "with_variant"
        | "focus_ring_style"
        | "base_style"
        | "hover_style"
        | "active_style"
        | "focus_style"
        | "in_focus"
        | "group_focus"
        | "group_focus_visible"
        | "drag_over"
        | "group_drag_over"
        | "style_mut"
        | "refine_style"
        | "with_style"
        | "content_style"
        | "text_style"
        | "text_style_mut"
        | "interactivity"
        | "interactivity_mut"
        | "horizontal_scrollbar"
        | "vertical_scrollbar"
        | "overflow_scrollbar"
        | "overflow_x_scrollbar"
        | "overflow_y_scrollbar"
        | "on_scroll_wheel"
        | "on_scroll"
        | "box_shadow"
        | "is_hovered"
        | "hover_listener_mode"
        | "scrollbar_width"
        | "border_widths"
        | "border_corners"
        | "border_edges"
        | "border_dashed"
        | "popover_shadow"
        | "toast_shadow"
        | "raised_shadow" => false,
        _ => true,
    }
}
pub fn constructor(
    entry: (&str, &str),
    owner: &str,
    name: &str,
    local_input: bool,
    tokens: bool,
) -> bool {
    match (owner, name) {
        ("Accordion", "new") => entry == ("design/controls.rs", "detail_accordion"),
        ("Button", "new") => entry == ("design.rs", "window_button"),
        ("ListItem", "new") => entry == ("design.rs", "list_row"),
        ("ButtonGroup", "new") => entry == ("design/navigation.rs", "segmented"),
        ("Kbd", "new") => entry == ("design/controls.rs", "keycap"),
        ("Slider", "new") => entry == ("design/controls.rs", "slider"),
        ("Textarea", "new") => entry == ("design/controls.rs", "textarea"),
        ("Input", "new") if local_input => {
            matches!(entry, ("design/controls.rs", "input" | "compact_input"))
        }
        ("Input", "new") => matches!(
            entry,
            ("input.rs", "Input::new")
                | ("design/controls.rs", "readonly_line")
                | ("design/media.rs", "annotation_input")
        ),
        ("ButtonCustomVariant", "new") => matches!(
            entry,
            ("design.rs", "filter_control")
                | ("design/controls.rs", "row_button")
                | ("compact.rs", "compact_button")
        ),
        ("BoxShadow", "new") => matches!(
            entry,
            ("design.rs", "inset_focus") | ("compact.rs", "main_window_button")
        ),
        ("Scrollbar", "new") => entry == ("scroll/container.rs", "MountedViewport::scrollbar"),
        ("ButtonRounded", "from") if tokens => true,
        (_, "box_shadow") => false,
        (
            _,
            "div" | "h_flex" | "v_flex" | "canvas" | "window_button" | "main_window_button" | "new"
            | "default" | "render" | "into_element" | "list_row" | "inset_row" | "compact_button",
        ) if tokens => false,
        _ => !component(owner),
    }
}

pub fn dimension(method: &str) -> bool {
    [
        "p", "px", "py", "pl", "pr", "pt", "pb", "m", "mx", "my", "ml", "mr", "mt", "mb", "gap",
        "gap_x", "gap_y", "paddings", "margins", "ps", "pe", "ms", "me",
    ]
    .contains(&method)
}

pub fn short_spacing(name: &str) -> bool {
    let name = name.strip_prefix("neg_").unwrap_or(name);
    name.split_once('_').is_some_and(|(prefix, n)| {
        let n = if prefix == "gap" {
            n.strip_prefix("x_")
                .or_else(|| n.strip_prefix("y_"))
                .unwrap_or(n)
        } else {
            n
        };
        dimension(prefix) && n != "0" && (n == "px" || n.starts_with(|c: char| c.is_ascii_digit()))
    })
}

pub fn geometry(n: &str) -> bool {
    matches!(
        n,
        "w" | "h"
            | "min_w"
            | "min_h"
            | "max_w"
            | "max_h"
            | "size"
            | "width"
            | "height"
            | "top"
            | "right"
            | "bottom"
            | "left"
            | "inset"
            | "inset_s"
            | "inset_e"
            | "inset_x"
            | "inset_y"
            | "basis"
            | "flex_basis"
    )
}

pub fn fixed_shortcut(name: &str) -> bool {
    if short_spacing(name) {
        return true;
    }
    let n = name.strip_prefix("neg_").unwrap_or(name);
    if n.starts_with("shadow_") && n != "shadow_none"
        || n.starts_with("debug_")
            && matches!(
                n,
                "debug_red" | "debug_blue" | "debug_green" | "debug_yellow" | "debug_pink"
            )
    {
        return true;
    }
    n.split_once('_').is_some_and(|(role, suffix)| {
        role == "text"
            && (matches!(suffix, "xs" | "sm" | "base" | "lg" | "xl") || suffix.ends_with("xl"))
    }) || n.match_indices('_').any(|(i, _)| {
        let (prefix, suffix) = (&n[..i], &n[i + 1..]);
        (geometry(prefix)
            || dimension(prefix)
            || prefix.starts_with("border")
            || prefix == "text_decoration"
            || prefix == "leading"
            || prefix == "tracking")
            && suffix != "0"
            && (suffix == "px" || suffix.starts_with(|c: char| c.is_ascii_digit()))
    })
}
