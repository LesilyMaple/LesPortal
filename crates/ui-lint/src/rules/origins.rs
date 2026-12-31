//! Syntactic provenance for inactive branches and macro arguments. The driver
//! resolves the actual definitions in the compiled program.
use super::{
    CONSTANT, Checker, Expr, Span, id, parts, path_of, shared::ownership, style_struct,
    style_trait, values,
};
use std::collections::HashSet;
use syn::{Item, Member, Stmt};

#[derive(Clone, Default)]
pub(super) struct Definitions {
    types: HashSet<String>,
    constants: HashSet<String>,
    helpers: HashSet<String>,
}

impl Definitions {
    pub(super) fn declare(&mut self, item: &Item) {
        match item {
            Item::Struct(t) => {
                self.types.insert(id(&t.ident));
            }
            Item::Enum(t) => {
                self.types.insert(id(&t.ident));
            }
            Item::Const(c) if values::literal_color(&c.expr) => {
                self.constants.insert(id(&c.ident));
            }
            Item::Static(c) if values::literal_color(&c.expr) => {
                self.constants.insert(id(&c.ident));
            }
            Item::Fn(f) if f.block.stmts.iter().any(|stmt| {
                matches!(stmt, Stmt::Expr(e, None) if values::literal_color(e))
                    || matches!(stmt, Stmt::Expr(Expr::Return(r), _) if r.expr.as_deref().is_some_and(values::literal_color))
            }) => {
                self.helpers.insert(id(&f.sig.ident));
            }
            _ => {}
        }
    }
}

impl Checker<'_> {
    pub(super) fn theme_error(&mut self, name: &str, span: Span) {
        self.emit(
            if self.shared { "UI011" } else { "UI006" },
            name,
            span,
            "请通过共享主题入口切换外观，不能在组件或业务页面覆盖全局主题",
        );
    }

    pub(super) fn theme_reference(&mut self, full: &str, span: Span) {
        let member = parts(full);
        if matches!(member, ("Theme", "update" | "change")) {
            if !self.shared
                || self.file != "crates/ui/src/lib.rs"
                || !matches!(
                    self.scope.name.as_str(),
                    "Appearance::apply_resolved" | "when_appearance_ready"
                )
            {
                self.theme_error(full, span);
            }
        } else if matches!(
            member,
            ("Theme" | "ThemeRegistry", "global_mut")
                | (
                    "Theme",
                    "sync_base"
                        | "sync_system_appearance"
                        | "sync_scrollbar_appearance"
                        | "set_scrollbar_mode"
                )
                | ("ThemeRegistry", "watch_dir")
                | ("theme", "init")
        ) {
            self.theme_error(full, span);
        }
    }

    // Generic App globals are also used for unrelated application state.
    // Only block an explicitly selected theme here; inferred types are
    // resolved by the compiler.
    pub(super) fn check_globals(
        &mut self,
        member: &syn::Ident,
        args: &syn::AngleBracketedGenericArguments,
    ) {
        let name = id(member);
        if matches!(
            name.as_str(),
            "global_mut" | "set_global" | "update_global" | "default_global" | "remove_global"
        ) && args.args.iter().any(|a| {
            matches!(a, syn::GenericArgument::Type(syn::Type::Path(p))
                    if matches!(parts(&self.imports.resolve(&p.path)).1, "Theme" | "ThemeRegistry"))
        }) {
            self.theme_error(&name, member.span());
        }
    }

    // Business types like the Host's Link and OCR Progress do not belong to Kit.
    pub(super) fn widget_constructor(&self, full: &str) -> bool {
        let (owner, name) = parts(full);
        let root = full.split("::").next().unwrap();
        matches!(name, "new" | "default" | "horizontal" | "vertical" | "from")
            && ((root == owner && !self.origins.types.contains(owner))
                || matches!(root, "gpui_kit" | "gpui_component" | "component"))
    }

    pub(super) fn fixed_value(&self, expr: &Expr) -> bool {
        let locals = &self.scope.locals;
        match expr {
            Expr::Path(p) => {
                let key = id(&p.path.segments.last().unwrap().ident);
                if p.path.segments.len() == 1
                    && let Some(site) = locals.bindings.get(&key)
                {
                    return self.scope.fixed.contains(site);
                }
                self.origins.constants.contains(&self.imports.expr(p))
            }
            Expr::Call(c) => path_of(&c.func).is_some_and(|f| {
                let name = self.imports.expr(f);
                self.origins.helpers.contains(&name)
                    || matches!(parts(&name).1, "from" | "from_str" | "try_from" | "into")
                        && c.args.iter().any(|a| self.fixed_value(a))
            }),
            Expr::Binary(e) => self.fixed_value(&e.left) && self.fixed_value(&e.right),
            Expr::Unary(e) => self.fixed_value(&e.expr),
            Expr::Group(e) => self.fixed_value(&e.expr),
            Expr::Paren(e) => self.fixed_value(&e.expr),
            Expr::Cast(e) => self.fixed_value(&e.expr),
            Expr::If(e) => {
                self.fixed_tail(&e.then_branch)
                    || e.else_branch
                        .as_ref()
                        .is_some_and(|(_, e)| self.fixed_value(e))
            }
            Expr::Match(e) => e.arms.iter().any(|a| self.fixed_value(&a.body)),
            Expr::Block(e) => self.fixed_tail(&e.block),
            Expr::Const(e) => self.fixed_tail(&e.block),
            _ => values::literal_color(expr),
        }
    }

    fn fixed_tail(&self, b: &syn::Block) -> bool {
        matches!(b.stmts.last(), Some(Stmt::Expr(e, None)) if self.fixed_value(e))
    }

    pub(super) fn consumer_alias(&mut self, full: &str, at: Span) {
        let name = parts(full).1;
        let constructor = format!("{full}::new");
        if ownership::widget(name).is_some() {
            if self.widget_constructor(&constructor) {
                self.reference(&constructor, at);
            }
        } else if style_struct(name) || style_trait(name) {
            self.emit("UI010", name, at, CONSTANT);
        } else if ownership::component(name) {
            self.reference(&constructor, at);
        } else if ownership::palette(name)
            || matches!(
                name,
                "font"
                    | "rgb"
                    | "rgba"
                    | "hsl"
                    | "hsla"
                    | "uniform_list"
                    | "oklch"
                    | "try_parse_color"
                    | "try_parse_background"
                    | "try_parse_theme_color"
            )
        {
            self.reference(full, at);
        }
    }

    // Check both direct writes and projections like style.padding.left. Taking
    // a mutable reference can transfer the actual write to an arbitrary helper.
    pub(super) fn write(&mut self, lhs: &Expr, rhs: Option<&Expr>) {
        match lhs {
            Expr::Group(e) => self.write(&e.expr, rhs),
            Expr::Paren(e) => self.write(&e.expr, rhs),
            Expr::Unary(e) if matches!(e.op, syn::UnOp::Deref(_)) => self.write(&e.expr, rhs),
            Expr::Tuple(e) => {
                for field in &e.elems {
                    self.write(field, rhs);
                }
            }
            Expr::Array(e) => {
                for field in &e.elems {
                    self.write(field, rhs);
                }
            }
            Expr::Index(e) => self.write(&e.expr, rhs),
            Expr::Path(p) if p.path.segments.len() == 1 => {
                let key = id(&p.path.segments[0].ident);
                if let Some(value) = rhs
                    && !self.shared
                    && self.fixed_value(value)
                    && let Some(site) = self.scope.locals.bindings.get(&key)
                {
                    self.scope.fixed.insert(*site);
                }
                let locals = &mut self.scope.locals;
                locals.tokens.remove(&key);
                locals.scales.remove(&key);
                locals.measures.remove(&key);
                locals.paints.remove(&key);
                locals.parameters.remove(&key);
            }
            Expr::Field(f) => {
                if let Member::Named(field) = &f.member {
                    let name = id(field);
                    if self.shared {
                        self.shared_write(field, rhs);
                    } else if matches!(
                        name.as_str(),
                        "text_color"
                            | "border_color"
                            | "base_style"
                            | "hover_style"
                            | "active_style"
                            | "focus_style"
                            | "font_family"
                            | "font_weight"
                            | "font_size"
                            | "line_height"
                            | "opacity"
                            | "padding"
                            | "margin"
                            | "border_widths"
                            | "corner_radii"
                            | "box_shadow"
                            | "text_style"
                    ) {
                        self.emit("UI010", &name, field.span(), CONSTANT);
                    }
                }
                if !matches!(&*f.base, Expr::Path(_)) {
                    self.write(&f.base, rhs);
                }
            }
            _ => {}
        }
    }
}
