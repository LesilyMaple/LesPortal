//! Prefer Rust syntax even inside macro inputs. For opaque DSLs and macro_rules!
//! transcribers inspect nested groups without interpreting comments or strings.
use super::{Checker, Expr, Punctuated, Token, Visit, id};
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use syn::parse::Parser;

impl Checker<'_> {
    pub(super) fn macro_tokens(&mut self, stream: TokenStream) {
        if stream.is_empty() {
            return;
        }
        if let Ok(args) = Punctuated::<Expr, Token![,]>::parse_terminated.parse2(stream.clone()) {
            for arg in args {
                self.visit_expr(&arg);
            }
            return;
        }
        if let Ok(stmts) = syn::Block::parse_within.parse2(stream.clone()) {
            self.visit_block(&syn::Block {
                brace_token: Default::default(),
                stmts,
            });
            return;
        }

        let trees: Vec<_> = stream.into_iter().collect();
        for (n, token) in trees.iter().enumerate() {
            // In a macro transcriber, `.$method(..)` and `$type::new(..)`
            // have no stable target to inspect in an inactive cfg branch.
            if matches!(token, TokenTree::Punct(p) if p.as_char() == '$')
                && let Some(TokenTree::Ident(ident)) = trees.get(n + 1)
            {
                let member = n > 0
                    && matches!(&trees[n-1], TokenTree::Punct(p) if matches!(p.as_char(), '.' | ':'))
                    && matches!(trees.get(n+2), Some(TokenTree::Group(g)) if g.delimiter()==Delimiter::Parenthesis);
                let constructor = matches!(trees.get(n+2..n+5),
                    Some([TokenTree::Punct(a), TokenTree::Punct(b), TokenTree::Ident(method)])
                        if a.as_char()==':' && b.as_char()==':'
                        && matches!(id(method).as_str(), "new" | "default" | "uniform_list" | "from"));
                if member || constructor {
                    self.emit(
                        "UI010",
                        &id(ident),
                        ident.span(),
                        "宏不能动态选择控件构造器或样式方法，请直接调用共享函数",
                    );
                }
            }
            let TokenTree::Group(g) = token else { continue };
            if n > 0
                && let TokenTree::Ident(method) = &trees[n - 1]
                && g.delimiter() == Delimiter::Parenthesis
            {
                let name = id(method);
                let dotted =
                    n >= 2 && matches!(&trees[n-2],TokenTree::Punct(p) if p.as_char()=='.');
                let qualified =
                    n >= 4 && matches!(&trees[n-2],TokenTree::Punct(p) if p.as_char()==':');
                if !dotted {
                    let mut start = n - 1;
                    while start >= 3
                        && matches!(&trees[start-1],TokenTree::Punct(p) if p.as_char()==':')
                        && matches!(&trees[start-2],TokenTree::Punct(p) if p.as_char()==':')
                        && matches!(&trees[start - 3], TokenTree::Ident(_))
                    {
                        start -= 3;
                    }
                    if let Ok(path) =
                        syn::parse2::<syn::Path>(trees[start..n].iter().cloned().collect())
                    {
                        let full = self.imports.resolve(&path);
                        self.reference(&full, method.span());
                        if self.shared && !super::style_trait(super::parts(&full).0) {
                            let args = Punctuated::<Expr, Token![,]>::parse_terminated
                                .parse2(g.stream())
                                .ok();
                            self.shared_call(
                                &full,
                                method.span(),
                                args.as_ref().and_then(|a| a.first()),
                            );
                        }
                    }
                }
                if dotted || qualified {
                    let args = Punctuated::<Expr, Token![,]>::parse_terminated
                        .parse2(g.stream())
                        .ok();
                    let offset = usize::from(!dotted);
                    if let Some(args) = args {
                        self.method_args(&name, method.span(), &args, offset);
                    } else {
                        self.method(&name, method.span(), None, 1);
                    }
                }
            }
            self.macro_tokens(g.stream());
        }
    }
}
