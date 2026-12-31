use super::Report;
use shared::ownership::{dimension, fixed_style, palette, short_spacing, widget};
#[path = "../build/files.rs"]
pub(crate) mod files;

pub(crate) const BUILT: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/policy.rs"));

pub fn verify_engine(root: &std::path::Path) -> std::io::Result<()> {
    for (name, expected) in [
        (
            ".cargo/config.toml",
            "[build]\nrustc-workspace-wrapper = \".cargo/lesportal-ui-driver.exe\"",
        ),
        (
            "rust-toolchain.toml",
            "[toolchain]\nchannel = \"1.100.1\"\nprofile = \"minimal\"\ntargets = [\"x86_64-pc-windows-msvc\"]",
        ),
    ] {
        let path = super::sources::checked(&root.join(name))?;
        if std::fs::read_to_string(path)?.replace("\r\n", "\n").trim() != expected {
            return Err(super::fail(format!(
                "error[UI015] 请恢复受控编译配置 {name}"
            )));
        }
    }
    crate::evidence::verify_policy(root)?;
    let current = files::policy(&root.join("crates/ui-lint"))?;
    if !current
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .eq(BUILT.iter().copied())
    {
        return Err(std::io::Error::other(
            "UI 检查器与当前规则不一致，请从相同源码重新构建 lesportal-ui-lint --release 或更新 SDK",
        ));
    }
    Ok(())
}
use proc_macro2::Span;
use std::collections::{HashMap, HashSet};
use syn::{
    Expr, ExprMethodCall, File, Ident, Token, UseTree,
    ext::IdentExt,
    punctuated::Punctuated,
    spanned::Spanned,
    visit::{self, Visit},
};

const BUTTON: &str = "请用 main_window_button、main_style::button 或 design::window_button";
const ROW: &str = "请用 design::list_row、inset_row 或 check_surface";
const SPACING: &str = "请用 design 布局或间距令牌，避免手写边距";
const TYPE: &str = "请用 design 的文字层级、字体和行高";
const COLOR: &str = "请从主题、ReadingSurface 或共享语义色取色";
const STATE: &str = "请使用共享交互组件或 design::row_states";
const SCROLL: &str =
    "请使用 ScrollContainer 的 vertical、horizontal、uniform_list、tracked_vertical 或 two_axis";
const COMPOUND: &str = "请使用已有的复合控件或 design 布局";
const CONSTANT: &str = "通用样式常量应放入 lesportal-ui，页面引用设计令牌";

mod drawing;
mod dynamic;
mod macros;
mod main_window;
mod origins;
mod shared;
pub(crate) use shared::Catalog;
pub(super) use shared::token_module;
mod values;

fn id(i: &Ident) -> String {
    i.unraw().to_string()
}

// Collect only the current lexical scope. A use in a nested module or block
// must not redirect a call elsewhere in the same source file.
#[derive(Default, Clone)]
struct Imports(HashMap<String, String>);

impl Imports {
    fn collect(&mut self, prefix: &str, tree: &UseTree) {
        match tree {
            UseTree::Path(p) => self.collect(&format!("{prefix}{}::", id(&p.ident)), &p.tree),
            UseTree::Group(g) => {
                for item in &g.items {
                    self.collect(prefix, item)
                }
            }
            UseTree::Name(n) => self.bind(prefix, &n.ident, &n.ident),
            UseTree::Rename(r) => self.bind(prefix, &r.ident, &r.rename),
            _ => {}
        }
    }
    fn bind(&mut self, prefix: &str, original: &Ident, alias: &Ident) {
        let full = if original == "self" {
            prefix.trim_end_matches("::").to_owned()
        } else {
            format!("{prefix}{}", id(original))
        };
        let key = if alias == "self" {
            full.rsplit("::").next().unwrap().to_owned()
        } else {
            id(alias)
        };
        self.0.insert(key, full);
    }
    fn resolve(&self, path: &syn::Path) -> String {
        let mut full = path
            .segments
            .iter()
            .map(|s| id(&s.ident))
            .collect::<Vec<_>>()
            .join("::");
        let mut seen = HashSet::new();
        loop {
            let head = full.split("::").next().unwrap();
            let Some(next) = self.0.get(head) else { break };
            if !seen.insert(head.to_owned()) {
                break;
            }
            full = format!("{next}{}", &full[head.len()..]);
        }
        full
    }
    fn expr(&self, p: &syn::ExprPath) -> String {
        if let Some(q) = &p.qself
            && let syn::Type::Path(ty) = plain_type(&q.ty)
        {
            return format!(
                "{}::{}",
                self.resolve(&ty.path),
                id(&p.path.segments.last().unwrap().ident)
            );
        }
        self.resolve(&p.path)
    }
}

type Site = (usize, usize);
fn site(at: Span) -> Site {
    (at.start().line, at.start().column)
}

#[derive(Clone, Copy)]
struct View {
    origin: Site,
}

#[derive(Default, Clone)]
struct Locals {
    tokens: HashSet<String>,
    scales: HashSet<String>,
    views: HashMap<String, View>,
    bindings: HashMap<String, Site>,
    parameters: HashSet<String>,
    paints: HashSet<String>,
    measures: HashSet<String>,
}

#[derive(Default)]
struct Scope {
    name: String,
    locals: Locals,
    views: Vec<(Span, String)>,
    wrapped: HashSet<Site>,
    // Branches can change an outer variable. Track the declaration site so
    // restoring the lexical environment doesn't forget a possible fixed value
    // or attribute a shadowing variable's writes to its namesake.
    fixed: HashSet<Site>,
}

struct Checker<'a> {
    report: &'a mut Report,
    file: &'a str,
    shared: bool,
    catalog: &'a Catalog,
    nested: usize,
    imports: Imports,
    origins: origins::Definitions,
    impl_type: String,
    scope: Scope,
}

pub(super) fn check(report: &mut Report, file: &str, ast: &File, shared: bool, catalog: &Catalog) {
    let mut checker = Checker {
        report,
        file,
        shared,
        catalog,
        nested: 0,
        imports: Imports::default(),
        origins: origins::Definitions::default(),
        impl_type: String::new(),
        scope: Scope::default(),
    };
    checker.declare(ast.items.iter());
    checker.check_main_window(ast);
    checker.visit_file(ast);
    checker.finish_views();
}

fn plain_type(ty: &syn::Type) -> &syn::Type {
    match ty {
        syn::Type::Paren(p) => plain_type(&p.elem),
        syn::Type::Group(g) => plain_type(&g.elem),
        _ => ty,
    }
}

fn path_of(expr: &Expr) -> Option<&syn::ExprPath> {
    match expr {
        Expr::Path(p) => Some(p),
        Expr::Paren(p) => path_of(&p.expr),
        Expr::Group(p) => path_of(&p.expr),
        _ => None,
    }
}

fn style_name(name: &str) -> bool {
    [
        "PADDING",
        "MARGIN",
        "RADIUS",
        "GAP",
        "TEXT_SIZE",
        "FONT_SIZE",
        "LINE_HEIGHT",
        "FOCUS_WIDTH",
        "HOVER_COLOR",
        "BACKGROUND",
        "COLOR",
        "INSET",
        "GUTTER",
        "BUTTON_HEIGHT",
        "ROW_HEIGHT",
        "CONTROL_HEIGHT",
        "CARD_WIDTH",
        "OPACITY",
        "SHADOW",
        "BORDER_WIDTH",
        "LETTER_SPACING",
        "TEXT_HEIGHT",
        "FONT_FAMILY",
        "FONT_WEIGHT",
        "TEXT_COLOR",
        "FONT_SCALE",
    ]
    .iter()
    .any(|suffix| name == *suffix || name.ends_with(&format!("_{suffix}")))
}

impl Checker<'_> {
    fn emit(&mut self, code: &str, member: &str, at: Span, reason: &str) {
        let scope = if self.scope.name.is_empty() {
            member
        } else {
            self.scope.name.as_str()
        };
        let start = at.start();
        self.report.errors.push(format!(
            "{}:{}:{} error[{code}] {scope} · {member} · {reason}",
            self.file,
            start.line,
            start.column + 1
        ));
    }

    fn function(&mut self, sig: &syn::Signature, body: &syn::Block) {
        let name = &sig.ident;
        let prefix = if self.nested > 0 { "nested::" } else { "" };
        let previous = std::mem::replace(
            &mut self.scope,
            Scope {
                name: format!("{prefix}{}{name}", self.impl_type),
                ..Scope::default()
            },
        );
        self.visit_signature(sig);
        for param in &sig.inputs {
            if let syn::FnArg::Typed(a) = param
                && let syn::Pat::Ident(p) = a.pat.as_ref()
                && p.mutability.is_none()
            {
                self.scope.locals.parameters.insert(id(&p.ident));
                if self.shared {
                    self.shared_parameter(&p.ident, &a.ty);
                }
            }
        }
        self.visit_block(body);

        self.finish_views();
        self.scope = previous;
    }

    fn declare<'i>(&mut self, items: impl Iterator<Item = &'i syn::Item>) {
        for item in items {
            self.origins.declare(item);
            let name = match item {
                syn::Item::Use(u) => {
                    self.imports.collect("", &u.tree);
                    continue;
                }
                syn::Item::Type(t) => {
                    if let syn::Type::Path(p) = plain_type(&t.ty) {
                        let target = self.imports.resolve(&p.path);
                        if self.shared {
                            self.shared_alias(parts(&target).1, t.ident.span());
                        } else {
                            self.consumer_alias(&target, t.ident.span());
                        }
                        self.imports.0.insert(id(&t.ident), target);
                    }
                    &t.ident
                }
                syn::Item::Mod(m) => &m.ident,
                syn::Item::Enum(t) => &t.ident,
                syn::Item::Struct(t) => &t.ident,
                syn::Item::Union(t) => &t.ident,
                syn::Item::Trait(t) => &t.ident,
                syn::Item::ExternCrate(t) => {
                    if let Some((_, alias)) = &t.rename {
                        alias
                    } else {
                        &t.ident
                    }
                }
                _ => continue,
            };
            if self.shared {
                self.shared_declaration(name, item);
                continue;
            }
            let key = id(name);
            if matches!(key.as_str(), "design" | "lesportal_ui" | "ScrollContainer")
                || (key == "main_style" && self.file != "crates/host/src/main.rs")
            {
                self.emit("UI010", &key, name.span(), "不能在业务包中遮蔽共享 UI 入口");
            }
        }
    }

    // Follow only the builder receiver (never a child argument). The actual
    // viewport must reach the matching argument of the shared constructor.
    fn view(&self, expr: &Expr) -> Option<View> {
        match expr {
            Expr::MethodCall(m) => self.view(&m.receiver),
            Expr::Paren(p) => self.view(&p.expr),
            Expr::Group(g) => self.view(&g.expr),
            Expr::Path(p) => self.scope.locals.views.get(&self.imports.expr(p)).copied(),
            Expr::Call(c) => {
                let p = path_of(&c.func)?;
                let full = self.imports.expr(p);
                let (owner, name) = parts(&full);
                (name == "uniform_list" && owner != "ScrollContainer").then(|| View {
                    origin: site(p.path.segments.last().unwrap().ident.span()),
                })
            }
            _ => None,
        }
    }

    fn finish_views(&mut self) {
        for (at, name) in std::mem::take(&mut self.scope.views) {
            if !self.scope.wrapped.contains(&site(at)) {
                self.emit("UI008", &name, at, SCROLL)
            }
        }
    }

    fn reference(&mut self, full: &str, at: Span) {
        let (owner, name) = parts(full);
        if full == "lesportal_ui::design::prepare_main_window"
            && (self.file, self.scope.name.as_str())
                != ("crates/host/src/main_style.rs", "MainTypography::prepare")
        {
            self.emit(
                "UI012",
                name,
                at,
                "主窗字号基准只在 RootPlugin::prepare 设置，页面和弹窗不得重复写入",
            );
        }
        self.drawing_reference(full, at);
        self.theme_reference(full, at);
        if self.shared {
            return self.shared_reference(full, at);
        }
        let rule = match owner {
            "Font" if matches!(name, "new" | "default" | "from") => Some(("UI005", TYPE)),
            _ if widget(owner).is_some() && self.widget_constructor(full) => {
                Some(("UI009", COMPOUND))
            }
            "Button" | "ButtonCustomVariant" | "DropdownButton" | "InputGroupButton" => {
                Some(("UI001", BUTTON))
            }
            "ButtonVariant" if name == "Custom" => Some(("UI001", BUTTON)),
            "ListItem" => Some(("UI002", ROW)),
            "Input"
                if !full.starts_with("lesportal_ui::Input::")
                    && matches!(name, "new" | "default" | "from") =>
            {
                Some(("UI009", "请用 design::input 或 lesportal_ui::Input"))
            }
            "Slider" | "Accordion" | "ButtonGroup" | "Kbd" | "Textarea" | "InputGroupInput"
            | "InputGroupTextarea" => Some(("UI009", COMPOUND)),
            "Scrollbar" | "UniformList" => Some(("UI008", SCROLL)),
            "Hsla" | "Rgba" | "Color"
                if matches!(
                    name,
                    "from"
                        | "from_str"
                        | "try_from"
                        | "new"
                        | "default"
                        | "from_u32"
                        | "from_rgba"
                        | "from_rgb"
                        | "from_hex"
                        | "hex"
                ) =>
            {
                Some(("UI006", COLOR))
            }
            "Style" | "StyleRefinement" | "TextStyle" | "TextStyleRefinement" | "BoxShadow" => {
                Some(("UI010", CONSTANT))
            }
            _ => None,
        };
        if let Some((code, why)) = rule {
            self.emit(code, &format!("{owner}::{name}"), at, why)
        }
        match name {
            "font" if !self.scope.locals.bindings.contains_key(full) => {
                self.emit("UI005", name, at, TYPE)
            }
            n if palette(n) && !self.scope.locals.bindings.contains_key(full) => {
                self.emit("UI006", name, at, COLOR)
            }
            "rgb"
            | "rgba"
            | "hsl"
            | "hsla"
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
            | "oklch"
            | "solid_background"
                if !self.scope.locals.bindings.contains_key(full) =>
            {
                self.emit("UI006", name, at, COLOR)
            }
            "box_shadow" => self.emit("UI010", name, at, CONSTANT),
            "FontWeight" => self.emit("UI005", name, at, TYPE),
            "uniform_list" if owner != "ScrollContainer" => {
                self.scope.views.push((at, name.to_owned()))
            }
            _ => {}
        }
    }

    // Check an entire uninterrupted builder chain, independent of call order.
    fn duplicate_layout(&self, e: &ExprMethodCall) -> bool {
        let (mut flex, mut column, mut center, mut wrap) = (false, false, false, false);
        let mut gap = String::new();
        let mut call = e;
        loop {
            match id(&call.method).as_str() {
                "flex" => flex = true,
                "flex_col" => column = true,
                "items_center" => center = true,
                "flex_wrap" => wrap = true,
                "gap" => {
                    if let Some(p) = call.args.first().and_then(path_of) {
                        gap = self.imports.expr(p);
                    }
                }
                "child" | "children" | "when" | "when_some" | "map" => return false,
                _ => {}
            }
            match call.receiver.as_ref() {
                Expr::MethodCall(m) => call = m,
                Expr::Call(c)
                    if path_of(&c.func)
                        .is_some_and(|p| parts(&self.imports.expr(p)).1 == "div") =>
                {
                    break;
                }
                _ => return false,
            }
        }
        if !values::shared(&gap) {
            return false;
        }
        let gap = parts(&gap).1;
        flex && (column && matches!(gap, "FIELD_GAP" | "COMPACT_INSET" | "GROUP_GAP")
            || !column && (center || wrap) && gap == "FIELD_GAP")
    }

    // UFCS has an explicit receiver. Both operands of Colorize::mix carry style.
    fn method_args(
        &mut self,
        method: &str,
        at: Span,
        args: &Punctuated<Expr, Token![,]>,
        offset: usize,
    ) {
        let arity = args.len().saturating_sub(offset);
        let mut arg = args.get(offset);
        if self.shared && matches!(method, "mix" | "mix_oklab") {
            self.shared_mix(at, arg);
            arg = args.get(offset + 1);
        }
        self.method(method, at, arg, arity);
    }

    fn method(&mut self, method: &str, at: Span, arg: Option<&Expr>, arity: usize) {
        self.drawing_method(method, at, arg, arity);
        if matches!(
            method,
            "apply_semantic_config"
                | "apply_semantic_config_str"
                | "apply_semantic_tokens"
                | "load_themes_from_str"
        ) {
            self.theme_error(method, at);
        }
        if self.shared {
            return self.shared_method(method, at, arg, arity);
        }
        if shared::ownership::style_override(method) || method == "set_background_appearance" {
            self.emit("UI010", method, at, CONSTANT);
            return;
        }
        let custom = arg.is_none_or(|a| !self.token(a));
        let fixed = matches!(
            method,
            "appearance"
                | "bg"
                | "bg_color"
                | "background"
                | "text_bg"
                | "text_decoration_color"
                | "text_color"
                | "border_color"
                | "color"
        ) && arg.is_none_or(|a| self.fixed_value(a));
        let mut issue = |code: &str, why: &str| self.emit(code, method, at, why);
        match method {
            "custom" if arity == 1 => issue("UI001", BUTTON),
            "shadow" | "bordered" | "focus_bordered" | "with_size" => issue("UI007", STATE),
            "appearance" if arity == 1 && fixed => issue("UI007", STATE),
            "paddings" | "margins" => issue("UI004", SPACING),
            "rounded_full" | "rounded_none" => {}
            "rounded" if custom => issue("UI003", "请复用共享组件或圆角令牌"),
            m if m.starts_with("rounded_") || m == "corner_radii" => {
                issue("UI003", "请复用共享圆角")
            }
            m if dimension(m) && custom => issue("UI004", SPACING),
            m if short_spacing(m) => issue("UI004", SPACING),
            "border"
            | "border_t"
            | "border_b"
            | "border_l"
            | "border_r"
            | "border_s"
            | "border_e"
            | "border_x"
            | "border_y"
            | "spread_radius"
            | "blur_radius"
            | "text_decoration_thickness"
                if custom =>
            {
                issue("UI010", CONSTANT)
            }
            "leading" | "letter_spacing" | "tracking" => issue("UI005", TYPE),
            "text_size" | "font_family" | "line_height" | "set_rem_size" | "font_weight"
                if arity > 0 =>
            {
                issue("UI005", TYPE)
            }
            "bold" | "italic" | "font_style" | "font_features" | "font" | "text_style"
            | "text_style_mut" | "text_xs" | "text_sm" | "text_base" | "text_lg" | "text_xl"
            | "text_2xl" | "text_3xl" | "text_4xl" | "text_5xl" | "text_6xl" | "text_7xl"
            | "text_8xl" | "text_9xl" => issue("UI005", TYPE),
            "alpha" | "lighten" | "darken" | "mix" | "mix_oklab" | "blend" | "grayscale"
            | "fade_out" | "saturation" | "hue" | "lightness" => issue("UI006", COLOR),
            "opacity" if arity == 1 => issue("UI006", COLOR),
            "bg"
            | "bg_color"
            | "background"
            | "text_bg"
            | "text_decoration_color"
            | "text_color"
            | "border_color"
            | "color"
                if arity == 1 && (fixed || arg.is_some_and(values::literal_color)) =>
            {
                issue("UI006", COLOR)
            }
            "focus_ring_style"
            | "base_style"
            | "hover_style"
            | "active_style"
            | "focus_style"
            | "interactivity"
            | "interactivity_mut"
            | "hover_listener_mode"
            | "with_variant"
            | "shadow_none"
            | "hover"
            | "group_hover"
            | "group_active"
            | "focus_visible"
            | "focus_ring"
            | "in_focus"
            | "group_focus"
            | "group_focus_visible"
            | "drag_over"
            | "group_drag_over" => issue("UI007", STATE),
            "active" if arity == 1 => issue("UI007", STATE),
            "focus" if arity == 1 => issue("UI007", STATE),
            m if is_scroll(m) || m == "track_scroll" => issue("UI008", SCROLL),
            "scrollbar_width"
            | "overflow_x_scrollbar"
            | "overflow_y_scrollbar"
            | "overflow_scrollbar"
            | "on_scroll_wheel"
            | "scrollbar"
            | "vertical_scrollbar"
            | "horizontal_scrollbar" => issue("UI008", SCROLL),
            "style" | "style_mut" | "styles" | "refine_style" | "with_style" | "content_style"
            | "border_widths" | "border_corners" | "border_edges" | "border_dashed"
            | "shadow_xs" | "shadow_2xs" | "popover_shadow" | "toast_shadow" | "raised_shadow"
            | "debug_red" | "debug_blue" | "debug_green" | "debug_yellow" | "debug_pink" => {
                issue("UI010", CONSTANT)
            }
            m if fixed_style(m) => issue("UI010", CONSTANT),
            _ => {}
        }
    }
}

fn style_trait(owner: &str) -> bool {
    matches!(
        owner,
        "Styled"
            | "StyledExt"
            | "LogicalStyledExt"
            | "InteractiveElement"
            | "StatefulInteractiveElement"
            | "ScrollableElement"
            | "ButtonVariants"
            | "Colorize"
            | "FocusableExt"
            | "Sizable"
    )
}

fn style_struct(name: &str) -> bool {
    matches!(
        name,
        "Style"
            | "HighlightStyle"
            | "UnderlineStyle"
            | "StrikethroughStyle"
            | "TextRun"
            | "StyleRefinement"
            | "TextStyle"
            | "TextStyleRefinement"
            | "ButtonCustomVariant"
            | "ButtonRounded"
            | "BoxShadow"
            | "ScrollbarStyles"
            | "ScrollbarThumbStyle"
            | "ScrollbarTrackStyle"
    )
}

fn parts(full: &str) -> (&str, &str) {
    let mut it = full.rsplit("::");
    let name = it.next().unwrap();
    (it.next().unwrap_or(""), name)
}

fn is_scroll(name: &str) -> bool {
    matches!(
        name,
        "overflow_scroll" | "overflow_x_scroll" | "overflow_y_scroll"
    )
}

impl<'ast> Visit<'ast> for Checker<'_> {
    fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
        self.dynamic_struct(item);
        visit::visit_item_struct(self, item);
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        self.dynamic_impl(item);
        let old = std::mem::take(&mut self.impl_type);
        if let syn::Type::Path(t) = item.self_ty.as_ref()
            && let Some(id) = t.path.segments.last()
        {
            self.impl_type = format!("{}::", id.ident);
        }
        self.drawing_impl(item);
        visit::visit_item_impl(self, item);
        self.impl_type = old;
    }
    fn visit_item_foreign_mod(&mut self, item: &'ast syn::ItemForeignMod) {
        self.drawing_foreign_mod(item);
        visit::visit_item_foreign_mod(self, item);
    }

    fn visit_trait_item_fn(&mut self, f: &'ast syn::TraitItemFn) {
        if let Some(body) = &f.default {
            self.nested += 1;
            self.function(&f.sig, body);
            self.nested -= 1;
        }
    }
    fn visit_trait_item_const(&mut self, item: &'ast syn::TraitItemConst) {
        if let Some((_, expr)) = &item.default {
            self.constant(&item.ident, expr);
        }
        visit::visit_trait_item_const(self, item);
    }

    fn visit_item_static(&mut self, item: &'ast syn::ItemStatic) {
        self.constant(&item.ident, &item.expr);
        visit::visit_item_static(self, item)
    }
    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        self.function(&f.sig, &f.block)
    }
    fn visit_impl_item_fn(&mut self, f: &'ast syn::ImplItemFn) {
        self.function(&f.sig, &f.block)
    }

    fn visit_item_mod(&mut self, m: &'ast syn::ItemMod) {
        let previous = self.imports.clone();
        let origins = self.origins.clone();
        let locals = std::mem::take(&mut self.scope.locals);
        if let Some((_, items)) = &m.content {
            self.declare(items.iter());
        }
        self.nested += 1;
        visit::visit_item_mod(self, m);
        self.nested -= 1;
        self.imports = previous;
        self.origins = origins;
        self.scope.locals = locals;
    }

    fn visit_block(&mut self, b: &'ast syn::Block) {
        let old = self.scope.locals.clone();
        let previous = self.imports.clone();
        let origins = self.origins.clone();
        self.declare(b.stmts.iter().filter_map(|s| {
            if let syn::Stmt::Item(item) = s {
                Some(item)
            } else {
                None
            }
        }));
        self.nested += 1;
        visit::visit_block(self, b);
        self.nested -= 1;
        self.imports = previous;
        self.origins = origins;
        self.scope.locals = old;
    }

    fn visit_expr_closure(&mut self, c: &'ast syn::ExprClosure) {
        let saved = self.scope.locals.clone();
        visit::visit_expr_closure(self, c);
        self.scope.locals = saved;
    }

    fn visit_expr_if(&mut self, e: &'ast syn::ExprIf) {
        // A binding introduced by an if-let chain is visible in the then
        // block, never in the else branch or in subsequent statements.
        let saved = self.scope.locals.clone();
        for attr in &e.attrs {
            self.visit_attribute(attr);
        }
        self.visit_expr(&e.cond);
        self.visit_block(&e.then_branch);
        self.scope.locals = saved;
        if let Some((_, other)) = &e.else_branch {
            self.visit_expr(other);
        }
    }

    fn visit_expr_while(&mut self, e: &'ast syn::ExprWhile) {
        let saved = self.scope.locals.clone();
        visit::visit_expr_while(self, e);
        self.scope.locals = saved;
    }

    fn visit_expr_for_loop(&mut self, e: &'ast syn::ExprForLoop) {
        let saved = self.scope.locals.clone();
        visit::visit_expr_for_loop(self, e);
        self.scope.locals = saved;
    }

    fn visit_arm(&mut self, arm: &'ast syn::Arm) {
        let saved = self.scope.locals.clone();
        visit::visit_arm(self, arm);
        self.scope.locals = saved;
    }

    fn visit_local(&mut self, l: &'ast syn::Local) {
        let pat = match &l.pat {
            syn::Pat::Type(t) => &*t.pat,
            p => p,
        };
        let ExprInfo {
            token,
            view,
            paint,
            fixed,
        } = l
            .init
            .as_ref()
            .map(|v| ExprInfo {
                token: if self.shared {
                    self.design_value(&v.expr)
                } else {
                    self.token(&v.expr)
                },
                view: self.view(&v.expr),
                paint: self.shared && self.paint(&v.expr),
                fixed: !self.shared && self.fixed_value(&v.expr),
            })
            .unwrap_or_default();
        // The initializer still sees the old binding in let x = wrap(x).
        if let Some(init) = &l.init {
            self.visit_local_init(init);
        }
        self.visit_pat(&l.pat);
        if paint {
            self.remember_paint(pat);
        }
        if let syn::Pat::Ident(p) = pat {
            let key = id(&p.ident);
            if self.shared
                && p.mutability.is_none()
                && l.init.as_ref().is_some_and(|v| self.scale_origin(&v.expr))
            {
                self.scope.locals.scales.insert(key.clone());
            }
            if token && p.mutability.is_none() {
                self.scope.locals.tokens.insert(key.clone());
            }
            if fixed {
                self.scope.fixed.insert(site(p.ident.span()));
            }
            if let Some(at) = view {
                self.scope.locals.views.insert(key, at);
            }
        }
    }
    fn visit_pat_ident(&mut self, p: &'ast syn::PatIdent) {
        // Includes destructuring, closure arguments and match bindings.
        self.scope.locals.parameters.remove(&id(&p.ident));
        self.scope.locals.paints.remove(&id(&p.ident));
        self.scope.locals.measures.remove(&id(&p.ident));
        self.scope
            .locals
            .bindings
            .insert(id(&p.ident), site(p.ident.span()));
        self.scope.locals.tokens.remove(&id(&p.ident));
        self.scope.locals.scales.remove(&id(&p.ident));
        self.scope.locals.views.remove(&id(&p.ident));
        visit::visit_pat_ident(self, p)
    }
    fn visit_trait_bound(&mut self, bound: &'ast syn::TraitBound) {
        if self.shared && token_module(self.file) {
            let full = self.imports.resolve(&bound.path);
            self.shared_type(parts(&full).1, bound.path.span());
        }
        visit::visit_trait_bound(self, bound);
    }

    fn visit_type_path(&mut self, p: &'ast syn::TypePath) {
        let full = self.imports.resolve(&p.path);
        if self.shared {
            self.shared_type(parts(&full).1, p.path.span());
        } else if style_struct(parts(&full).1) {
            self.emit("UI010", &full, p.path.span(), CONSTANT);
        }
        visit::visit_type_path(self, p);
    }

    fn visit_path_segment(&mut self, segment: &'ast syn::PathSegment) {
        if let syn::PathArguments::AngleBracketed(args) = &segment.arguments {
            self.check_globals(&segment.ident, args);
            self.dynamic_generics(&segment.ident, args);
        }
        visit::visit_path_segment(self, segment);
    }

    fn visit_expr_binary(&mut self, e: &'ast syn::ExprBinary) {
        use syn::BinOp::*;
        if matches!(
            e.op,
            AddAssign(_)
                | SubAssign(_)
                | MulAssign(_)
                | DivAssign(_)
                | RemAssign(_)
                | BitXorAssign(_)
                | BitAndAssign(_)
                | BitOrAssign(_)
                | ShlAssign(_)
                | ShrAssign(_)
        ) {
            self.write(&e.left, Some(&e.right));
        }
        visit::visit_expr_binary(self, e);
    }

    fn visit_expr_assign(&mut self, e: &'ast syn::ExprAssign) {
        self.write(&e.left, Some(&e.right));
        if let Some(p) = path_of(&e.left) {
            let key = self.imports.expr(p);
            if let Some(at) = self.view(&e.right) {
                self.scope.locals.views.insert(key, at);
            } else {
                self.scope.locals.views.remove(&key);
            }
        }
        visit::visit_expr_assign(self, e)
    }

    fn visit_expr_reference(&mut self, e: &'ast syn::ExprReference) {
        if e.mutability.is_some() {
            self.write(&e.expr, None);
        }
        visit::visit_expr_reference(self, e);
    }

    fn visit_expr_cast(&mut self, e: &'ast syn::ExprCast) {
        self.dynamic_cast(e);
        visit::visit_expr_cast(self, e);
    }

    fn visit_expr_raw_addr(&mut self, e: &'ast syn::ExprRawAddr) {
        self.write(&e.expr, None);
        visit::visit_expr_raw_addr(self, e);
    }

    fn visit_expr_struct(&mut self, e: &'ast syn::ExprStruct) {
        let full = self.imports.resolve(&e.path);
        let name = parts(&full).1;
        let at = e.path.span();
        if self.shared {
            self.shared_struct(name, at);
            return visit::visit_expr_struct(self, e);
        }
        match name {
            "Font" => self.emit("UI005", name, at, TYPE),
            "Rgba" | "Hsla" => self.emit("UI006", name, at, COLOR),
            n if style_struct(n) => self.emit("UI010", name, at, CONSTANT),
            n if widget(n).is_some() && self.widget_constructor(&format!("{full}::new")) => {
                self.emit("UI009", name, at, COMPOUND)
            }
            "Button" | "ButtonCustomVariant" | "ListItem" | "Kbd" | "Scrollbar" | "ButtonGroup" => {
                self.reference(&format!("{full}::new"), at)
            }
            _ => {}
        }
        visit::visit_expr_struct(self, e)
    }
    fn visit_item_const(&mut self, item: &'ast syn::ItemConst) {
        self.constant(&item.ident, &item.expr);
        visit::visit_item_const(self, item)
    }
    fn visit_impl_item_const(&mut self, item: &'ast syn::ImplItemConst) {
        self.constant(&item.ident, &item.expr);
        visit::visit_impl_item_const(self, item)
    }

    fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
        self.dynamic_call(c);
        if let Some(p) = path_of(&c.func) {
            let full = self.imports.expr(p);
            let (owner, method) = parts(&full);
            let at = p.path.segments.last().unwrap().ident.span();
            let qualified =
                p.qself.is_some() || owner.chars().next().is_some_and(char::is_uppercase);
            self.reference(&full, at);
            if self.shared {
                if !qualified || !style_trait(owner) {
                    self.shared_call(&full, at, c.args.first());
                }
            }
            if owner == "ScrollContainer" && method == "uniform_list" {
                if let Some(view) = c.args.first().and_then(|e| self.view(e)) {
                    self.scope.wrapped.insert(view.origin);
                }
            } else if !owner.is_empty()
                && qualified
                && !(self.shared
                    && matches!(
                        (owner, method),
                        ("E" | "Error", "custom") | ("WindowRegion", "rounded")
                    ))
            {
                self.method_args(method, at, &c.args, 1);
            }
            // Visit generic arguments without treating the callee as a second,
            // detached function pointer without arguments.
            visit::visit_expr_path(self, p);
            for arg in &c.args {
                self.visit_expr(arg);
            }
        } else {
            visit::visit_expr_call(self, c);
        }
    }

    fn visit_use_rename(&mut self, r: &'ast syn::UseRename) {
        // Renaming a native constructor in one file can hide its identity in
        // every module that glob-imports its parent.
        let original = id(&r.ident);
        let alias = id(&r.rename);
        if alias != original
            && matches!(
                alias.as_str(),
                "design" | "lesportal_ui" | "main_style" | "ScrollContainer"
            )
        {
            let code = if self.shared { "UI012" } else { "UI010" };
            self.emit(code, &alias, r.rename.span(), "不能用别名遮蔽共享 UI 入口");
        }
        if self.shared {
            self.shared_alias(&original, r.ident.span());
            self.shared_rename(&original, &r.rename);
            return;
        }
        let full = self.imports.0.get(&alias).cloned().unwrap_or(original);
        self.consumer_alias(&full, r.ident.span());
        visit::visit_use_rename(self, r)
    }

    fn visit_expr_path(&mut self, e: &'ast syn::ExprPath) {
        let full = self.imports.expr(e);
        let at = e.path.segments.last().unwrap().ident.span();
        self.reference(&full, at);
        let (owner, name) = parts(&full);
        if self.shared
            && !(e.path.segments.len() == 1
                && self
                    .scope
                    .locals
                    .bindings
                    .contains_key(&id(&e.path.segments[0].ident)))
        {
            self.shared_call(&full, at, None);
        }
        if style_trait(owner)
            || ((e.qself.is_some() || owner.chars().next().is_some_and(char::is_uppercase))
                && !matches!((owner, name), ("Error", "custom") | ("ColorToken", "color")))
        {
            self.method(name, at, None, 1);
        }
        visit::visit_expr_path(self, e);
    }

    fn visit_expr_method_call(&mut self, c: &'ast ExprMethodCall) {
        let name = id(&c.method);
        if matches!(name.as_str(), "xsmall" | "small" | "large")
            && let Expr::Call(init) = c.receiver.as_ref()
            && let Some(p) = path_of(&init.func)
            && let full = self.imports.expr(p)
            && (full.starts_with("gpui_kit::") || full.starts_with("gpui_component::"))
            && parts(&full) == ("Icon", "new")
        {
            self.emit(
                "UI012",
                &name,
                c.method.span(),
                "图标尺寸会随 rem 改变，请用 design::sized_icon 和图标尺寸令牌",
            );
        }
        if let Some(args) = &c.turbofish {
            self.check_globals(&c.method, args);
            self.dynamic_generics(&c.method, args);
        }
        if matches!(
            name.as_str(),
            "replace"
                | "take"
                | "insert"
                | "get_or_insert"
                | "get_or_insert_with"
                | "get_or_insert_default"
                | "as_mut"
                | "as_mut_ptr"
        ) && matches!(&*c.receiver, Expr::Field(_) | Expr::Index(_))
        {
            self.write(&c.receiver, None);
        }
        if matches!(
            name.as_str(),
            "gap" | "flex" | "flex_col" | "items_center" | "flex_wrap"
        ) && self.duplicate_layout(c)
        {
            self.emit("UI009", &name, c.method.span(), COMPOUND);
        }
        self.method_args(&name, c.method.span(), &c.args, 0);
        visit::visit_expr_method_call(self, c);
    }

    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        if self.shared && m.path.is_ident("macro_rules") {
            self.emit(
                "UI012",
                "macro_rules!",
                m.path.span(),
                "共享组件使用可检查的 Rust 函数，避免在宏展开后拼装控件",
            );
            return;
        }
        self.macro_tokens(m.tokens.clone());
    }
}

#[derive(Default)]
struct ExprInfo {
    token: bool,
    view: Option<View>,
    paint: bool,
    fixed: bool,
}
