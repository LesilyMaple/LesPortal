extern crate rustc_ast;
use crate::ownership;
#[path = "roles.rs"]
mod roles;
use roles::Role;
#[path = "drawing.rs"]
mod drawing;
#[path = "layout.rs"]
mod layout;
#[path = "placement.rs"]
mod placement;
use rustc_hir::{
    self as hir, Expr, ExprKind,
    def::{DefKind, Res},
    def_id::DefId,
    intravisit::{self, Visitor},
};
use rustc_middle::ty::{self, TyCtxt, TypeckResults};
use rustc_span::Span;

fn kit(name: &str) -> bool {
    matches!(
        name,
        "gpui"
            | "gpui_fast"
            | "gpui_kit"
            | "gpui_kit_assets"
            | "gpui_component"
            | "gpui_base"
            | "gpui_pre"
    )
}

// Resolve an impl through its self type. Re-exports, type aliases and method
// notation do not affect the identities returned by type checking.
fn owner(tcx: TyCtxt<'_>, id: DefId) -> String {
    if let Some(imp) = tcx.impl_of_assoc(id) {
        let ty = tcx.type_of(imp).instantiate_identity().skip_normalization();
        if let ty::Adt(adt, _) = ty.peel_refs().kind() {
            return tcx.item_name(adt.did()).to_string();
        }
    }
    tcx.opt_item_name(tcx.parent(id))
        .map(|v| v.to_string())
        .unwrap_or_default()
}

pub fn audit(tcx: TyCtxt<'_>) {
    let package = std::env::var("CARGO_PKG_NAME").unwrap_or_default();
    let source_root =
        std::env::var_os("CARGO_MANIFEST_DIR").map(|p| std::path::PathBuf::from(p).join("src"));
    let shared = package == "lesportal-ui"
        && tcx.crate_name(rustc_hir::def_id::LOCAL_CRATE).as_str() == "lesportal_ui";
    let lists = std::cell::RefCell::new(Lists::default());
    let layout = layout::Layout::default();
    // Native APIs are provided by the audited bindings. This also catches
    // macro-generated declarations, renamed symbols and ordinal imports.
    for id in tcx.hir_crate_items(()).foreign_items() {
        let item = tcx.hir_foreign_item(id);
        if package == "lesportal-ui-lint"
            && !item.span.from_expansion()
            && matches!(item.kind, hir::ForeignItemKind::Fn(..))
            && drawing::trust_binding(item.ident.name.as_str())
            && let Some(root) = source_root.as_ref().and_then(|p| p.parent())
            && let Ok(path) = std::path::absolute(
                tcx.sess
                    .source_map()
                    .span_to_filename(item.span)
                    .prefer_local_unconditionally()
                    .to_string(),
            )
            && path == root.join("driver/trust.rs")
        {
            let attrs = tcx.codegen_fn_attrs(id.owner_id.def_id);
            if attrs.symbol_name.is_none() && attrs.link_ordinal.is_none() {
                continue;
            }
        }
        tcx.dcx().span_err(
            item.span.source_callsite(),
            "[UI016] 请使用已登记的原生绑定，不能自行声明外部符号",
        );
    }
    for body in tcx.hir_body_owners() {
        let root = tcx.typeck_root_def_id_local(body);
        if !tcx.has_typeck_results(root) {
            continue;
        }
        let id = root.to_def_id();
        let path = tcx
            .sess
            .source_map()
            .span_to_filename(tcx.def_span(id).source_callsite())
            .prefer_local_unconditionally()
            .to_string()
            .replace('\\', "/");
        // A suffix alone would also match another package or an unrelated
        // nested src/ directory selected through #[path].
        let absolute = std::path::absolute(&path).ok();
        let local = absolute
            .as_ref()
            .zip(source_root.as_ref())
            .and_then(|(path, root)| path.strip_prefix(root).ok())
            .map(|path| path.to_string_lossy().replace('\\', "/"));
        let file = local.as_deref().unwrap_or("");
        let mut scope = tcx
            .opt_item_name(id)
            .map(|s| s.to_string())
            .unwrap_or_default();
        if tcx.impl_of_assoc(id).is_some() {
            scope = format!("{}::{scope}", owner(tcx, id));
        }
        // Nested items and generated helper definitions must not inherit
        // the privileges of an enclosing constructor with the same name.
        if tcx.def_span(id).from_expansion()
            || matches!(
                tcx.def_kind(tcx.parent(id)),
                DefKind::Fn | DefKind::AssocFn | DefKind::Closure
            )
        {
            scope.clear();
        }
        // Apply the same module check to the native Host and plugin
        // adapters as to the shared components.
        let module = tcx.parent_module_from_def_id(root).to_def_id();
        let path = tcx.def_path_str(module);
        let module_name = if module.is_crate_root() {
            if shared { "lib" } else { "main" }
        } else {
            path.strip_prefix(tcx.crate_name(module.krate).as_str())
                .and_then(|name| name.strip_prefix("::"))
                .unwrap_or(&path)
        };
        let source = file.strip_suffix(".rs").unwrap_or("").replace('/', "::");
        if source != module_name || file.is_empty() {
            scope.clear();
        }
        let tokens = shared
            && !tcx.def_span(id).from_expansion()
            && matches!(
                source.as_str(),
                "design::tokens"
                    | "design::icon_tokens"
                    | "design::media_tokens"
                    | "design::control_tokens"
                    | "design::window_tokens"
            )
            && module_name.split("::").take(2).eq(source.split("::"));
        if let Some(imp) = tcx.impl_of_assoc(id)
            && let Some(tr) = tcx.impl_opt_trait_ref(imp)
            && let trait_id = tr.skip_binder().def_id
            && kit(tcx.crate_name(trait_id.krate).as_str())
            && matches!(
                tcx.item_name(trait_id).as_str(),
                "Element"
                    | "IconNamed"
                    | "AssetSource"
                    | "ImageCache"
                    | "ImageCacheProvider"
                    | "Plot"
            )
            && drawing::forbidden(
                &package,
                (file, &scope),
                &owner(tcx, id),
                &format!("impl {}", tcx.item_name(trait_id)),
                true,
            )
        {
            tcx.dcx().span_err(
                tcx.def_span(id).source_callsite(),
                "[UI016] 自绘与资源加载必须通过共享入口",
            );
        }
        let mut check = Check {
            package: &package,
            layout: &layout,
            body: body.to_def_id(),
            lists: &lists,
            tcx,
            types: tcx.typeck(root),
            shared,
            tokens,
            entry: (file, &scope),
        };
        check.visit_body(tcx.hir_body_owned_by(body));
    }
    layout.finish(tcx, &package, shared);
    let lists = lists.into_inner();
    for (id, span) in lists.raw {
        if !lists.wrapped.contains(&id) {
            tcx.dcx().span_err(
                span.source_callsite(),
                "[UI008] 请将虚拟列表传给 ScrollContainer::uniform_list",
            );
        }
    }
}

#[derive(Default)]
struct Lists {
    raw: Vec<(hir::HirId, Span)>,
    wrapped: std::collections::HashSet<hir::HirId>,
}

struct Check<'tcx, 'a> {
    package: &'a str,
    layout: &'a layout::Layout,
    body: DefId,
    lists: &'a std::cell::RefCell<Lists>,
    tcx: TyCtxt<'tcx>,
    types: &'tcx TypeckResults<'tcx>,
    shared: bool,
    tokens: bool,
    entry: (&'a str, &'a str),
}

impl<'tcx> Check<'tcx, '_> {
    // Follow the builder receiver only, never a nested child or callback.
    fn list_origin(&self, mut e: &'tcx Expr<'tcx>) -> Option<hir::HirId> {
        for _ in 0..128 {
            e = match e.kind {
                ExprKind::MethodCall(_, receiver, _, _) => receiver,
                ExprKind::Call(callee, _) => return Some(callee.hir_id),
                ExprKind::Path(ref path) => {
                    let Res::Local(binding) = self.types.qpath_res(path, e.hir_id) else {
                        return None;
                    };
                    let (_, hir::Node::LetStmt(decl)) = self.tcx.hir_parent_iter(binding).next()?
                    else {
                        return None;
                    };
                    decl.init?
                }
                ExprKind::Block(b, _) => b.expr?,
                _ => return None,
            };
        }
        None
    }

    fn error(&self, span: Span, code: &str, item: &str) {
        self.tcx.dcx().span_err(
            span.source_callsite(),
            format!(
                "[{code}] {} · {item} · 请使用共享组件入口和对应设计令牌",
                self.entry.1
            ),
        );
    }

    fn theme_owner(&self) -> bool {
        self.shared
            && matches!(
                self.entry,
                (
                    "lib.rs",
                    "Appearance::apply_resolved" | "when_appearance_ready"
                )
            )
    }

    fn protected(&self, t: ty::Ty<'tcx>) -> bool {
        matches!(t.peel_refs().kind(), ty::Adt(def, _)
            if kit(self.tcx.crate_name(def.did().krate).as_str())
            && matches!(self.tcx.item_name(def.did()).as_str(),
                "Style" | "StyleRefinement" | "TextStyle" | "TextStyleRefinement"
                | "HighlightStyle" | "UnderlineStyle" | "StrikethroughStyle" | "TextRun"
                | "Font" | "FontWeight" | "Rgba" | "Hsla" | "Theme" | "ThemeColors"
                | "ThemeRegistry" | "ThemeConfig" | "ThemeSet" | "BoxShadow"
                | "ScrollbarStyles" | "ScrollbarThumbStyle" | "ScrollbarTrackStyle"
                | "ButtonCustomVariant"))
    }

    // A type alias or a local &mut binding cannot turn a raw style/color
    // field into a design-system setter. Walk the entire place being written.
    fn write(&self, mut lhs: &'tcx Expr<'tcx>) {
        loop {
            let (base, field) = match lhs.kind {
                ExprKind::Field(base, field) => (base, field),
                ExprKind::Index(base, ..)
                | ExprKind::Unary(hir::UnOp::Deref, base)
                | ExprKind::DropTemps(base) => {
                    if self.protected(self.types.expr_ty(lhs)) {
                        self.error(lhs.span, "UI012", "style");
                        break;
                    }
                    lhs = base;
                    continue;
                }
                _ => break,
            };
            if let ty::Adt(def, _) = self.types.expr_ty_adjusted(base).peel_refs().kind()
                && kit(self.tcx.crate_name(def.did().krate).as_str())
            {
                let ty = self.tcx.item_name(def.did());
                let key = field.name.as_str();
                let allowed = self.theme_owner()
                    && matches!(
                        key,
                        "a" | "light_theme" | "dark_theme" | "background" | "colors"
                    )
                    || self.shared
                        && matches!(
                            (self.entry, key),
                            (("design/media.rs", "overlay_root"), "background")
                                | (
                                    ("scroll/container.rs", "ScrollContainer::uniform_list"),
                                    "restrict_scroll_to_axis"
                                )
                        );
                if !allowed && self.protected(self.types.expr_ty_adjusted(base)) {
                    self.error(field.span, "UI012", &format!("{ty}.{key}"));
                    break;
                }
            }
            lhs = base;
        }
    }

    fn resolved(
        &self,
        id: DefId,
        hir_id: hir::HirId,
        span: Span,
        args: Option<&'tcx [Expr<'tcx>]>,
        method: bool,
    ) {
        let tcx = self.tcx;
        let krate = tcx.crate_name(id.krate);
        let id = if matches!(tcx.def_kind(id), DefKind::Ctor(..)) {
            if !kit(krate.as_str()) {
                return;
            }
            tcx.parent(id)
        } else {
            id
        };
        let Some(sym) = tcx.opt_item_name(id) else {
            return;
        };
        let name = sym.as_str();
        let from_kit = kit(krate.as_str());
        let owner = if from_kit || krate.as_str() == "lesportal_ui" {
            owner(tcx, id)
        } else {
            String::new()
        };
        let site = if args.is_some() { self.entry } else { ("", "") };
        self.layout_call(id, hir_id, span, name, &owner, args);
        if drawing::forbidden(self.package, site, &owner, name, from_kit) {
            self.error(span, "UI016", &tcx.def_path_str(id));
        }
        if !from_kit {
            return;
        }
        if name == "with_assets"
            && !args.is_some_and(|args| {
                let [provider] = args else { return false };
                let ty::Adt(def, _) = self.types.expr_ty(provider).kind() else {
                    return false;
                };
                matches!(
                    (
                        tcx.crate_name(def.did().krate).as_str(),
                        tcx.item_name(def.did()).as_str()
                    ),
                    ("gpui_kit_assets", "Assets")
                ) || def.did().is_local()
                    && self.package == "lesportal-screenshot"
                    && tcx.item_name(def.did()).as_str() == "ScreenshotAssets"
                    && tcx
                        .opt_item_name(tcx.parent(def.did()))
                        .is_some_and(|n| n.as_str() == "toolbar_icons")
                    && tcx
                        .opt_parent(tcx.parent(def.did()))
                        .is_some_and(|m| m.is_crate_root())
            })
        {
            self.error(span, "UI016", &tcx.def_path_str(id));
        }
        if owner == "theme" && name == "init"
            || matches!(name, "global_mut" | "default_global" | "set_global" | "update_global" | "remove_global" | "try_global_mut")
            && !self.theme_owner()
            && self.types.node_args(hir_id).types().any(|ty| matches!(ty.peel_refs().kind(),
                ty::Adt(def,_) if kit(tcx.crate_name(def.did().krate).as_str()) &&
                matches!(tcx.item_name(def.did()).as_str(), "Theme" | "ThemeRegistry" | "ThemeConfig" | "ThemeSet")))
        {
            self.error(span, "UI012", &tcx.def_path_str(id));
        }
        let arity = args.map_or(1, |a| a.len());
        if matches!(
            owner.as_str(),
            "Theme" | "ThemeRegistry" | "ThemeSet" | "ThemeConfig"
        ) && matches!(
            name,
            "update"
                | "change"
                | "global_mut"
                | "init"
                | "new"
                | "default"
                | "register"
                | "sync_base"
                | "sync_system_appearance"
                | "sync_scrollbar_appearance"
                | "set_scrollbar_mode"
                | "watch_dir"
                | "load"
                | "set"
        ) && !self.theme_owner()
        {
            self.error(span, "UI012", &tcx.def_path_str(id));
        }
        if !method
            && let Some(entry) = ownership::widget(&owner)
            && (!self.shared || self.entry != ("design/widgets.rs", entry))
        {
            self.error(span, "UI012", &tcx.def_path_str(id));
        }
        if !method && ownership::component(&owner) {
            let allowed = if self.shared {
                ownership::constructor(self.entry, &owner, name, false, self.tokens)
            } else {
                false
            };
            if !allowed {
                self.error(span, "UI012", &tcx.def_path_str(id));
            }
        }
        if !ownership::method(if self.shared { site } else { ("", "") }, name, arity)
            && !(!self.shared && matches!(name, "on_hover" | "on_scroll"))
        {
            self.error(span, "UI012", &tcx.def_path_str(id));
        }
        if self.tokens {
            if matches!(
                name,
                "div"
                    | "h_flex"
                    | "v_flex"
                    | "canvas"
                    | "child"
                    | "children"
                    | "bg"
                    | "text_color"
                    | "text_size"
                    | "rounded"
            ) || method && ownership::dimension(name)
            {
                self.error(span, "UI012", &tcx.def_path_str(id));
            }
            return;
        }
        self.check_color(id, span, args);
        let arg = args.and_then(|a| a.first());
        let code = if self.shared { "UI011" } else { "UI010" };
        if !method && ownership::palette(name)
            || ownership::fixed_style(name)
            || self.shared && ownership::fixed_shortcut(name)
            || name == "font"
                && (!self.shared
                    || !matches!(
                        self.entry,
                        ("design/typography.rs", "window_text_run")
                            | ("design/media.rs", "recording_font")
                    ))
            || name == "set_rem_size"
                && (!self.shared || self.entry != ("design/typography.rs", "prepare_main_window"))
            || matches!(
                name,
                "blend"
                    | "bold"
                    | "italic"
                    | "font_style"
                    | "font_features"
                    | "letter_spacing"
                    | "leading"
                    | "tracking"
                    | "grayscale"
                    | "invert"
                    | "invert_l"
            )
        {
            self.error(span, code, &tcx.def_path_str(id));
        }
        if let Some(role) = Role::setter(name, method)
            && arity > 0
        {
            if !self.shared
                && matches!(
                    role,
                    Role::Weight | Role::Family | Role::Text | Role::Opacity
                )
            {
                self.error(span, code, &tcx.def_path_str(id));
                return;
            }
            let metric = if matches!(name, "mix" | "mix_oklab") {
                args.and_then(|v| v.get(1))
            } else {
                arg
            };
            let endpoint = self.shared
                && matches!(
                    (self.entry, name),
                    (("lib.rs", "window_surface"), "alpha")
                        | (("icons/style.rs", "IconView::editable"), "opacity")
                )
                && metric.is_some_and(|v| self.endpoint(v));
            if !endpoint && !metric.is_some_and(|v| self.metric(v, role, 0)) {
                self.error(span, code, &tcx.def_path_str(id));
            }
        }
        if matches!(
            name,
            "bg" | "background"
                | "text_color"
                | "border_color"
                | "text_bg"
                | "text_decoration_color"
                | "bg_color"
                | "foreground"
                | "color"
        ) && arity == 1
            && arg.is_none_or(|v| self.literal(v, 0))
        {
            self.error(span, code, &tcx.def_path_str(id));
        }
        if !method
            && matches!(
                name,
                "rgb"
                    | "rgba"
                    | "hsla"
                    | "hsl"
                    | "black"
                    | "white"
                    | "transparent_black"
                    | "transparent_white"
                    | "opaque_grey"
                    | "linear_gradient"
                    | "linear_color_stop"
                    | "parse_hex"
                    | "solid_background"
                    | "oklch"
                    | "checkerboard"
                    | "pattern_slash"
                    | "try_parse_color"
                    | "try_parse_background"
                    | "from_hex"
                    | "from_rgba"
                    | "from_rgb"
                    | "oklab_to_rgb"
            )
        {
            let content = matches!(
                self.entry,
                (
                    "design/media.rs",
                    "pinned_border"
                        | "selection_mask"
                        | "selection_border"
                        | "resize_handle"
                        | "recognition_mask"
                        | "scroll_capture_border"
                        | "recording_color"
                        | "swatch"
                        | "color_sample"
                        | "annotation_input"
                ) | ("icons/style.rs", "IconView::sized")
                    | (
                        "icons/picker/colors.rs",
                        "ColorPanel::new" | "ColorPanel::refresh" | "IconPicker::custom_fields"
                    )
            );
            if !self.shared
                || !content
                || !matches!(name, "rgb" | "rgba")
                || arg.is_none_or(|a| self.literal(a, 0))
            {
                self.error(span, "UI011", &tcx.def_path_str(id));
            }
        }
        // Consumers retain arbitrary content geometry. Component metrics in
        // the UI library and all generated style setters must use tokens.
        if !method
            && matches!(name, "px" | "rems" | "Pixels" | "Rems" | "FontWeight")
            && self.shared
            && !matches!(
                self.entry,
                ("input/frame.rs", "Frame::span")
                    | ("scroll.rs", "Target::write")
                    | (
                        "icons/style.rs",
                        "IconView::plugin_tile" | "IconView::styled"
                    )
            )
            && !arg.is_some_and(|a| self.zero(a))
        {
            self.error(span, "UI011", &tcx.def_path_str(id));
        }
    }

    fn zero(&self, e: &Expr<'_>) -> bool {
        matches!(e.kind,ExprKind::Lit(l) if matches!(l.node, rustc_ast::LitKind::Float(v,_) if v.as_str().parse::<f64>()==Ok(0.)))
    }
    fn endpoint(&self, e: &Expr<'_>) -> bool {
        self.zero(e)
            || matches!(e.kind,ExprKind::Lit(l) if matches!(l.node,rustc_ast::LitKind::Float(v,_) if v.as_str().parse::<f64>()==Ok(1.)))
    }
    // Follow local helper functions and constants by their resolved identity,
    // even if imported under an alias from a different module.
    fn returned(&self, id: DefId, depth: u8) -> bool {
        let Some(local) = id.as_local() else {
            return false;
        };
        let Some(body) = self.tcx.hir_maybe_body_owned_by(local) else {
            return false;
        };
        let root = self.tcx.typeck_root_def_id_local(local);
        if !self.tcx.has_typeck_results(root) {
            return false;
        }
        if self.token_definition(id) {
            return false;
        }
        Self {
            types: self.tcx.typeck(root),
            ..*self
        }
        .literal(body.value, depth + 1)
    }

    fn literal(&self, e: &'tcx Expr<'tcx>, depth: u8) -> bool {
        if depth > 16 {
            return false;
        }
        match e.kind {
            ExprKind::Lit(_) => true,
            ExprKind::If(_, a, b) => {
                self.literal(a, depth + 1) || b.is_some_and(|v| self.literal(v, depth + 1))
            }
            ExprKind::Match(_, arms, _) => arms.iter().any(|a| self.literal(a.body, depth + 1)),
            ExprKind::Ret(Some(v)) => self.literal(v, depth + 1),
            ExprKind::MethodCall(seg, receiver, _, _) => {
                if matches!(
                    seg.ident.name.as_str(),
                    "into" | "to_owned" | "clone" | "round" | "floor" | "ceil"
                ) {
                    return self.literal(receiver, depth + 1);
                }
                self.types
                    .type_dependent_def_id(e.hir_id)
                    .is_some_and(|id| self.returned(id, depth))
            }
            ExprKind::Call(callee, args) => {
                if let ExprKind::Path(ref path) = callee.kind
                    && let Res::Def(_, id) = self.types.qpath_res(path, callee.hir_id)
                {
                    if self.tcx.opt_item_name(id).is_some_and(|n| {
                        matches!(
                            n.as_str(),
                            "from" | "into" | "px" | "rems" | "Pixels" | "Rems"
                        )
                    }) {
                        return args
                            .first()
                            .is_some_and(|v| !self.zero(v) && self.literal(v, depth + 1));
                    }
                    return self.returned(id, depth);
                }
                false
            }
            ExprKind::Cast(v, _)
            | ExprKind::Unary(_, v)
            | ExprKind::AddrOf(_, _, v)
            | ExprKind::DropTemps(v) => self.literal(v, depth + 1),
            ExprKind::Binary(_, a, b) => self.literal(a, depth + 1) && self.literal(b, depth + 1),
            ExprKind::Block(b, _) => b.expr.is_some_and(|v| self.literal(v, depth + 1)),
            ExprKind::Path(ref path) => match self.types.qpath_res(path, e.hir_id) {
                Res::Def(
                    DefKind::Const { .. } | DefKind::AssocConst { .. } | DefKind::Static { .. },
                    id,
                ) => self.returned(id, depth),
                Res::Local(binding) => {
                    if let Some((_, hir::Node::LetStmt(decl))) =
                        self.tcx.hir_parent_iter(binding).next()
                    {
                        return decl.init.is_some_and(|v| self.literal(v, depth + 1));
                    }
                    false
                }
                _ => false,
            },
            _ => false,
        }
    }
}

impl<'tcx> Visitor<'tcx> for Check<'tcx, '_> {
    fn visit_pat(&mut self, pat: &'tcx hir::Pat<'tcx>) {
        // A ref mut binding in a destructuring pattern is another way to
        // acquire a field without a Field expression or an explicit borrow.
        if matches!(
            pat.kind,
            hir::PatKind::Struct(..) | hir::PatKind::TupleStruct(..)
        ) && self.protected(self.types.pat_ty(pat))
        {
            self.error(pat.span, "UI012", "style pattern");
        }
        intravisit::walk_pat(self, pat);
    }

    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        self.check_placement(expr);
        self.check_dynamic(expr);
        // A method taking &mut self inserts a borrow after type checking.
        // Checking only explicit &mut misses replace(), take() and local
        // extension traits that mutate a field in place.
        if matches!(expr.kind, ExprKind::Field(..) | ExprKind::Index(..))
            && self.types.expr_adjustments(expr).iter().any(|adj| {
                matches!(
                    adj.target.kind(),
                    ty::Ref(_, _, hir::Mutability::Mut) | ty::RawPtr(_, hir::Mutability::Mut)
                )
            })
        {
            self.write(expr);
        }
        // Default::default and Into::into often resolve to core, so also
        // inspect the concrete inferred result, including struct expressions.
        if matches!(
            expr.kind,
            ExprKind::Struct(..) | ExprKind::Call(..) | ExprKind::MethodCall(..)
        ) && let ty::Adt(def, _) = self.types.expr_ty(expr).kind()
            && kit(self.tcx.crate_name(def.did().krate).as_str())
        {
            let sym = self.tcx.item_name(def.did());
            let name = sym.as_str();
            let direct = matches!(expr.kind, ExprKind::Struct(..));
            // Kit requires an unstyled run for gaps in read-only source. Allow
            // only core defaults, never literal styles or custom constructors.
            let neutral_source_style = self.shared
                && self.entry == ("design/controls.rs", "SourceSyntax::styles")
                && match expr.kind {
                    ExprKind::Call(callee, [])
                        if let ExprKind::Path(ref p) = callee.kind
                            && let Res::Def(_, id) = self.types.qpath_res(p, callee.hir_id) =>
                    {
                        self.tcx.crate_name(id.krate).as_str() == "core"
                            && self
                                .tcx
                                .opt_item_name(id)
                                .is_some_and(|n| n.as_str() == "default")
                    }
                    ExprKind::MethodCall(_, _, [], _) => self
                        .types
                        .type_dependent_def_id(expr.hir_id)
                        .is_some_and(|id| {
                            self.tcx.crate_name(id.krate).as_str() == "core"
                                && self.tcx.item_name(id).as_str() == "unwrap_or_default"
                        }),
                    _ => false,
                };
            if matches!(name, "UnderlineStyle" | "StrikethroughStyle")
                || name == "HighlightStyle" && !neutral_source_style
                || name == "TextRun"
                    && !(self.shared && self.entry == ("design/typography.rs", "window_text_run"))
                || matches!(
                    name,
                    "Theme" | "ThemeColors" | "ThemeSet" | "ThemeRegistry" | "ThemeConfig"
                ) && !self.theme_owner()
            {
                self.error(expr.span, "UI012", name);
            }
            let conversion = match expr.kind {
                ExprKind::Call(callee, args)
                    if let ExprKind::Path(ref p) = callee.kind
                        && let Res::Def(_, id) = self.types.qpath_res(p, callee.hir_id)
                        && self.tcx.opt_item_name(id).is_some_and(|n| {
                            matches!(
                                n.as_str(),
                                "from"
                                    | "from_str"
                                    | "from_rgb"
                                    | "from_rgba"
                                    | "from_hex"
                                    | "default"
                                    | "into"
                                    | "zeroed"
                                    | "transmute"
                                    | "transmute_copy"
                                    | "new_unchecked"
                            )
                        }) =>
                {
                    Some(args.first())
                }
                ExprKind::MethodCall(seg, recv, _, _) if seg.ident.name.as_str() == "into" => {
                    Some(Some(recv))
                }
                _ => None,
            };
            if let Some(input) = conversion {
                if (ownership::component(name) || ownership::widget(name).is_some())
                    && !(self.tokens && name == "ButtonRounded")
                {
                    self.error(expr.span, "UI012", name);
                }
                if matches!(name, "Rgba" | "Hsla" | "FontWeight") && !self.tokens {
                    let paint=input.is_some_and(|arg| matches!(self.types.expr_ty(arg).peel_refs().kind(),
                        ty::Adt(source,_) if kit(self.tcx.crate_name(source.did().krate).as_str()) && matches!(self.tcx.item_name(source.did()).as_str(),"Rgba"|"Hsla")
                        || self.token_definition(source.did()) && self.tcx.item_name(source.did()).as_str()=="ColorToken"));
                    if !paint {
                        self.error(expr.span, "UI011", name)
                    }
                }
            }
            let state_closure = self.shared
                && matches!(expr.kind, ExprKind::MethodCall(..))
                && [
                    "hover",
                    "active",
                    "focus_visible",
                    "group_hover",
                    "group_active",
                ]
                .iter()
                .any(|method| ownership::method(self.entry, method, 1));
            if direct && (ownership::component(name) || ownership::widget(name).is_some())
                || !state_closure
                    && matches!(
                        name,
                        "Style" | "StyleRefinement" | "TextStyle" | "TextStyleRefinement"
                    )
            {
                self.error(expr.span, "UI012", name);
            }
            if direct
                && !self.tokens
                && (matches!(name, "Hsla" | "Font" | "FontWeight" | "Pixels" | "Rems")
                    || name == "Rgba"
                        && !(self.shared
                            && matches!(
                                self.entry,
                                ("input/frame.rs", "blend_coverage")
                                    | ("material.rs", "over")
                                    | ("material/scene.rs", "edge_tint")
                            )))
            {
                self.error(expr.span, "UI011", name)
            }
        }
        match expr.kind {
            ExprKind::Assign(lhs, rhs, _)
                if self.shared
                    && self.entry == ("design/media.rs", "recording_font")
                    && matches!(lhs.kind,ExprKind::Field(_,field) if field.name.as_str()=="weight") =>
            {
                if !self.metric(rhs, Role::Weight, 0) {
                    self.error(rhs.span, "UI011", "Font.weight");
                }
            }
            ExprKind::Assign(lhs, _, _)
            | ExprKind::AssignOp(_, lhs, _)
            | ExprKind::AddrOf(_, hir::Mutability::Mut, lhs) => self.write(lhs),
            ExprKind::MethodCall(seg, _, args, _) => {
                if let Some(id) = self.types.type_dependent_def_id(expr.hir_id) {
                    self.resolved(id, expr.hir_id, seg.ident.span, Some(args), true);
                }
            }
            ExprKind::Path(ref qpath) => {
                if let Res::Def(DefKind::Fn | DefKind::AssocFn | DefKind::Ctor(..), id) =
                    self.types.qpath_res(qpath, expr.hir_id)
                {
                    let call = match self.tcx.parent_hir_node(expr.hir_id) {
                        hir::Node::Expr(Expr {
                            kind: ExprKind::Call(c, args),
                            ..
                        }) if c.hir_id == expr.hir_id => Some(*args),
                        _ => None,
                    };
                    let ufcs = self.tcx.def_kind(id) == DefKind::AssocFn
                        && self.tcx.associated_item(id).is_method();
                    let args = if ufcs {
                        call.and_then(|a| a.get(1..))
                    } else {
                        call
                    };
                    if self
                        .tcx
                        .opt_item_name(id)
                        .is_some_and(|n| n.as_str() == "uniform_list")
                    {
                        let source = self.tcx.crate_name(id.krate);
                        if kit(source.as_str()) {
                            self.lists.borrow_mut().raw.push((expr.hir_id, expr.span));
                        } else if source.as_str() == "lesportal_ui"
                            && owner(self.tcx, id) == "ScrollContainer"
                            && let Some(origin) = args
                                .and_then(|a| a.first())
                                .and_then(|e| self.list_origin(e))
                        {
                            self.lists.borrow_mut().wrapped.insert(origin);
                        }
                    }
                    self.resolved(id, expr.hir_id, expr.span, args, ufcs);
                }
            }
            _ => {}
        }
        intravisit::walk_expr(self, expr);
    }
}
