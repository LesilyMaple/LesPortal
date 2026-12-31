//! Source coverage includes inactive cfg branches, foreign aliases and
//! unreferenced files. The compiler checks the actual trait and receiver.
#[path = "../../driver/drawing.rs"]
mod policy;

use super::{Checker, Span, parts};
use syn::spanned::Spanned;

const REASON: &str =
    "请使用 design 中的内容、图标、测量或输入适配器。底层绘制仅限共享组件与受控原生渲染入口";

impl Checker<'_> {
    fn check_drawing(&mut self, owner: &str, name: &str, at: Span, kit: bool) {
        // Only physical package roots grant native capabilities. In particular
        // a template plugin named like a first-party plugin gains no access.
        let (package, file) = match self.file.split_once("/src/") {
            Some(("crates/ui", f)) if self.shared => ("lesportal-ui", f),
            Some(("crates/host", f)) => ("lesportal-host", f),
            Some(("plugins/clipboard", f)) => ("lesportal-clipboard", f),
            Some(("plugins/screenshot", f)) => ("lesportal-screenshot", f),
            Some(("plugins/quick-preview", f)) => ("lesportal-quick-preview", f),
            Some(("plugins/file-unlocker", f)) => ("lesportal-file-unlocker", f),
            _ => ("", self.file),
        };
        let scope = if name.starts_with("impl ") {
            owner
        } else {
            &self.scope.name
        };
        if policy::forbidden(package, (file, scope), owner, name, kit) {
            self.emit("UI016", name, at, REASON);
        }
    }

    pub(super) fn drawing_reference(&mut self, full: &str, at: Span) {
        let (owner, name) = parts(full);
        if name == "Arc" && !matches!(owner, "Gdi" | "wingdi") {
            return;
        }
        // A unit variant in a pattern is not a call to GDI's shape primitive.
        if matches!(owner, "Tool" | "Self") && name == "Ellipse" {
            return;
        }
        if matches!(name, "canvas" | "svg" | "img")
            && owner.is_empty()
            && (self.scope.locals.bindings.contains_key(name)
                || self.scope.locals.parameters.contains(name))
        {
            return;
        }
        // Free domain functions such as raster::paint have no GPUI receiver.
        // Qualified Element::paint and all kit methods are checked explicitly.
        let kit = if name == "svg" {
            owner != "IconCatalog"
        } else if matches!(name, "html" | "markdown") {
            full.starts_with("gpui") || matches!(owner, "TextView" | "TextViewState" | "text")
        } else if name == "paint" || name.starts_with("paint_") {
            matches!(
                owner,
                "Window" | "Element" | "AnyElement" | "StyledText" | "TextLayout" | "Canvas"
            )
        } else {
            true
        };
        self.check_drawing(owner, name, at, kit);
    }

    pub(super) fn drawing_method(
        &mut self,
        name: &str,
        at: Span,
        arg: Option<&syn::Expr>,
        arity: usize,
    ) {
        if name == "with_assets" {
            let trusted = if let Some(syn::Expr::Path(path)) = arg {
                let source = self.imports.expr(path);
                matches!(
                    source.as_str(),
                    "gpui_kit::assets::Assets" | "gpui_kit_assets::Assets"
                ) || self.file == "plugins/screenshot/src/editor.rs"
                    && source == "crate::toolbar_icons::ScreenshotAssets"
            } else {
                false
            };
            if !trusted {
                self.emit("UI016", name, at, REASON);
            }
        }
        // IconPaint fields have an unrelated one-argument accessor. HIR
        // resolves both methods by their actual declaring crate.
        if matches!(name, "svg" | "img" | "canvas" | "html" | "markdown")
            || name == "paint" && arity < 2
            || name == "Ellipse" && arity == 1
        {
            return;
        }
        self.check_drawing("", name, at, true);
    }

    pub(super) fn drawing_impl(&mut self, item: &syn::ItemImpl) {
        let Some((_, path, _)) = &item.trait_ else {
            return;
        };
        let full = self.imports.resolve(path);
        let name = parts(&full).1;
        if matches!(
            name,
            "Element" | "AssetSource" | "IconNamed" | "Plot" | "ImageCache" | "ImageCacheProvider"
        ) {
            let owner = if self.nested == 0 {
                self.impl_type.trim_end_matches("::").to_string()
            } else {
                String::new()
            };
            self.check_drawing(&owner, &format!("impl {name}"), path.span(), true);
        }
    }

    pub(super) fn drawing_foreign_mod(&mut self, item: &syn::ItemForeignMod) {
        // Local imports can use arbitrary names, link ordinals, cfg_attr
        // and extern statics. Require the audited bindings for native calls.
        if self.file == "crates/ui-lint/driver/trust.rs"
            && item.items.iter().all(|entry| matches!(entry,
                syn::ForeignItem::Fn(f) if f.attrs.is_empty() && policy::trust_binding(&f.sig.ident.to_string())
            ))
        {
            return;
        }
        self.emit(
            "UI016",
            "extern",
            item.abi.span(),
            "原生调用请使用已登记的依赖绑定，禁止在应用内另行声明外部符号",
        );
    }
}
