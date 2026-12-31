//! Check startup order before Kit creates its Root. Each launch mode has its own builder.
use super::*;
use syn::{Attribute, ExprCall, ImplItem, Item, Member, Stmt};

fn plain(expr: &Expr) -> &Expr {
    match expr {
        Expr::Paren(p) => plain(&p.expr),
        Expr::Group(g) => plain(&g.expr),
        _ => expr,
    }
}

fn direct(stmt: &Stmt) -> Option<&Expr> {
    // A statement compiled out of Release cannot establish a precondition
    // for the next statement. A cfg on the whole window/impl is fine.
    let unconditional = |attrs: &[Attribute]| {
        !attrs
            .iter()
            .any(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr"))
    };
    let e = match stmt {
        Stmt::Expr(e, _) => e,
        Stmt::Local(local) if unconditional(&local.attrs) => &local.init.as_ref()?.expr,
        _ => return None,
    };
    match plain(e) {
        Expr::Call(c) if unconditional(&c.attrs) => Some(plain(e)),
        Expr::MethodCall(c) if unconditional(&c.attrs) => Some(plain(e)),
        Expr::If(i) if unconditional(&i.attrs) => Some(plain(e)),
        _ => None,
    }
}

fn calls(imports: &Imports, e: &Expr, target: &str) -> bool {
    matches!(e, Expr::Call(c) if path_of(&c.func)
        .is_some_and(|p| imports.expr(p).trim_start_matches("crate::") == target))
}

fn guarded_prepare(imports: &Imports, expr: &Expr) -> bool {
    let Expr::If(branch) = expr else { return false };
    let Expr::Field(field) = plain(&branch.cond) else {
        return false;
    };
    matches!(&field.member, Member::Named(n) if n == "is_main")
        && path_of(&field.base).is_some_and(|p| p.path.is_ident("self"))
        && branch
            .then_branch
            .stmts
            .iter()
            .filter_map(direct)
            .any(|e| calls(imports, e, "lesportal_ui::design::prepare_main_window"))
}

struct Builders<'a> {
    imports: &'a Imports,
    installed: bool,
    valid: [Option<bool>; 2],
}

impl<'ast> Visit<'ast> for Builders<'_> {
    fn visit_expr_call(&mut self, call: &'ast ExprCall) {
        if let Some(path) = path_of(&call.func) {
            let full = self.imports.expr(path);
            let name = full.trim_start_matches("crate::");
            if matches!(
                name,
                "lesportal_ui::open_window" | "lesportal_ui::open_window_with_caption"
            ) && let Some(Expr::Closure(builder)) = call.args.last().map(plain)
                && let Expr::Block(body) = plain(&builder.body)
            {
                let outer = std::mem::replace(&mut self.installed, false);
                for stmt in &body.block.stmts {
                    // Inspect initializers before crediting the call. A deferred
                    // closure or conditional branch cannot establish this order.
                    self.visit_stmt(stmt);
                    if direct(stmt).is_some_and(|e| calls(self.imports, e, "main_style::install")) {
                        self.installed = true;
                    }
                }
                self.installed = outer;
                return;
            }
            let slot = match name {
                "ui::MainWindow::new" => Some(0),
                "library_ui::LibraryWindow::new" => Some(1),
                _ => None,
            };
            if let Some(i) = slot {
                *self.valid[i].get_or_insert(true) &= self.installed;
            }
        }
        visit::visit_expr_call(self, call);
    }
}

impl Checker<'_> {
    pub(super) fn check_main_window(&mut self, ast: &syn::File) {
        if self.shared && self.file == "crates/ui/src/design/typography.rs" {
            // UI011 verifies the BODY argument. The write itself must happen
            // every time Kit restores its theme, even on an inactive frame.
            if !ast.items.iter().any(|item| {
                matches!(item, Item::Fn(f)
                if f.sig.ident == "prepare_main_window"
                && f.block.stmts.iter().filter_map(direct).any(|e|
                    matches!(e, Expr::MethodCall(c) if c.method == "set_rem_size")))
            }) {
                self.emit(
                    "UI012",
                    "prepare_main_window",
                    ast.span(),
                    "主窗根布局须直接执行 window.set_rem_size(BODY)，不能依赖激活状态或回调",
                );
            }
            return;
        }
        if self.file == "crates/host/src/main.rs" {
            let mut builders = Builders {
                imports: &self.imports,
                installed: false,
                valid: [None; 2],
            };
            let mut at = ast.span();
            for item in &ast.items {
                if let Item::Fn(run) = item
                    && run.sig.ident == "run"
                {
                    at = run.sig.ident.span();
                    builders.visit_block(&run.block);
                }
            }
            for (ok, view) in builders
                .valid
                .into_iter()
                .zip(["MainWindow", "LibraryWindow"])
            {
                if ok != Some(true) {
                    self.emit(
                        "UI012",
                        view,
                        at,
                        "请在该主窗的创建闭包内先同步调用 main_style::install，再构造主视图",
                    );
                }
            }
            return;
        }
        if self.file != "crates/host/src/main_style.rs" {
            return;
        }
        let mut registered = false;
        let mut prepared = false;
        for item in &ast.items {
            if let Item::Fn(f) = item
                && f.sig.ident == "install"
                && f.sig.asyncness.is_none()
            {
                registered = f
                    .block
                    .stmts
                    .iter()
                    .filter_map(direct)
                    .any(|e| calls(&self.imports, e, "gpui_kit::base::Root::register_plugin"));
            }
            if let Item::Impl(imp) = item
                && let syn::Type::Path(ty) = plain_type(&imp.self_ty)
                && ty.path.is_ident("MainTypography")
                && let Some((_, tr, _)) = &imp.trait_
                && self.imports.resolve(tr) == "gpui_kit::base::RootPlugin"
            {
                for method in &imp.items {
                    if let ImplItem::Fn(f) = method
                        && f.sig.ident == "prepare"
                    {
                        prepared = f
                            .block
                            .stmts
                            .iter()
                            .filter_map(direct)
                            .any(|e| guarded_prepare(&self.imports, e));
                    }
                }
            }
        }
        if !registered {
            self.emit(
                "UI012",
                "main_style::install",
                ast.span(),
                "请在主窗安装函数内直接调用 Root::register_plugin 注册主窗文字设置",
            );
        }
        if !prepared {
            self.emit(
                "UI012",
                "MainTypography::prepare",
                ast.span(),
                "请在 RootPlugin::prepare 的 if self.is_main 分支中同步调用 design::prepare_main_window",
            );
        }
    }
}
