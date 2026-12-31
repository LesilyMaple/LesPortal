//! Opaque style tokens are selected from the design system. They must not
//! acquire an input conversion, a public raw field or a deserializer.
use super::{Checker, id, parts, path_of, plain_type, token_module};
use syn::{
    Path, Token, Type,
    punctuated::Punctuated,
    spanned::Spanned,
    visit::{self, Visit},
};

const MESSAGE: &str = "设计令牌只允许从共享库选择，不得从原始值、配置或内存构造";

fn token(name: &str) -> bool {
    matches!(
        name,
        "SizeToken"
            | "SpacingToken"
            | "RadiusToken"
            | "OpacityToken"
            | "TypographyToken"
            | "ColorToken"
            | "PanelRowHeight"
    )
}

struct Find<'a>(&'a super::Imports, bool);
impl<'ast> Visit<'ast> for Find<'_> {
    fn visit_type_path(&mut self, p: &'ast syn::TypePath) {
        self.1 |= token(parts(&self.0.resolve(&p.path)).1);
        visit::visit_type_path(self, p);
    }
}

impl Checker<'_> {
    pub(super) fn dynamic_struct(&mut self, item: &syn::ItemStruct) {
        let name = id(&item.ident);
        if !token(&name) {
            return;
        }
        let sealed = self.shared
            && token_module(self.file)
            && item
                .fields
                .iter()
                .all(|field| matches!(field.vis, syn::Visibility::Inherited))
            && item.attrs.iter().all(|attr| {
                attr.path().is_ident("doc")
                    || attr.path().is_ident("derive")
                        && attr
                            .parse_args_with(Punctuated::<Path, Token![,]>::parse_terminated)
                            .is_ok_and(|paths| {
                                paths.iter().all(|path| {
                                    ["Clone", "Copy", "Debug", "PartialEq", "Eq"]
                                        .iter()
                                        .any(|name| path.is_ident(*name))
                                })
                            })
            });
        if !sealed {
            self.emit("UI017", &name, item.ident.span(), MESSAGE)
        }
    }

    pub(super) fn dynamic_impl(&mut self, item: &syn::ItemImpl) {
        let Type::Path(ty) = plain_type(&item.self_ty) else {
            return;
        };
        let full = self.imports.resolve(&ty.path);
        let key = parts(&full).1;
        // Even an impl written in an unrelated module in the UI crate can
        // implement From, Default, Deserialize or an indirect conversion.
        if token(key) {
            let allowed = self.shared
                && token_module(self.file)
                && item.trait_.as_ref().is_none_or(|(_, path, _)| {
                    matches!(
                        (key, self.imports.resolve(path).as_str()),
                        ("SizeToken" | "SpacingToken", "std::ops::Mul")
                            | ("SpacingToken", "std::ops::Neg")
                    )
                });
            if !allowed {
                self.emit("UI017", key, item.self_ty.span(), MESSAGE);
            }
        } else if let Some((_, path, _)) = &item.trait_
            && matches!(parts(&self.imports.resolve(path)).1, "Into" | "TryInto")
            && self.token_argument(path)
        {
            self.emit("UI017", &full, path.span(), MESSAGE);
        }
    }

    fn token_argument(&self, path: &Path) -> bool {
        let mut find = Find(&self.imports, false);
        find.visit_path(path);
        find.1
    }

    pub(super) fn dynamic_cast(&mut self, e: &syn::ExprCast) {
        let mut find = Find(&self.imports, false);
        find.visit_type(&e.ty);
        if find.1 {
            self.emit("UI017", "as", e.as_token.span(), MESSAGE);
        }
    }

    pub(super) fn dynamic_generics(
        &mut self,
        ident: &syn::Ident,
        args: &syn::AngleBracketedGenericArguments,
    ) {
        let name = id(ident);
        if !matches!(
            name.as_str(),
            "zeroed"
                | "transmute"
                | "transmute_copy"
                | "from_raw"
                | "from_raw_parts"
                | "from_raw_parts_mut"
                | "from_mut"
                | "from_ref"
                | "read"
                | "read_unaligned"
                | "read_volatile"
                | "write"
                | "write_unaligned"
                | "write_volatile"
                | "write_bytes"
                | "copy_nonoverlapping"
                | "bitcast"
                | "cast"
                | "cast_ref"
                | "cast_mut"
                | "cast_const"
                | "from_bytes"
                | "from_bytes_unchecked"
                | "from_value"
                | "from_str"
                | "from_slice"
                | "from_reader"
                | "deserialize"
                | "decode"
                | "parse"
                | "into"
                | "try_into"
        ) {
            return;
        }
        let mut find = Find(&self.imports, false);
        find.visit_angle_bracketed_generic_arguments(args);
        if find.1 {
            self.emit("UI017", &name, ident.span(), MESSAGE);
        }
    }

    pub(super) fn dynamic_call(&mut self, call: &syn::ExprCall) {
        let Some(p) = path_of(&call.func) else {
            return;
        };
        let full = self.imports.expr(p);
        let (owner, name) = parts(&full);
        let dynamic_constructor = if name == "Self" {
            self.impl_type.trim_end_matches("::")
        } else {
            name
        };
        if name == "observe_system_scale"
            && (self.file != "crates/ui/src/lib.rs" || self.scope.name != "system_text_scale")
            || token(dynamic_constructor)
                && (!(self.shared && token_module(self.file))
                    || !self.scope.name.is_empty()
                        && !matches!(
                            (dynamic_constructor, self.scope.name.as_str()),
                            ("RadiusToken", "window_radius")
                                | ("PanelRowHeight", "panel_row_height")
                                | ("SpacingToken", "SpacingToken::dialog")
                                | (
                                    "OpacityToken",
                                    "OpacityToken::panel" | "OpacityToken::dialog"
                                )
                                | (
                                    "ColorToken",
                                    "ColorToken::clear"
                                        | "ColorToken::surface"
                                        | "ColorToken::popup"
                                        | "ColorToken::outline"
                                        | "ColorToken::ink"
                                        | "ColorToken::reading"
                                        | "ColorToken::card_stroke"
                                        | "ColorToken::dialog"
                                        | "ColorToken::dialog_overlay"
                                        | "ColorToken::focus_color"
                                        | "ColorToken::contrast_color"
                                        | "Surfaces::for_window"
                                        | "RowColors::new"
                                        | "WheelColors::from_theme"
                                )
                        ))
            || token(owner)
                && matches!(
                    name,
                    "from"
                        | "try_from"
                        | "from_str"
                        | "new"
                        | "default"
                        | "deserialize"
                        | "from_raw"
                )
            || matches!(
                name,
                "transmute"
                    | "transmute_copy"
                    | "zeroed"
                    | "deserialize"
                    | "from_str"
                    | "from_value"
                    | "from_reader"
                    | "from_slice"
                    | "from_bytes"
                    | "cast"
                    | "read_unaligned"
                    | "read"
            ) && self.token_argument(&p.path)
        {
            self.emit("UI017", &full, p.span(), MESSAGE)
        }
    }
}
