//! The root sets the rem before layout. A retained subtree may render
//! without visiting its parent, so check both ownership and presence.
use super::{Check, DefId, DefKind, Expr, ExprKind, Res, Span, TyCtxt, hir, kit, ty};
use std::cell::Cell;

#[derive(Default)]
pub(super) struct Layout {
    registered: Cell<bool>,
    prepared: Cell<bool>,
    rem: Cell<bool>,
    caption: Cell<bool>,
}

impl Layout {
    pub(super) fn finish(&self, tcx: TyCtxt<'_>, package: &str, shared: bool) {
        let host = package == "lesportal-host"
            && tcx.crate_name(hir::def_id::LOCAL_CRATE).as_str() == "lesportal_host";
        if host && !(self.registered.get() && self.prepared.get()) {
            tcx.dcx().err("[UI012] 请在 main_style::install 注册 MainTypography，并在 RootPlugin::prepare 设置主窗字号基准");
        }
        if shared && !self.rem.get() {
            tcx.dcx()
                .err("[UI012] design::prepare_main_window 必须在根布局前设置正文 rem");
        }
        if shared && tcx.sess.target.is_like_windows && !self.caption.get() {
            tcx.dcx().err("[UI012] 请在 titlebar::caption_button 用 design::sized_icon 和 INDICATOR_ICON_SIZE 固定操作图标尺寸");
        }
    }
}

impl<'tcx> Check<'tcx, '_> {
    fn kit_trait(&self, name: &str) -> bool {
        let Some(imp) = self.tcx.impl_of_assoc(self.body) else {
            return false;
        };
        let Some(tr) = self.tcx.impl_opt_trait_ref(imp) else {
            return false;
        };
        let id = tr.skip_binder().def_id;
        kit(self.tcx.crate_name(id.krate).as_str()) && self.tcx.item_name(id).as_str() == name
    }

    fn caption_icon(&self, icon: &'tcx Expr<'tcx>) -> bool {
        let ExprKind::Call(callee, [_, size]) = icon.kind else {
            return false;
        };
        let ty::FnDef(id, _) = *self.types.expr_ty(callee).kind() else {
            return false;
        };
        let ExprKind::Path(ref path) = size.kind else {
            return false;
        };
        let Res::Def(DefKind::Const { .. }, token) = self.types.qpath_res(path, size.hir_id) else {
            return false;
        };
        self.ui_item_in(id, &["design", "controls"])
            && self.tcx.item_name(id).as_str() == "sized_icon"
            && self.ui_item_in(token, &["design", "tokens"])
            && self.tcx.item_name(token).as_str() == "INDICATOR_ICON_SIZE"
    }

    pub(super) fn layout_call(
        &self,
        id: DefId,
        site: hir::HirId,
        span: Span,
        name: &str,
        owner: &str,
        args: Option<&'tcx [Expr<'tcx>]>,
    ) {
        let tcx = self.tcx;
        let report = |msg: &str| {
            tcx.dcx()
                .span_err(span.source_callsite(), format!("[UI012] {msg}"));
        };
        if name == "prepare_main_window" && self.ui_item_in(id, &["design", "typography"]) {
            if self.package == "lesportal-host"
                && self.entry == ("main_style.rs", "MainTypography::prepare")
                && self.kit_trait("RootPlugin")
                && args.is_some()
            {
                if self.layout.prepared.replace(true) {
                    report("主窗根布局只能在主窗分支中设置一次字号基准");
                }
            } else {
                report(
                    "主窗字号基准只允许在 RootPlugin::prepare 中直接设置，不能由页面、浮层或延迟回调改写",
                );
            }
        }
        if !kit(tcx.crate_name(id.krate).as_str()) {
            return;
        }
        match (owner, name) {
            ("Root", "register_plugin") if self.entry == ("main_style.rs", "install")
                && args.is_some() && tcx.def_kind(self.body) == DefKind::Fn
                && self.types.node_args(site).types().any(|t| matches!(t.kind(),
                    ty::Adt(d, _) if d.did().is_local() && tcx.item_name(d.did()).as_str() == "MainTypography")) =>
            {
                if self.layout.registered.replace(true) {
                    report("主窗文字设置只能注册一次");
                }
            }
            ("Window", "set_rem_size") if self.shared
                && self.entry == ("design/typography.rs", "prepare_main_window")
                && tcx.def_kind(self.body) == DefKind::Fn && args.is_some() =>
            {
                if self.layout.rem.replace(true) {
                    report("主窗根布局只能设置一次正文 rem");
                }
            }
            ("Window", "with_rem_size") => report("局部布局不能临时改写窗口 rem，请用文字和尺寸令牌"),
            ("Window", "resize") if self.kit_trait("Render") || self.kit_trait("RenderOnce") =>
                report("渲染期间不能同步改变窗口大小，请在创建窗口前确定尺寸或在布局结束后按需调整"),
            (_, "small" | "xsmall" | "large")
                if self.types.node_args(site).types().next().is_some_and(|t| matches!(t.kind(),
                    ty::Adt(d, _) if kit(tcx.crate_name(d.did().krate).as_str()) && tcx.item_name(d.did()).as_str() == "Icon")) =>
            {
                report("图标尺寸会随 rem 改变，请用 design::sized_icon 和图标尺寸令牌");
            }
            (_, "child") if self.shared && self.entry == ("titlebar.rs", "caption_button")
                && let Some([arg]) = args
                && let ty::Adt(d, _) = self.types.expr_ty(arg).kind()
                && kit(tcx.crate_name(d.did().krate).as_str())
                && tcx.item_name(d.did()).as_str() == "Icon" =>
            {
                if self.caption_icon(arg) {
                    self.layout.caption.set(true);
                } else {
                    report("标题栏图标应直接使用 design::sized_icon 和 INDICATOR_ICON_SIZE");
                }
            }
            _ => {}
        }
    }
}
