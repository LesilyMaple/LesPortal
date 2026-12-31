use super::{CONSTANT, Checker, Expr, Ident, id, path_of, style_name};
use syn::{BinOp, Stmt};

// Only a direct token, not an arbitrary call with a trusted-looking prefix.
// 'design' can be inherited from the parent module via use super::*.
pub(super) fn shared(name: &str) -> bool {
    let path = name.strip_prefix("lesportal_ui::").unwrap_or(name);
    if let Some(key) = path.strip_prefix("design::") {
        let key = key
            .strip_prefix("space::")
            .or_else(|| key.strip_prefix("media::"))
            .unwrap_or(key);
        return !key.is_empty()
            && key
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b == b'_' || b.is_ascii_digit());
    }
    if let Some(key) = path
        .trim_start_matches("crate::")
        .strip_prefix("main_style::")
    {
        return matches!(
            key,
            "BODY"
                | "CARD_PADDING"
                | "CONTROL_HEIGHT"
                | "CONTROL_RADIUS"
                | "PAGE_PADDING"
                | "ROW_MIN_HEIGHT"
        );
    }
    name == "lesportal_ui::SECONDARY_TEXT_SIZE"
}

// Screen and text scales are handled by the control that owns the metric.
// The two layout ratios express half-insets and double gutters.
fn spacing_ratio(expr: &Expr) -> bool {
    matches!(expr, Expr::Lit(l) if matches!(&l.lit,syn::Lit::Float(n)
        if matches!(n.base10_digits(),"0.5"|"2."|"2.0")))
}

impl Checker<'_> {
    pub(super) fn token(&self, v: &Expr) -> bool {
        match v {
            Expr::Path(p) if p.qself.is_none() => {
                if let Some(ident) = p.path.get_ident() {
                    let key = id(ident);
                    if self.scope.locals.bindings.contains_key(&key) {
                        return self.scope.locals.tokens.contains(&key);
                    }
                }
                let name = self.imports.resolve(&p.path);
                shared(&name) || self.scope.locals.tokens.contains(&name)
            }
            Expr::Unary(e) if matches!(e.op, syn::UnOp::Neg(_)) => self.token(&e.expr),
            Expr::Paren(e) => self.token(&e.expr),
            Expr::Group(e) => self.token(&e.expr),
            Expr::Binary(e) => match e.op {
                BinOp::Mul(_) => self.token(&e.left) && spacing_ratio(&e.right),
                BinOp::Add(_) | BinOp::Sub(_) => self.token(&e.left) && self.token(&e.right),
                _ => false,
            },
            Expr::MethodCall(e) => {
                (e.method == "clone" || e.method == "pixels")
                    && e.args.is_empty()
                    && self.token(&e.receiver)
            }
            Expr::If(i) => {
                self.block_token(&i.then_branch)
                    && i.else_branch.as_ref().is_some_and(|(_, e)| self.token(e))
            }
            Expr::Block(b) => self.block_token(&b.block),
            Expr::Call(c) => path_of(&c.func).is_some_and(|p| {
                let name = self.imports.expr(p);
                matches!(
                    name.strip_prefix("lesportal_ui::").unwrap_or(&name),
                    "design::panel_header_padding" | "design::window_radius"
                )
            }),
            _ => false,
        }
    }

    fn block_token(&self, block: &syn::Block) -> bool {
        matches!(&block.stmts[..],[Stmt::Expr(expr,None)] if self.token(expr))
    }

    pub(super) fn constant(&mut self, ident: &Ident, value: &Expr) {
        if self.shared {
            return self.shared_constant(ident, value);
        }
        let name = id(ident);
        if self.token(value) {
            self.scope.locals.tokens.insert(name);
        } else if style_name(&name.to_ascii_uppercase()) {
            self.emit("UI010", &name, ident.span(), CONSTANT);
        }
    }
}

// Cover literal conversions at color sinks even without rgb()/rgba().
pub(super) fn literal_color(v: &Expr) -> bool {
    match v {
        Expr::Lit(_) | Expr::Array(_) | Expr::Tuple(_) => true,
        Expr::Reference(r) => literal_color(&r.expr),
        Expr::MethodCall(m) if matches!(id(&m.method).as_str(), "into" | "try_into" | "parse") => {
            true
        }
        Expr::Cast(c) => literal_color(&c.expr),
        Expr::Paren(p) => literal_color(&p.expr),
        Expr::Group(g) => literal_color(&g.expr),
        Expr::Unary(u) => literal_color(&u.expr),
        Expr::Binary(b) => literal_color(&b.left) && literal_color(&b.right),
        Expr::Block(b) => literal_tail(&b.block),
        Expr::Const(b) => literal_tail(&b.block),
        Expr::Match(m) => m.arms.iter().any(|arm| literal_color(&arm.body)),
        Expr::MethodCall(m) if matches!(id(&m.method).as_str(), "unwrap" | "expect") => {
            literal_color(&m.receiver)
        }
        Expr::Call(c) => c.args.iter().any(literal_color),
        Expr::If(i) => {
            i.then_branch
                .stmts
                .iter()
                .any(|s| matches!(s,Stmt::Expr(e,None) if literal_color(e)))
                || i.else_branch
                    .as_ref()
                    .is_some_and(|(_, e)| literal_color(e))
        }
        _ => false,
    }
}

fn literal_tail(b: &syn::Block) -> bool {
    matches!(b.stmts.last(), Some(Stmt::Expr(e, None)) if literal_color(e))
}
