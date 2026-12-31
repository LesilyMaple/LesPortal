//! Validate the type and origin of each style argument after name resolution.
//! A local helper returning Pixels is not proof of a design decision. Helpers
//! can return the appropriate opaque role instead.
use super::{Check, DefId, DefKind, Expr, ExprKind, Res, hir, kit, ownership, ty};
use rustc_hir::BinOpKind;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Role {
    Spacing,
    Radius,
    Stroke,
    Text,
    Family,
    Weight,
    Opacity,
}

impl Role {
    pub(super) fn setter(name: &str, method: bool) -> Option<Self> {
        Some(match name {
            "px" if !method => return None,
            n if ownership::dimension(n) => Self::Spacing,
            "rounded_none" | "rounded_full" => return None,
            n if n.starts_with("rounded") || n == "corner_radii" => Self::Radius,
            "border"
            | "border_x"
            | "border_y"
            | "border_s"
            | "border_e"
            | "border_t"
            | "border_b"
            | "border_l"
            | "border_r"
            | "spread_radius"
            | "blur_radius"
            | "text_decoration_thickness" => Self::Stroke,
            "line_height" | "text_size" | "set_rem_size" => Self::Text,
            "font_family" | "font" => Self::Family,
            "font_weight" => Self::Weight,
            "opacity" | "alpha" | "mix" | "mix_oklab" | "darken" | "lighten" | "hue"
            | "saturation" | "lightness" | "fade_out" => Self::Opacity,
            _ => return None,
        })
    }

    fn accepts(self, name: &str) -> bool {
        matches!(
            (self, name),
            (Self::Spacing, "SpacingToken")
                | (Self::Radius, "RadiusToken")
                | (Self::Text, "TypographyToken")
                | (Self::Opacity, "OpacityToken")
        )
    }
}

impl<'tcx> Check<'tcx, '_> {
    pub(super) fn ui(&self, id: DefId) -> bool {
        id.is_local() == self.shared && self.tcx.crate_name(id.krate).as_str() == "lesportal_ui"
    }

    pub(super) fn token_definition(&self, id: DefId) -> bool {
        if !self.ui(id) {
            return false;
        }
        // Diagnostic paths can prefer a public re-export over a private
        // defining module. Walk the actual parent IDs back to the crate.
        let tcx = self.tcx;
        let mut child = id;
        while let Some(module) = tcx.opt_parent(child) {
            if !module.is_crate_root() && tcx.parent(module).is_crate_root() {
                return tcx.def_kind(module) == DefKind::Mod
                    && tcx.item_name(module).as_str() == "design"
                    && tcx.def_kind(child) == DefKind::Mod
                    && matches!(
                        tcx.item_name(child).as_str(),
                        "tokens"
                            | "control_tokens"
                            | "icon_tokens"
                            | "media_tokens"
                            | "window_tokens"
                    );
            }
            child = module;
        }
        false
    }

    fn registered_constant(&self, id: DefId, role: Role) -> bool {
        let name = self.tcx.item_name(id);
        let name = name.as_str();
        if !self.ui(id) {
            return false;
        }
        if role == Role::Text && name == "SECONDARY_TEXT_SIZE" {
            return true;
        }
        if !self.token_definition(id) {
            return false;
        }
        match role {
            Role::Weight => matches!(name, "WEIGHT_MEDIUM" | "WEIGHT_STRONG" | "WEIGHT_RECORDING"),
            Role::Family => matches!(name, "UI_FONT" | "MONO_FONT" | "WINDOWS_SYMBOL_FONT"),
            Role::Text => {
                matches!(
                    name,
                    "MICRO"
                        | "AUXILIARY"
                        | "WINDOWS_SYMBOL"
                        | "NAV_TEXT"
                        | "PAGE_TITLE"
                        | "DIALOG_TITLE"
                        | "CARD_TITLE"
                        | "BODY"
                        | "CAPTION"
                ) || name.ends_with("_LINE_HEIGHT")
            }
            Role::Spacing => matches!(name, "MARKER_WIDTH" | "NAV_ICON_SIZE"),
            Role::Stroke => matches!(
                name,
                "HAIRLINE" | "FOCUS_WIDTH" | "MARKER_WIDTH" | "KEY_BASE_WIDTH"
            ),
            _ => false,
        }
    }

    pub(super) fn metric(&self, e: &'tcx Expr<'tcx>, role: Role, depth: u8) -> bool {
        if depth > 32 {
            return false;
        }
        let tcx = self.tcx;
        if let ty::Adt(def, _) = self.types.expr_ty(e).peel_refs().kind()
            && self.token_definition(def.did())
            && role.accepts(tcx.item_name(def.did()).as_str())
        {
            return true;
        }
        let valid = |v| self.metric(v, role, depth + 1);
        match e.kind {
            ExprKind::Path(ref path) => match self.types.qpath_res(path, e.hir_id) {
                Res::Def(DefKind::Const { .. } | DefKind::AssocConst { .. }, id) => {
                    self.registered_constant(id, role)
                }
                Res::Local(binding) => {
                    if let Some((_, hir::Node::LetStmt(decl))) = tcx.hir_parent_iter(binding).next()
                    {
                        return matches!(decl.pat.kind,hir::PatKind::Binding(mode,_,_,None) if mode==hir::BindingMode::NONE)
                            && decl.init.is_some_and(valid);
                    }
                    // Only these adapters accept physical measurements.
                    self.shared
                        && matches!(
                            (self.entry, role),
                            (("design/media.rs", "annotation_input"), Role::Text)
                        )
                }
                _ => false,
            },
            ExprKind::If(_, yes, Some(no)) => valid(yes) && valid(no),
            ExprKind::Match(_, arms, _) => !arms.is_empty() && arms.iter().all(|a| valid(a.body)),
            // A labeled break may supply a different value from the tail.
            ExprKind::Block(b, _) => !b.targeted_by_break && b.expr.is_some_and(valid),
            ExprKind::DropTemps(v)
            | ExprKind::Unary(hir::UnOp::Deref, v)
            | ExprKind::AddrOf(_, _, v) => valid(v),
            ExprKind::Unary(hir::UnOp::Neg, v) => role == Role::Spacing && valid(v),
            ExprKind::Binary(op, l, r) => match op.node {
                BinOpKind::Add | BinOpKind::Sub => role == Role::Spacing && valid(l) && valid(r),
                BinOpKind::Div | BinOpKind::Mul if matches!(role, Role::Spacing | Role::Text) => {
                    valid(l)
                        && self.types.expr_ty(r).is_floating_point()
                        && match r.kind {
                            ExprKind::Lit(lit) => {
                                matches!(lit.node,super::rustc_ast::LitKind::Float(value,_) if matches!(value.as_str().parse::<f32>(),Ok(0.5|2.0)))
                            }
                            ExprKind::Path(ref path) => {
                                self.shared
                                    && matches!(
                                        (self.entry, role),
                                        (("design/typography.rs", "text"), Role::Text)
                                            | (
                                                ("design/controls.rs", "keycap")
                                                    | ("icons/style.rs", "IconView::wheel_preview"),
                                                Role::Spacing
                                            )
                                    )
                                    && matches!(self.types.qpath_res(path, r.hir_id), Res::Local(binding) if self.checked_scale(binding))
                            }
                            _ => false,
                        }
                }
                _ => false,
            },
            ExprKind::MethodCall(seg, recv, args, _) => {
                let Some(id) = self.types.type_dependent_def_id(e.hir_id) else {
                    return false;
                };
                let name = seg.ident.name.as_str();
                if self.token_definition(id)
                    && matches!(name, "pixels" | "size" | "line_height" | "value")
                    && args.is_empty()
                {
                    return valid(recv);
                }
                match name {
                    "clone" | "into"
                        if args.is_empty() && tcx.crate_name(id.krate).as_str() == "core" =>
                    {
                        // Into::into is defined by core even when it delegates
                        // to a local From impl that replaces the measurement.
                        (name == "clone"
                            || matches!(self.types.expr_ty(e).peel_refs().kind(),
                            ty::Adt(def, _) if kit(tcx.crate_name(def.did().krate).as_str())))
                            && valid(recv)
                    }
                    "input_px" => {
                        self.shared
                            && self.entry == ("input.rs", "Input::render")
                            && role == Role::Spacing
                            && kit(tcx.crate_name(id.krate).as_str())
                    }
                    "radius_for" => self.token_definition(id) && role == Role::Radius,
                    _ => false,
                }
            }
            ExprKind::Field(base, field)
                if role == Role::Family && field.name.as_str() == "font_family" =>
            {
                self.color_source(base, depth + 1)
                    && matches!(self.types.expr_ty_adjusted(base).peel_refs().kind(), ty::Adt(def,_)
                    if kit(tcx.crate_name(def.did().krate).as_str()) && tcx.item_name(def.did()).as_str()=="Theme")
            }
            ExprKind::Call(callee, _) if role == Role::Opacity && self.shared => {
                let ExprKind::Path(ref path) = callee.kind else {
                    return false;
                };
                let Res::Def(_, id) = self.types.qpath_res(path, callee.hir_id) else {
                    return false;
                };
                self.token_definition(id) && tcx.item_name(id).as_str() == "reading_alpha"
                    || self.entry == ("design/panel.rs", "RowFace::render")
                        && tcx
                            .opt_item_name(id)
                            .is_some_and(|name| name.as_str() == "transition")
                        && kit(tcx.crate_name(id.krate).as_str())
            }
            _ => false,
        }
    }
}

// A nominal token type is useful only if construction and conversions are
// constrained too. Resolve inferred generic arguments and outputs after macro
// expansion, including tokens carried inside Result, Option and MaybeUninit.
impl<'tcx> Check<'tcx, '_> {
    fn opaque(&self, ty: ty::Ty<'tcx>) -> bool {
        self.carries_token(ty, true)
    }

    fn carries_token(&self, ty: ty::Ty<'tcx>, fields: bool) -> bool {
        // The type argument of a generic decoder may itself be a local
        // struct, enum or union with no visible generic arguments. Follow
        // fields as well as type parameters. Recursive ADTs need a visited
        // set; reject unbounded instantiation instead of silently stopping.
        let mut work = vec![ty];
        let mut seen = std::collections::HashSet::new();
        while let Some(ty) = work.pop() {
            let ty = ty.peel_refs();
            if !seen.insert(ty) {
                continue;
            }
            if seen.len() > 1024 {
                return true;
            }
            match ty.kind() {
                ty::Adt(def, args) => {
                    // A GPUI entity handle does not store T's fields. In
                    // particular &mut Context<WindowState> permits opening
                    // another view, not decoding into the window's tokens.
                    if kit(self.tcx.crate_name(def.did().krate).as_str())
                        && matches!(
                            self.tcx.item_name(def.did()).as_str(),
                            "Context" | "Entity" | "WeakEntity" | "WindowHandle"
                        )
                    {
                        continue;
                    }
                    if self.token_definition(def.did())
                        && matches!(
                            self.tcx.item_name(def.did()).as_str(),
                            "SizeToken"
                                | "SpacingToken"
                                | "TypographyToken"
                                | "RadiusToken"
                                | "OpacityToken"
                                | "PanelRowHeight"
                                | "ColorToken"
                        )
                    {
                        return true;
                    }
                    work.extend(args.types());
                    if fields && (def.did().is_local() || self.ui(def.did())) {
                        work.extend(
                            def.all_fields()
                                .map(|f| f.ty(self.tcx, args).skip_normalization()),
                        );
                    }
                }
                ty::Array(t, _) | ty::Slice(t) | ty::RawPtr(t, _) => work.push(*t),
                ty::Tuple(ts) => work.extend(ts.iter()),
                _ => {}
            }
        }
        false
    }

    // Re-exports change the printed path, never the defining modules. Do not
    // accept a helper in a sibling module just because its name is familiar.
    pub(super) fn ui_item_in(&self, mut id: DefId, modules: &[&str]) -> bool {
        if !self.ui(id) {
            return false;
        }
        for &name in modules.iter().rev() {
            let Some(parent) = self.tcx.opt_parent(id) else {
                return false;
            };
            if parent.is_crate_root()
                || self.tcx.def_kind(parent) != DefKind::Mod
                || self.tcx.item_name(parent).as_str() != name
            {
                return false;
            }
            id = parent;
        }
        self.tcx
            .opt_parent(id)
            .is_some_and(|parent| parent.is_crate_root())
    }

    fn checked_scale(&self, binding: hir::HirId) -> bool {
        let Some((_, hir::Node::LetStmt(decl))) = self.tcx.hir_parent_iter(binding).next() else {
            return false;
        };
        let Some(init) = decl.init else {
            return false;
        };
        let ExprKind::Call(callee, [_]) = init.kind else {
            return false;
        };
        let ty::FnDef(id, _) = *self.types.expr_ty(callee).kind() else {
            return false;
        };
        matches!(decl.pat.kind,hir::PatKind::Binding(mode,_,_,None) if mode==hir::BindingMode::NONE)
            && self.ui_item_in(id, &["design", "runtime"])
            && self.tcx.item_name(id).as_str() == "text_scale"
    }

    pub(super) fn check_dynamic(&self, e: &'tcx Expr<'tcx>) {
        let tcx = self.tcx;
        let call = match e.kind {
            ExprKind::Path(ref p) => match self.types.qpath_res(p, e.hir_id) {
                Res::Def(DefKind::Fn | DefKind::AssocFn, id) => Some(id),
                _ => None,
            },
            ExprKind::MethodCall(..) => self.types.type_dependent_def_id(e.hir_id),
            ExprKind::Call(c, _) => match self.types.expr_ty(c).kind() {
                ty::FnDef(id, _) => Some(*id),
                _ => None,
            },
            ExprKind::Cast(v, _) => {
                let from = self.types.expr_ty(v);
                let to = self.types.expr_ty(e);
                if (matches!(from.kind(), ty::RawPtr(..)) || matches!(to.kind(), ty::RawPtr(..)))
                    && (self.opaque(from) || self.opaque(to))
                {
                    self.error(e.span, "UI017", "token cast");
                }
                None
            }
            ExprKind::AddrOf(hir::BorrowKind::Raw, _, _) => {
                if self.opaque(self.types.expr_ty(e)) {
                    self.error(e.span, "UI017", "token address");
                }
                None
            }
            ExprKind::Unary(hir::UnOp::Deref, v)
                if matches!(self.types.expr_ty(v).kind(), ty::RawPtr(..)) =>
            {
                if self.opaque(self.types.expr_ty(e)) {
                    self.error(e.span, "UI017", "token pointer");
                }
                None
            }
            ExprKind::Field(v, _) if matches!(self.types.expr_ty_adjusted(v).peel_refs().kind(),ty::Adt(def,_) if def.is_union()) =>
            {
                if self.opaque(self.types.expr_ty(e)) {
                    self.error(e.span, "UI017", "token union");
                }
                None
            }
            _ => None,
        };
        let Some(id) = call else {
            return;
        };
        let Some(sym) = tcx.opt_item_name(id) else {
            return;
        };
        let name = sym.as_str();
        // Entity::read borrows a live view. It is not ptr::read, even
        // if that view happens to contain a semantic color palette.
        if name == "read"
            && kit(tcx.crate_name(id.krate).as_str())
            && super::owner(tcx, id) == "Entity"
        {
            return;
        }
        // A generic codec can manufacture T without ever mentioning the
        // token inside its body. Inspect the actual instantiated result at
        // the caller (also when the item is coerced to a function pointer).
        // Standard container operations such as Option::unwrap_or merely
        // select existing values; memory primitives are handled below.
        // Kit's generic builders return Self and can compose an entire
        // controlled widget (e.g. ListRow), without decoding its fields.
        let fields = !kit(tcx.crate_name(id.krate).as_str());
        if !matches!(tcx.crate_name(id.krate).as_str(), "core" | "alloc" | "std")
            && matches!(e.kind, ExprKind::Path(..) | ExprKind::MethodCall(..))
            && self
                .types
                .node_args(e.hir_id)
                .types()
                .any(|ty| self.carries_token(ty, fields))
        {
            let ty = self.types.expr_ty(e);
            // A decoder can write through a parameter and return (). Check
            // instantiated signatures as well as method auto-borrows.
            let writable = |t: ty::Ty<'tcx>| {
                fields
                    && matches!(
                        t.kind(),
                        ty::Ref(_, _, hir::Mutability::Mut) | ty::RawPtr(_, hir::Mutability::Mut)
                    )
                    && self.opaque(t)
            };
            let (output, writes) = match ty.kind() {
                ty::FnDef(..) if matches!(e.kind, ExprKind::Path(..)) => {
                    let sig = ty.fn_sig(tcx).skip_binder();
                    (sig.output(), sig.inputs().iter().copied().any(writable))
                }
                _ => (
                    ty,
                    matches!(e.kind, ExprKind::MethodCall(_, recv, args, _)
                    if std::iter::once(recv).chain(args.iter()).any(|arg| writable(self.types.expr_ty_adjusted(arg)))),
                ),
            };
            if writes || self.carries_token(output, fields) {
                self.error(e.span, "UI017", &tcx.def_path_str(id));
                return;
            }
        }
        if self.ui(id)
            && name == "observe_system_scale"
            && self.entry != ("lib.rs", "system_text_scale")
        {
            self.error(e.span, "UI017", "observe_system_scale");
        }
        // Inspect both ends of memory operations. A write, a cast away
        // from a token, and an alias of a raw pointer function can all
        // return an innocuous type such as () or *mut u8.
        if matches!(e.kind, ExprKind::Path(..) | ExprKind::MethodCall(..))
            && matches!(tcx.crate_name(id.krate).as_str(), "core" | "alloc" | "std")
            && matches!(
                name,
                "cast"
                    | "cast_mut"
                    | "cast_const"
                    | "cast_ref"
                    | "from_mut"
                    | "from_ref"
                    | "as_mut_ptr"
                    | "as_ptr"
                    | "transmute"
                    | "transmute_copy"
                    | "write"
                    | "write_bytes"
                    | "write_unaligned"
                    | "write_volatile"
                    | "copy"
                    | "copy_nonoverlapping"
                    | "copy_from"
                    | "copy_to"
                    | "copy_from_nonoverlapping"
                    | "copy_to_nonoverlapping"
                    | "swap_nonoverlapping"
                    | "from_raw_parts_mut"
                    | "slice_from_raw_parts"
                    | "slice_from_raw_parts_mut"
            )
            && self
                .types
                .node_args(e.hir_id)
                .types()
                .any(|ty| self.opaque(ty))
        {
            self.error(e.span, "UI017", &tcx.def_path_str(id));
            return;
        }
        if matches!(
            name,
            "from"
                | "into"
                | "try_from"
                | "try_into"
                | "default"
                | "zeroed"
                | "transmute"
                | "transmute_copy"
                | "assume_init"
                | "assume_init_read"
                | "assume_init_ref"
                | "assume_init_mut"
                | "read"
                | "read_unaligned"
                | "read_volatile"
                | "from_raw"
                | "from_raw_parts"
                | "from_bytes"
                | "cast"
                | "cast_ref"
                | "cast_mut"
                | "bitcast"
                | "deserialize"
                | "from_str"
                | "from_reader"
                | "from_slice"
                | "from_value"
                | "from_bytes_unchecked"
                | "decode"
                | "parse"
        ) && (self.opaque(self.types.expr_ty(e))
            || matches!(e.kind, ExprKind::Path(..))
                && self
                    .types
                    .node_args(e.hir_id)
                    .types()
                    .any(|t| self.opaque(t))
                && !matches!(name, "from" | "into" | "try_from" | "try_into"))
        {
            // Standard containers can receive an existing token without
            // synthesizing one. Reject only conversions to the token itself.
            let container = matches!(self.types.expr_ty(e).peel_refs().kind(), ty::Adt(def,_) if !self.token_definition(def.did()));
            if !container || !matches!(name, "from" | "into" | "try_from" | "try_into" | "default")
            {
                self.error(e.span, "UI017", &tcx.def_path_str(id));
            }
        }
    }

    pub(super) fn check_color(
        &self,
        id: DefId,
        span: rustc_span::Span,
        args: Option<&'tcx [Expr<'tcx>]>,
    ) {
        let Some(sym) = self.tcx.opt_item_name(id) else {
            return;
        };
        let name = sym.as_str();
        if !matches!(
            name,
            "bg" | "background"
                | "foreground"
                | "text_color"
                | "border_color"
                | "text_bg"
                | "text_decoration_color"
                | "bg_color"
                | "color"
                | "mix"
                | "mix_oklab"
        ) {
            return;
        }
        // Zero-argument accessors read colors. Detached setters cannot be
        // checked at their eventual invocation through a function pointer.
        if let Some(args) = args {
            let Some(value) = args.first() else {
                return;
            };
            if self.color_source(value, 0) {
                return;
            }
        } else if name == "color" {
            return;
        }
        self.error(span, "UI017", &self.tcx.def_path_str(id));
    }

    // Start at the color sink. A raw Kit Hsla supplied by an arbitrary helper,
    // configuration field, tuple, callback, or operator is not a theme role.
    fn color_source(&self, e: &'tcx Expr<'tcx>, depth: u8) -> bool {
        if depth > 32 {
            return false;
        }
        let tcx = self.tcx;
        let valid = |arg| self.color_source(arg, depth + 1);
        if matches!(self.types.expr_ty(e).peel_refs().kind(),ty::Adt(def,_)
                if self.token_definition(def.did()) && tcx.item_name(def.did()).as_str()=="ColorToken")
        {
            return true;
        }
        match e.kind {
            ExprKind::Block(b, _) => !b.targeted_by_break && b.expr.is_some_and(valid),
            ExprKind::If(_, yes, Some(no)) => valid(yes) && valid(no),
            ExprKind::Match(_, arms, _) => !arms.is_empty() && arms.iter().all(|a| valid(a.body)),
            ExprKind::Tup(fields) => !fields.is_empty() && fields.iter().all(valid),
            ExprKind::DropTemps(v)
            | ExprKind::AddrOf(_, _, v)
            | ExprKind::Unary(hir::UnOp::Deref, v) => valid(v),
            ExprKind::Field(base, _) => valid(base),
            ExprKind::Path(ref p) => match self.types.qpath_res(p, e.hir_id) {
                Res::Local(local) => {
                    let mut parents = tcx.hir_parent_iter(local);
                    let mut parent = parents.next();
                    if matches!(parent, Some((_,hir::Node::Pat(p))) if matches!(p.kind,hir::PatKind::Tuple(..)))
                    {
                        parent = parents.next();
                    }
                    match parent {
                        Some((_, hir::Node::LetStmt(decl))) => {
                            let immutable = |p: &hir::Pat<'_>| matches!(p.kind,hir::PatKind::Binding(mode,_,_,None) if mode==hir::BindingMode::NONE);
                            (immutable(decl.pat)
                                || matches!(decl.pat.kind,hir::PatKind::Tuple(pats,_) if pats.iter().all(immutable)))
                                && decl.init.is_some_and(valid)
                        }
                        Some((_, hir::Node::Param(_))) => {
                            self.shared && self.entry == ("icons.rs", "IconView::render_content")
                        }
                        _ => false,
                    }
                }
                Res::Def(DefKind::Const { .. } | DefKind::AssocConst { .. }, id) => {
                    self.token_definition(id)
                }
                _ => false,
            },
            ExprKind::MethodCall(segment, recv, args, _) => {
                let Some(id) = self.types.type_dependent_def_id(e.hir_id) else {
                    return false;
                };
                let name = segment.ident.name.as_str();
                if kit(tcx.crate_name(id.krate).as_str()) {
                    return match name {
                        "theme" => {
                            args.is_empty()
                                && matches!(self.types.expr_ty_adjusted(recv).peel_refs().kind(),
                                ty::Adt(def, _) if kit(tcx.crate_name(def.did().krate).as_str())
                                    && tcx.item_name(def.did()).as_str() == "App")
                        }
                        "input_background" | "alpha" | "opacity" | "mix" | "mix_oklab" => {
                            valid(recv)
                        }
                        _ => false,
                    };
                }
                if self.ui(id) && name == "color" {
                    return match super::owner(tcx, id).as_str() {
                        "ReadingSurface" => self.ui_item_in(tcx.parent(id), &["surface"]),
                        "ColorToken" => self.token_definition(id),
                        _ => false,
                    };
                }
                tcx.crate_name(id.krate).as_str() == "core"
                    && match name {
                        "clone" => args.is_empty() && valid(recv),
                        "map_or" => {
                            self.shared
                                && self.entry == ("titlebar.rs", "WindowFrame::render")
                                && args.first().is_some_and(valid)
                        }
                        _ => false,
                    }
            }
            ExprKind::Call(callee, _) => {
                let ty::FnDef(id, _) = *self.types.expr_ty(callee).kind() else {
                    return false;
                };
                let Some(name) = tcx.opt_item_name(id) else {
                    return false;
                };
                if kit(tcx.crate_name(id.krate).as_str()) {
                    // Primitive adapters have separate function-specific checks.
                    return self.shared && matches!(name.as_str(), "rgb" | "rgba")
                        || super::owner(tcx, id) == "Theme" && name.as_str() == "global";
                }
                self.ui(id)
                    && match name.as_str() {
                        "channel_segment" | "brand_palette" => self.token_definition(id),
                        "new" => {
                            self.token_definition(id) && super::owner(tcx, id) == "ScrollbarTokens"
                        }
                        "window_surface" => self.ui_item_in(id, &[]),
                        "dialog_background" => self.ui_item_in(id, &["design", "layout"]),
                        "pinned_border"
                        | "selection_mask"
                        | "selection_border"
                        | "recognition_mask"
                        | "scroll_capture_border"
                        | "recording_color" => self.ui_item_in(id, &["design", "media"]),
                        _ => false,
                    }
            }
            _ => false,
        }
    }
}
