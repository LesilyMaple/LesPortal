//! A size must be derived from a declared design value, not just an uppercase
//! identifier. Only measurements and content conversions have non-token inputs.
use super::super::{dimension, id, path_of, style_name, values};
use super::ownership::{fixed_shortcut, fixed_style, geometry, palette};
use super::{Checker, Expr, Span, TOKENS, parts};
use std::collections::HashSet;
use syn::{BinOp, Item, Lit, Member, Stmt};

pub(crate) fn token_module(file: &str) -> bool {
    matches!(
        file.strip_prefix("crates/ui/src/design/"),
        Some(
            "tokens.rs"
                | "control_tokens.rs"
                | "window_tokens.rs"
                | "icon_tokens.rs"
                | "media_tokens.rs"
        )
    )
}

#[derive(Default)]
pub(crate) struct Catalog(HashSet<String>);

impl Catalog {
    pub(crate) fn collect(&mut self, items: &[Item]) {
        for item in items {
            match item {
                Item::Const(c) => {
                    self.0.insert(id(&c.ident));
                }
                Item::Mod(m) if let Some((_, items)) = &m.content => self.collect(items),
                _ => {}
            }
        }
    }

    pub(super) fn contains(&self, name: &str) -> bool {
        self.0.contains(name)
            || matches!(
                name,
                "MONO_FONT" | "UI_FONT" | "LIGHT_BACKGROUND" | "DARK_BACKGROUND"
            )
    }
}

fn numeric(expr: &Expr) -> Option<f64> {
    match expr {
        Expr::Lit(l) => match &l.lit {
            Lit::Float(n) => n.base10_parse().ok(),
            Lit::Int(n) => n.base10_parse().ok(),
            _ => None,
        },
        Expr::Paren(e) => numeric(&e.expr),
        Expr::Group(e) => numeric(&e.expr),
        Expr::Cast(e) => numeric(&e.expr),
        _ => None,
    }
}

fn branches(expr: &Expr, check: impl Fn(&Expr) -> bool) -> bool {
    let tail = |b: &syn::Block| matches!(&b.stmts[..], [Stmt::Expr(e,None)] if check(e));
    match expr {
        Expr::If(i) => {
            tail(&i.then_branch) && i.else_branch.as_ref().is_some_and(|(_, e)| check(e))
        }
        Expr::Match(m) => m.arms.iter().all(|a| check(&a.body)),
        Expr::Block(b) => tail(&b.block),
        Expr::Paren(p) => check(&p.expr),
        Expr::Group(p) => check(&p.expr),
        _ => false,
    }
}

pub(super) fn primitive(name: &str) -> bool {
    palette(name)
        || matches!(
            name,
            "px" | "rems"
                | "font"
                | "Pixels"
                | "Rems"
                | "FontWeight"
                | "rgb"
                | "rgba"
                | "hsl"
                | "hsla"
                | "oklch"
                | "black"
                | "white"
                | "transparent_black"
                | "transparent_white"
                | "opaque_grey"
                | "red"
                | "green"
                | "blue"
                | "yellow"
                | "linear_gradient"
                | "linear_color_stop"
                | "checkerboard"
                | "pattern_slash"
                | "parse_hex"
                | "try_parse_color"
                | "try_parse_background"
                | "try_parse_background_clamped"
                | "try_parse_theme_color"
                | "oklab_to_rgb"
                | "solid_background"
        )
}

impl Checker<'_> {
    // Parameters are not design values merely because a helper accepts them.
    // Native content and the measured viewport have narrow typed boundaries.
    pub(in crate::rules) fn shared_parameter(&mut self, ident: &syn::Ident, ty: &syn::Type) {
        let syn::Type::Path(ty) = crate::rules::plain_type(ty) else {
            return;
        };
        let path = self.imports.resolve(&ty.path);
        match parts(&path).1 {
            "ColorToken" | "RowColors" | "ScrollbarTokens" => {
                self.scope.locals.paints.insert(id(ident));
            }
            "Hsla" if self.entry() == ("icons.rs", "IconView::render_content") => {
                self.scope.locals.paints.insert(id(ident));
            }
            "SpacingToken" | "SizeToken" | "TypographyToken" => {
                self.scope.locals.measures.insert(id(ident));
            }
            "PanelRowHeight" if self.entry() == ("design/panel.rs", "panel_content") => {
                self.scope.locals.measures.insert(id(ident));
            }
            "Pixels"
                if matches!(
                    self.entry(),
                    ("design.rs", "selection_marker")
                        | ("design/navigation.rs", "segmented")
                        | ("icons.rs", "IconView::render_content")
                        | (
                            "icons/style.rs",
                            "IconSurface::frame" | "IconView::corner_badge"
                        )
                ) =>
            {
                self.scope.locals.measures.insert(id(ident));
            }
            _ => {}
        }
    }

    pub(in crate::rules) fn shared_constant(&mut self, ident: &syn::Ident, value: &Expr) {
        if token_module(self.file) {
            return;
        }
        let name = id(ident);
        let key = name.to_ascii_uppercase();
        if (self.catalog.contains(&name)
            || style_name(&key)
            || key.split('_').any(|p| {
                matches!(
                    p,
                    "PADDING"
                        | "SIGMA"
                        | "RADIUS"
                        | "MARGIN"
                        | "ALPHA"
                        | "OPACITY"
                        | "COLOR"
                        | "FONT"
                        | "GAP"
                        | "INSET"
                        | "SHADOW"
                        | "STROKE"
                )
            }))
            && !self.design_value(value)
        {
            self.emit("UI011", &name, ident.span(), TOKENS);
        }
    }

    // Immutable aliases are recorded after visiting the initializer. A local
    // parameter or pattern binding cannot impersonate an imported token.
    pub(in crate::rules) fn design_value(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Path(p) if p.qself.is_none() => {
                let name = self.imports.expr(p);
                let (owner, key) = parts(&name);
                if p.path.segments.len() == 1 {
                    let raw = id(&p.path.segments[0].ident);
                    if self.scope.locals.bindings.contains_key(&raw) {
                        return self.scope.locals.tokens.contains(&raw);
                    }
                }
                let path = name.strip_prefix("crate::").unwrap_or(&name);
                let path = path.trim_start_matches("super::");
                let path = path.strip_prefix("design::").unwrap_or(path);
                let path = path.strip_prefix("tokens::").unwrap_or(path);
                matches!(
                    (owner, key),
                    ("Pixels", "ZERO") | ("component", "TITLE_BAR_HEIGHT")
                ) || self.catalog.contains(key)
                    && path.matches("::").count() <= 1
                    && matches!(
                        owner,
                        "" | "crate"
                            | "super"
                            | "design"
                            | "tokens"
                            | "space"
                            | "sidebar"
                            | "palette"
                            | "media_tokens"
                            | "window_tokens"
                            | "icon_tokens"
                            | "control_tokens"
                            | "paint"
                    )
            }
            Expr::Unary(u) if matches!(u.op, syn::UnOp::Neg(_)) => self.design_value(&u.expr),
            Expr::Binary(b) => match b.op {
                BinOp::Add(_) | BinOp::Sub(_) => {
                    self.design_value(&b.left) && self.design_value(&b.right)
                }
                BinOp::Mul(_) => self.design_value(&b.left) && self.design_scale(&b.right),
                _ => false,
            },
            Expr::MethodCall(m)
                if matches!(
                    id(&m.method).as_str(),
                    "clone"
                        | "min"
                        | "max"
                        | "as_f32"
                        | "pixels"
                        | "value"
                        | "size"
                        | "line_height"
                ) =>
            {
                self.design_value(&m.receiver) && m.args.iter().all(|a| self.design_value(a))
            }
            Expr::Field(f) => {
                self.design_value(&f.base)
                    || matches!(&f.member,Member::Named(i) if i=="font_family")
                        && matches!(f.base.as_ref(),Expr::MethodCall(m) if m.method=="theme")
            }
            Expr::Call(c) => path_of(&c.func).is_some_and(|p| {
                let full = self.imports.expr(p);
                match parts(&full) {
                    ("design", "window_radius") => {
                        matches!(
                            full.as_str(),
                            "design::window_radius" | "crate::design::window_radius"
                        ) && c
                            .args
                            .first()
                            .is_some_and(|a| matches!(a, Expr::Path(p) if p.path.is_ident("cx")))
                    }
                    ("SpacingToken", "dialog") => {
                        matches!(
                            self.entry(),
                            (
                                "design/motion.rs",
                                "DialogZoom::column"
                                    | "DialogZoom::group"
                                    | "DialogZoom::form_row"
                                    | "DialogZoom::divided_group"
                                    | "DialogZoom::scroll_gutter"
                                    | "DialogZoom::tab"
                            )
                        ) && c.args.len() == 2
                            && c.args.first().is_some_and(|arg| self.design_value(arg))
                            && c.args
                                .last()
                                .and_then(path_of)
                                .is_some_and(|p| p.path.is_ident("self"))
                    }
                    ("OpacityToken", role @ ("panel" | "dialog")) => {
                        let (entry, source) = if role == "panel" {
                            ("PanelEntrance::reveal", "sample")
                        } else {
                            ("DialogReveal::reveal", "self")
                        };
                        self.entry() == ("design/motion.rs", entry)
                            && matches!(c.args.first(), Some(Expr::Field(f))
                                if matches!(&f.member, Member::Named(i) if i == "progress")
                                && path_of(&f.base).is_some_and(|p| p.path.is_ident(source)))
                    }
                    (
                        "icon_tokens" | "control_tokens" | "window_tokens",
                        "grid_stride" | "order_badge_width" | "reading_alpha",
                    ) => !c.args.iter().any(|a| numeric(a).is_some()),
                    ("" | "gpui_kit", "px") => c
                        .args
                        .first()
                        .is_some_and(|a| numeric(a) == Some(0.) || self.design_value(a)),
                    _ => false,
                }
            }),
            _ => branches(expr, |e| self.design_value(e)),
        }
    }

    // Unit conversions, parsing and arbitrary helpers do not establish a
    // theme origin. Preserve immutable bindings and tuple selections of colors.
    pub(in crate::rules) fn paint(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Path(p) => {
                let key = self.imports.expr(p);
                self.scope.locals.paints.contains(&key) || self.design_value(expr)
            }
            Expr::Field(f) => self.paint(&f.base) || self.design_value(expr),
            Expr::Tuple(t) => t.elems.iter().all(|e| self.paint(e)),
            Expr::MethodCall(m) => match id(&m.method).as_str() {
                "theme" if m.args.is_empty() => {
                    matches!(m.receiver.as_ref(), Expr::Path(p) if p.path.is_ident("cx"))
                }
                "color" if m.args.len() == 2 => path_of(&m.receiver).is_some_and(|p| {
                    let name = self.imports.expr(p);
                    parts(&name).0 == "ReadingSurface"
                        || name == "layer" && self.entry() == ("titlebar.rs", "WindowFrame::render")
                }),
                "color" if m.args.is_empty() => self.paint(&m.receiver),
                "alpha" | "opacity" | "mix" | "mix_oklab" | "input_background" | "clone" => {
                    self.paint(&m.receiver)
                }
                "map_or" if self.entry() == ("titlebar.rs", "WindowFrame::render") => {
                    matches!((m.args.first(),m.args.last()),(Some(initial),Some(Expr::Closure(c))) if self.paint(initial) && self.paint(&c.body))
                }
                _ => false,
            },
            Expr::Call(c) => path_of(&c.func).is_some_and(|p| {
                let full = self.imports.expr(p);
                match parts(&full) {
                    // Both the color constructor and its arguments are checked at the call.
                    (_, "rgb" | "rgba") => true,
                    (
                        "ColorToken",
                        "clear" | "surface" | "popup" | "outline" | "ink" | "reading"
                        | "reading_fill" | "card_stroke" | "focus_color" | "contrast_color"
                        | "dialog" | "dialog_overlay",
                    )
                    | ("RowColors" | "ScrollbarTokens", "new")
                    | ("Theme", "global")
                    | ("icon_tokens", "channel_segment" | "brand_palette")
                    | ("crate", "window_surface")
                    | ("", "dialog_background" | "recording_color") => {
                        !c.args.iter().any(values::literal_color)
                    }
                    _ => false,
                }
            }),
            _ => branches(expr, |e| self.paint(e)),
        }
    }

    pub(in crate::rules) fn remember_paint(&mut self, pat: &syn::Pat) {
        match pat {
            syn::Pat::Ident(p) if p.mutability.is_none() => {
                self.scope.locals.paints.insert(id(&p.ident));
            }
            syn::Pat::Tuple(t) => {
                for p in &t.elems {
                    self.remember_paint(p)
                }
            }
            _ => {}
        }
    }

    fn content_pixel(&self, e: &Expr) -> bool {
        match (self.entry(), e) {
            (("scroll.rs", "Target::write"), Expr::Path(p)) => p.path.is_ident("value"),
            (("input/frame.rs", "Frame::span"), Expr::Binary(b)) => {
                matches!(b.op, BinOp::Div(_))
                    && matches!(b.left.as_ref(),Expr::Cast(c) if matches!(c.expr.as_ref(),Expr::Path(p) if p.path.is_ident("value")))
                    && matches!(b.right.as_ref(),Expr::Field(f) if matches!(&f.member, Member::Named(i) if i=="scale"))
            }
            (("icons/style.rs", "IconView::styled"), Expr::MethodCall(m)) => {
                m.method == "side" && m.args.is_empty()
            }
            _ => false,
        }
    }

    fn content_color(&self, e: &Expr) -> bool {
        match (self.entry(), e) {
            (
                ("design/media.rs", "annotation_input" | "swatch")
                | ("icons/picker/colors.rs", "IconPicker::custom_fields"),
                Expr::Path(p),
            ) => p.path.is_ident("color"),
            (("design/media.rs", "color_sample"), Expr::Call(c)) => {
                path_of(&c.func).is_some_and(|p| self.imports.expr(p) == "u32::from_be_bytes")
                    && matches!(c.args.first(),Some(Expr::Array(a)) if a.elems.len()==4 && numeric(&a.elems[0])==Some(0.) &&
                    a.elems.iter().skip(1).zip(["r","g","b"]).all(|(e,n)|matches!(e, Expr::Path(p) if p.path.is_ident(n))))
            }
            (("icons/style.rs", "IconView::sized"), Expr::Path(p)) => p.path.is_ident("bg"),
            (("icons/style.rs", "IconView::sized"), Expr::Field(f)) => {
                matches!(&f.member,Member::Named(i) if i=="foreground")
            }
            (("icons/picker/colors.rs", "ColorPanel::new"), Expr::MethodCall(m)) => {
                m.method == "value" && m.args.is_empty()
            }
            (("icons/picker/colors.rs", "ColorPanel::refresh"), Expr::Path(p)) => {
                p.path.is_ident("base")
            }
            _ => false,
        }
    }

    pub(in crate::rules) fn scale_origin(&self, e: &Expr) -> bool {
        matches!(e,Expr::Call(c) if path_of(&c.func).is_some_and(|p|
            matches!(parts(&self.imports.expr(p)), ("runtime","text_scale") | ("crate","system_text_scale"))))
    }

    fn design_scale(&self, e: &Expr) -> bool {
        matches!(numeric(e), Some(0.5 | 1. | 2.))
            || matches!(e, Expr::Path(p) if p.path.is_ident("scale") && self.scope.locals.scales.contains("scale"))
            || branches(e, |a| self.design_scale(a))
    }

    // Some layout APIs also receive a real content constraint or a viewport
    // measurement. Do not propagate this permission to padding, type or paint.
    fn measured(&self, e: &Expr) -> bool {
        if self.design_value(e) {
            return true;
        }
        match e {
            Expr::Path(p) => {
                let path = self.imports.expr(p);
                self.scope.locals.measures.contains(&path)
                    || matches!(
                        (self.entry(), path.as_str()),
                        (("design/panel.rs", "panel_content"), "lift")
                            | (("input.rs", "Input::render"), "height")
                            | (
                                ("scroll/container.rs", "MountedViewport::scrollbar"),
                                "width" | "hover_width"
                            )
                    )
            }
            Expr::Unary(u) if matches!(u.op, syn::UnOp::Neg(_)) => self.measured(&u.expr),
            Expr::Binary(b) => match b.op {
                BinOp::Add(_) | BinOp::Sub(_) => self.measured(&b.left) && self.measured(&b.right),
                BinOp::Mul(_) => self.measured(&b.left) && self.design_scale(&b.right),
                _ => false,
            },
            Expr::MethodCall(m)
                if m.args.is_empty()
                    && self.entry() == ("design/typography.rs", "text")
                    && matches!(id(&m.method).as_str(), "size" | "line_height") =>
            {
                self.measured(&m.receiver)
            }
            Expr::MethodCall(m) if m.method == "pixels" && m.args.is_empty() => {
                self.measured(&m.receiver)
            }
            Expr::MethodCall(m) if m.args.is_empty() => matches!(
                id(&m.method).as_str(),
                "face_height"
                    | "target_height"
                    | "input_px"
                    | "window_size"
                    | "viewport_size"
            ),
            Expr::Field(f) => matches!(&f.member, Member::Named(i) if i=="track_width")
                && self.paint(&f.base),
            Expr::Call(c) => path_of(&c.func).is_some_and(|p| {
                parts(&self.imports.expr(p)).1 == "relative"
                    && matches!(c.args.first(), Some(Expr::Binary(b)) if matches!(b.op, BinOp::Div(_)) && numeric(&b.right).is_none())
            }),
            _ => branches(e, |x| self.measured(x)),
        }
    }

    pub(in crate::rules) fn shared_call(&mut self, full: &str, at: Span, arg: Option<&Expr>) {
        if token_module(self.file) {
            return;
        }
        let (owner, name) = parts(full);
        let entry = self.entry();
        let allowed = match (owner, name) {
            ("Font", "new" | "default" | "from") => false,
            (_, "font") => match entry {
                ("design/media.rs", "recording_font") => arg
                    .and_then(path_of)
                    .is_some_and(|p| parts(&self.imports.expr(p)).1 == "MONO_FONT"),
                ("design/typography.rs", "window_text_run") => {
                    matches!(arg, Some(Expr::MethodCall(m)) if m.method == "clone"
                        && matches!(m.receiver.as_ref(), Expr::Field(f)
                            if matches!(&f.member, Member::Named(i) if i=="font_family") && self.paint(&f.base)))
                }
                _ => false,
            },
            ("Pixels" | "Rems", "ZERO") => true,
            ("Pixels" | "Rems", "from" | "new" | "default" | "from_f32" | "try_from") => false,
            (
                "Hsla" | "Rgba" | "Color",
                "from" | "new" | "from_str" | "from_hex" | "hex" | "from_rgb" | "from_rgba"
                | "from_u32" | "try_from" | "default",
            ) => matches!(
                (entry, owner, name),
                (("input/frame.rs", "Frame::span"), "Hsla", "from")
            ),
            (_, "px" | "rems") => arg.is_some_and(|e| {
                numeric(e) == Some(0.) || self.design_value(e) || self.content_pixel(e)
            }),
            (_, "rgb" | "rgba") => {
                arg.is_some_and(|e| self.design_value(e) || self.content_color(e))
            }
            _ => !primitive(name),
        };
        if !allowed {
            self.emit("UI011", full, at, TOKENS);
        }
    }

    pub(super) fn check_metric(&mut self, name: &str, at: Span, arg: Option<&Expr>, arity: usize) {
        let entry = self.entry();
        let token = token_module(self.file);
        let declared = || arg.is_some_and(|v| self.design_value(v));
        let param = |key: &str| matches!(arg,Some(Expr::Path(p)) if p.path.is_ident(key) && self.scope.locals.parameters.contains(key));
        // Token definitions may compute colors, never paint or lay out a control.
        let ok = match name {
            n if fixed_shortcut(n) || fixed_style(n) => false,
            "rounded_none" | "rounded_full" => !token,
            n if n == "rounded"
                || n.starts_with("rounded_")
                || n == "corner_radii"
                || n == "radius" && arity > 0 =>
            {
                !token
                    && (declared()
                        || entry == ("titlebar.rs", "title_bar") && param("radius")
                        || entry == ("icons/style.rs", "IconSurface::frame")
                            && matches!(arg,Some(Expr::MethodCall(m)) if m.method=="radius_for" && m.args.iter().all(|a|self.measured(a))))
            }
            n if dimension(n)
                || matches!(
                    n,
                    "border"
                        | "border_b"
                        | "border_s"
                        | "border_e"
                        | "border_t"
                        | "border_l"
                        | "border_r"
                        | "border_x"
                        | "border_y"
                        | "spread_radius"
                        | "blur_radius"
                        | "text_decoration_thickness"
                ) =>
            {
                !token
                    && (declared()
                        || entry == ("design/media.rs", "divider")
                            && name == "mx"
                            && param("margin")
                        || entry == ("input.rs", "Input::render")
                            && name == "px"
                            && matches!(arg,Some(Expr::MethodCall(m)) if m.method=="input_px"))
            }
            n if geometry(n) && arity > 0 => !token && arg.is_some_and(|a| self.measured(a)),
            "font_family" => {
                !token
                    && (declared()
                        || matches!(arg,Some(Expr::MethodCall(m)) if m.method=="clone" && matches!(m.receiver.as_ref(),Expr::Field(f) if matches!(&f.member,Member::Named(i) if i=="font_family") && self.paint(&f.base))))
            }
            "text_size" | "line_height" if arity > 0 => {
                !token
                    && (declared()
                        || entry == ("design/typography.rs", "text")
                            && arg.is_some_and(|e| self.measured(e))
                        || entry == ("design/media.rs", "annotation_input") && param("font"))
            }
            "font_weight" => !token && declared(),
            "set_rem_size" => {
                entry == ("design/typography.rs", "prepare_main_window")
                    && declared()
                    && arg
                        .and_then(path_of)
                        .is_some_and(|p| parts(&self.imports.expr(p)).1 == "BODY")
            }
            "bold" => false,
            "font" | "italic" | "font_style" | "font_features" | "letter_spacing" | "tracking"
            | "leading" => false,
            "alpha" | "opacity" | "mix" | "mix_oklab" | "lighten" | "darken" | "fade_out"
            | "divide" | "hue" | "saturation" | "lightness"
                if arity > 0 =>
            {
                token
                    || declared()
                    || matches!(name, "opacity" | "alpha")
                        && (matches!(arg.and_then(numeric), Some(0. | 1.))
                            || entry == ("design/panel.rs", "RowFace::render")
                                && matches!(arg,Some(Expr::Path(p)) if p.path.is_ident("amount")))
            }
            "blend" | "grayscale" | "invert" | "invert_l" => token,
            "apply" if arity == 1 => token,
            "color" if arity == 2 || arity == 0 => true, // ReadingSurface::color(window,cx)
            "bg"
            | "bg_color"
            | "background"
            | "foreground"
            | "text_color"
            | "border_color"
            | "color"
            | "text_bg"
            | "text_decoration_color" => !token && arg.is_some_and(|a| self.paint(a)),
            "child" | "children" | "flex" | "flex_col" | "flex_row" | "items_center"
            | "size_full" | "w_full" | "h_full" => !token,
            _ => true,
        };
        if !ok {
            self.emit("UI011", name, at, TOKENS);
        }
    }
}
