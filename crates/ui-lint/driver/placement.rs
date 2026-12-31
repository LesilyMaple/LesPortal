//! Keep the target display and first client rectangle together. Native moves
//! can synchronously re-enter GPUI while the window is still borrowed.
use super::{Check, DefId, DefKind, Expr, ExprKind, Res, hir, kit, owner, rustc_ast, ty};

impl<'tcx> Check<'tcx, '_> {
    // Follow simple immutable aliases, never a handle captured by a later callback.
    fn placement_origin(&self, mut e: &'tcx Expr<'tcx>) -> &'tcx Expr<'tcx> {
        for _ in 0..32 {
            e = match e.kind {
                ExprKind::Cast(inner, _) | ExprKind::DropTemps(inner) => inner,
                ExprKind::Block(block, _)
                    if !block.targeted_by_break
                        && let Some(tail) = block.expr =>
                {
                    tail
                }
                ExprKind::Path(ref path)
                    if let Res::Local(binding) = self.types.qpath_res(path, e.hir_id)
                        && let hir::Node::LetStmt(decl) = self.tcx.parent_hir_node(binding)
                        && matches!(decl.pat.kind, hir::PatKind::Binding(mode, _, _, None) if mode == hir::BindingMode::NONE)
                        && self.tcx.hir_enclosing_body_owner(binding)
                            == self.tcx.hir_enclosing_body_owner(e.hir_id)
                        && let Some(init) = decl.init =>
                {
                    init
                }
                _ => break,
            };
        }
        e
    }

    fn placement_call(&self, e: &'tcx Expr<'tcx>) -> Option<(DefId, &'tcx [Expr<'tcx>])> {
        let ExprKind::Call(callee, args) = self.placement_origin(e).kind else {
            return None;
        };
        let ty::FnDef(id, _) = *self.types.expr_ty(self.placement_origin(callee)).kind() else {
            return None;
        };
        Some((id, args))
    }

    fn foreground_call(&self, e: &'tcx Expr<'tcx>, name: &str) -> bool {
        self.placement_call(e).is_some_and(|(id, _)| {
            self.ui_item_in(id, &["foreground"]) && self.tcx.item_name(id).as_str() == name
        })
    }

    // Only diagnose flags we can evaluate. In particular a visibility or
    // stacking-order update may pass both SWP_NOMOVE and SWP_NOSIZE.
    fn position_flags(&self, e: &'tcx Expr<'tcx>, depth: u8) -> Option<u32> {
        if depth > 16 {
            return None;
        }
        let e = self.placement_origin(e);
        match e.kind {
            ExprKind::Binary(op, a, b) if op.node == hir::BinOpKind::BitOr => {
                Some(self.position_flags(a, depth + 1)? | self.position_flags(b, depth + 1)?)
            }
            ExprKind::Lit(lit) if let rustc_ast::LitKind::Int(n, _) = lit.node => {
                Some(n.get() as u32)
            }
            ExprKind::Path(ref path)
                if let Res::Def(DefKind::Const { .. }, id) =
                    self.types.qpath_res(path, e.hir_id) =>
            {
                let bits = self.tcx.const_eval_poly(id).ok()?.try_to_scalar_int()?;
                Some(bits.to_bits(bits.size()) as u32)
            }
            _ => None,
        }
    }

    fn centered_on_default(&self, bounds: &'tcx Expr<'tcx>) -> bool {
        let tcx = self.tcx;
        let lang = tcx.lang_items();
        let Some((some, [value])) = self.placement_call(bounds) else {
            return false;
        };
        let Some((id, [display, _, _])) = self.placement_call(value) else {
            return false;
        };
        let display = self.placement_origin(display);
        tcx.opt_parent(some) == lang.option_some_variant()
            && kit(tcx.crate_name(id.krate).as_str())
            && tcx.item_name(id).as_str() == "centered"
            && owner(tcx, id) == "WindowBounds"
            && matches!(display.kind, ExprKind::Path(ref path)
                if matches!(self.types.qpath_res(path, display.hir_id), Res::Def(DefKind::Ctor(..), none)
                    if tcx.opt_parent(none) == lang.option_none_variant()))
    }

    pub(super) fn check_placement(&self, expr: &'tcx Expr<'tcx>) {
        let tcx = self.tcx;
        match expr.kind {
            ExprKind::Call(_, [hwnd, _, _, _, _, _, flags])
                if let Some((id, _)) = self.placement_call(expr)
                    && tcx.crate_name(id.krate).as_str() == "windows_sys"
                    && tcx.item_name(id).as_str() == "SetWindowPos"
                    && self.foreground_call(hwnd, "foreground_window_handle")
                    && tcx
                        .coroutine_kind(tcx.hir_enclosing_body_owner(expr.hir_id).to_def_id())
                        .is_none()
                    && self
                        .position_flags(flags, 0)
                        .is_some_and(|bits| bits & 3 != 3) =>
            {
                tcx.dcx().span_err(expr.span.source_callsite(),
                    "[UI012] 请在开窗前用 pointer_window_options 确定位置和尺寸，后续原生定位须在释放 GPUI 窗口借用后执行");
            }
            ExprKind::Struct(_, fields, tail)
                if let ty::Adt(def, _) = self.types.expr_ty(expr).kind()
                    && kit(tcx.crate_name(def.did().krate).as_str())
                    && tcx.item_name(def.did()).as_str() == "WindowOptions" =>
            {
                let field = |name: &str| {
                    fields
                        .iter()
                        .find(|f| f.ident.name.as_str() == name)
                        .map(|f| f.expr)
                };
                let display = field("display_id");
                let bounds = field("window_bounds");
                if let hir::StructTailExpr::Base(base) = tail
                    && self.foreground_call(base, "pointer_window_options")
                    && let Some(changed) = display.or(bounds)
                {
                    tcx.dcx().span_err(changed.span.source_callsite(),
                        "[UI012] 请保留 pointer_window_options 同时确定的 display_id 和 window_bounds");
                } else if let (Some(display), Some(bounds)) = (display, bounds)
                    && (self.foreground_call(display, "pointer_display")
                        || self.placement_call(display).is_some_and(|(id, _)| {
                            tcx.opt_parent(id) == tcx.lang_items().option_some_variant()
                        }))
                    && self.centered_on_default(bounds)
                {
                    tcx.dcx().span_err(bounds.span.source_callsite(),
                        "[UI012] 请将同一 display_id 传入 WindowBounds::centered，或使用 pointer_window_options");
                }
            }
            _ => {}
        }
    }
}
