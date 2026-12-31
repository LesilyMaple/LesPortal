//! Only the implementation of a primitive gets to override its Kit behavior.
//! A file, nested function or trait default must not inherit that permission.
use super::{Checker, Expr, Span, id, parts, style_trait};

mod metrics;
pub(crate) use metrics::Catalog;
pub(crate) use metrics::token_module;

const TOKENS: &str = "请复用 design 令牌，新增尺寸和颜色在对应令牌模块维护";
const ENTRY: &str = "请复用共享组件已有入口，避免重复构造底层控件或重写其交互样式";

#[path = "../../driver/ownership.rs"]
pub(super) mod ownership;
use ownership::{component, widget};

fn token_type(name: &str) -> bool {
    matches!(
        name,
        "SizeToken"
            | "SpacingToken"
            | "RadiusToken"
            | "TypographyToken"
            | "ColorToken"
            | "OpacityToken"
            | "RowColors"
            | "ScrollbarTokens"
            | "PanelRowHeight"
    )
}

impl Checker<'_> {
    fn entry(&self) -> (&str, &str) {
        let file = self.file.strip_prefix("crates/ui/src/").unwrap_or("");
        (file, &self.scope.name)
    }

    // A lexical module, type or alias must not acquire the
    // privileges of the real design modules merely by sharing its last name.
    pub(super) fn shared_declaration(&mut self, name: &syn::Ident, item: &syn::Item) {
        let key = id(name);
        if token_type(&key) {
            let source = if key == "ScrollbarTokens" {
                "crates/ui/src/design/window_tokens.rs"
            } else {
                "crates/ui/src/design/tokens.rs"
            };
            if self.file != source || self.nested != 0 || !matches!(item, syn::Item::Struct(_)) {
                self.emit("UI011", &key, name.span(), TOKENS);
            }
            return;
        }
        let registered = match key.as_str() {
            "design" => self.file == "crates/ui/src/lib.rs",
            "tokens" | "control_tokens" | "window_tokens" | "icon_tokens" | "media_tokens" => {
                self.file == "crates/ui/src/design.rs"
            }
            "space" | "sidebar" | "palette" => self.file == "crates/ui/src/design/tokens.rs",
            "paint" => false,
            _ => return,
        };
        if !(registered && self.nested == 0 && matches!(item, syn::Item::Mod(_))) {
            self.emit("UI011", &key, name.span(), TOKENS);
        }
    }

    pub(super) fn shared_rename(&mut self, original: &str, alias: &syn::Ident) {
        let name = id(alias);
        if original != name
            && (token_type(&name)
                || self.catalog.contains(&name)
                || matches!(
                    name.as_str(),
                    "space"
                        | "tokens"
                        | "icon_tokens"
                        | "control_tokens"
                        | "window_tokens"
                        | "media_tokens"
                        | "palette"
                        | "sidebar"
                        | "paint"
                ))
            && !matches!(
                (original, name.as_str()),
                ("icon_tokens", "tokens") | ("media_tokens" | "material", "paint")
            )
        {
            self.emit("UI011", &name, alias.span(), TOKENS)
        }
    }

    // A rename exported to a sibling through a glob loses its original spelling.
    // Reject it at the definition, including lower-case constructor aliases.
    pub(super) fn shared_alias(&mut self, name: &str, at: Span) {
        if component(name)
            || widget(name).is_some()
            || style_trait(name)
            || matches!(name, "uniform_list" | "ScrollContainer" | "Custom")
        {
            self.emit("UI012", name, at, ENTRY)
        } else if metrics::primitive(name)
            || matches!(name, "Pixels" | "Rems" | "Rgba" | "Hsla" | "FontWeight")
        {
            self.emit("UI011", name, at, TOKENS)
        }
    }

    pub(super) fn shared_mix(&mut self, at: Span, color: Option<&Expr>) {
        if !token_module(self.file) && !color.is_some_and(|c| self.paint(c)) {
            self.emit("UI011", "mix", at, TOKENS);
        }
    }

    pub(super) fn shared_method(&mut self, name: &str, at: Span, arg: Option<&Expr>, arity: usize) {
        self.check_metric(name, at, arg, arity);
        let entry = self.entry();
        let owned = ownership::method(entry, name, arity);
        if !owned {
            self.emit("UI012", name, at, ENTRY)
        }
    }

    pub(super) fn shared_reference(&mut self, full: &str, at: Span) {
        let (owner, name) = parts(full);
        if name == "uniform_list" {
            if owner != "ScrollContainer" {
                self.scope.views.push((at, name.to_owned()));
            }
            return;
        }
        let entry = self.entry();
        if let Some(expected) = widget(owner) {
            if self.widget_constructor(full) && entry != ("design/widgets.rs", expected) {
                self.emit("UI012", full, at, ENTRY);
            }
            return;
        }
        let owned = ownership::constructor(
            entry,
            owner,
            name,
            full == "crate::Input::new",
            token_module(self.file),
        );
        if !owned {
            self.emit("UI012", full, at, ENTRY)
        }
    }

    pub(super) fn shared_type(&mut self, name: &str, at: Span) {
        // Also catch inferred default constructors, e.g. a typed refinement
        // initialized using Default::default(), and Into::<Kbd>::into.
        let forbidden = match name {
            "Style"
            | "StyleRefinement"
            | "TextStyle"
            | "TextStyleRefinement"
            | "ScrollbarStyles"
            | "ScrollbarThumbStyle"
            | "ScrollbarTrackStyle"
            | "ButtonCustomVariant"
            | "ButtonVariant" => true,
            "ButtonRounded" => !token_module(self.file),
            "BoxShadow" => self.entry() != ("design.rs", "inset_focus"),
            "Kbd" => !matches!(
                self.entry(),
                ("design/controls.rs", "keycap" | "footer_key")
            ),
            _ => {
                token_module(self.file)
                    && (component(name)
                        || matches!(
                            name,
                            "Div"
                                | "Label"
                                | "Icon"
                                | "Styled"
                                | "IntoElement"
                                | "AnyElement"
                                | "Render"
                                | "RenderOnce"
                        ))
            }
        };
        if forbidden {
            self.emit("UI012", name, at, ENTRY);
        }
    }

    pub(super) fn shared_write(&mut self, field: &syn::Ident, rhs: Option<&Expr>) {
        let name = super::id(field);
        match name.as_str() {
            "a" | "r" | "g" | "b" | "h" | "s" | "l"
                if !token_module(self.file)
                    && !rhs.is_some_and(|e| self.design_value(e))
                    && !(self.entry() == ("lib.rs", "Appearance::apply_resolved")
                        && name == "a"
                        && matches!(rhs,Some(Expr::Path(p)) if p.path.is_ident("alpha"))) =>
            {
                self.emit("UI011", &name, field.span(), TOKENS)
            }
            "background"
                if self.entry() == ("lib.rs", "Appearance::apply_resolved")
                    && matches!(rhs,Some(Expr::Path(p)) if p.path.is_ident("alpha")) => {}
            "background"
                if matches!(
                    self.entry(),
                    ("design/media.rs", "overlay_root")
                        | ("input.rs", "Input::bg")
                        | ("icons/picker/colors.rs", "IconPicker::pick_style")
                        | ("icons/picker/colors.rs", "Field::paint")
                ) => {}
            "background" | "text_color" | "border_color" | "base_style" | "hover_style"
            | "active_style" | "focus_style" | "font_family" | "font_weight" | "font_size"
            | "line_height" | "opacity" | "padding" | "margin" | "border_widths"
            | "corner_radii" | "box_shadow" => self.emit("UI012", &name, field.span(), ENTRY),
            _ => {}
        }
    }

    pub(super) fn shared_struct(&mut self, name: &str, at: Span) {
        if component(name)
            || widget(name).is_some()
            || !token_module(self.file)
                && matches!(name, "RowColors" | "WheelColors" | "ScrollbarTokens")
        {
            self.emit("UI012", name, at, ENTRY);
        } else if matches!(
            name,
            "Rgba" | "Hsla" | "Color" | "Font" | "FontWeight" | "Pixels" | "Rems"
        ) && !token_module(self.file)
            && !matches!(
                (name, self.entry()),
                (
                    "Rgba",
                    ("input/frame.rs", "blend_coverage")
                        | ("material.rs", "over")
                        | ("material/scene.rs", "edge_tint")
                )
            )
        {
            self.emit("UI011", name, at, TOKENS)
        }
    }
}
