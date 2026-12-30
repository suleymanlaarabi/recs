//! `scope Run;` declares a tag and what begins again with it: the variables
//! written `in Run` and the spawned entities that carry the tag.
//! `restart Run;` calls the function that this file writes. `time.scale` is a
//! variable that the host multiplies the length of each frame by.
use super::*;
use crate::syntax::engine;

#[derive(Default)]
pub(super) struct Lifetimes {
    /// Each scope and the function that starts it again.
    scopes: Vec<(Name, Name)>,
    /// The variables of a scope, with their first value.
    kept: Vec<(Name, Name, ExprId)>,
    /// Each `restart`: the scope and the call.
    asked: Vec<(Name, ExprId)>,
}

impl<T: TokenStream> Parser<'_, T> {
    /// `scope Run;`
    pub(super) fn scope_declaration(&mut self) -> Parsed<Decl> {
        self.bump();
        let name = self.name()?;
        self.require(Kind::Semicolon, "write scope Name;")?;
        let restart = self.fresh(name.span);
        self.lifetimes.scopes.push((name, restart));
        Ok(Decl::Tag { name })
    }

    /// The end of `mut score: u32 = 0 in Run;`
    pub(super) fn scope_of(&mut self, variable: Name, value: ExprId) -> Parsed<()> {
        if self.eat(Kind::In) {
            let scope = self.name()?;
            self.lifetimes.kept.push((scope, variable, value));
        }
        Ok(())
    }

    /// `restart Run`
    pub(super) fn restart(&mut self) -> Parsed<Stmt> {
        self.bump();
        let scope = self.name()?;
        let call = self.call(scope.span, scope, Vec::new());
        self.lifetimes.asked.push((scope, call));
        Ok(Stmt::Expr(call))
    }

    pub(super) fn expand_scopes(&mut self) {
        self.expand_time_scale();
        let lifetimes = std::mem::take(&mut self.lifetimes);
        let known = |name: Name| {
            lifetimes
                .scopes
                .iter()
                .find(|(scope, _)| scope.symbol == name.symbol)
        };
        let used = (lifetimes.asked.iter().map(|&(scope, _)| scope))
            .chain(lifetimes.kept.iter().map(|&(scope, ..)| scope));
        for name in used {
            if known(name).is_none() {
                self.diagnostics.push(
                    Diagnostic::new("E303", name.span, "this is not a scope")
                        .help("declare it: scope Run;"),
                );
            }
        }
        for &(scope, call) in &lifetimes.asked {
            if let Some(&(_, restart)) = known(scope)
                && let Expr::Call { callee, .. } = self.ast.expression(call).kind
            {
                let name = Name {
                    span: scope.span,
                    ..restart
                };
                self.ast.expressions[callee.index()].kind = Expr::Name(name);
            }
        }
        let tree = self.ast.engine.is_some() && self.needs_hierarchy();
        for &(scope, restart) in &lifetimes.scopes {
            self.scope_entities(scope);
            let mut symbols = vec![("__Scope", scope.symbol), ("__restart", restart.symbol)];
            if tree {
                symbols.push(("__drop", self.fresh(scope.span).symbol));
                symbols.push(("ChildOf", self.known_name("ChildOf", scope.span).symbol));
            }
            let first = self.ast.declarations.len();
            self.scope_template(tree, &symbols, scope.span);
            let (_, body) = self.template_function(first, restart.symbol);
            self.ast
                .hidden
                .extend((first..self.ast.declarations.len()).map(DeclId::from_index));
            let mut statements = Vec::new();
            for &(_, variable, value) in lifetimes
                .kept
                .iter()
                .filter(|(of, ..)| of.symbol == scope.symbol)
            {
                let span = variable.span;
                let target = self.node(span, Expr::Name(variable));
                let buffer = matches!(self.ast.expression(value).kind, Expr::Array(items)
                    if self.ast.args(items).is_empty());
                statements.push(if buffer {
                    let field = self.known_name("clear", span);
                    let args = self.ast.args.store([]);
                    Stmt::Expr(self.method(span, variable, field, args))
                } else {
                    Stmt::Assign {
                        target,
                        op: Assign::Set,
                        value,
                    }
                });
            }
            // The loop of the template comes last.
            let last = BlockId::from_index(self.ast.blocks.len());
            let whole = self.ast.blocks[body.index()];
            self.ast.blocks.push(whole);
            statements.push(Stmt::Block(last));
            let block = self.bind_block(scope.span, statements);
            self.ast.blocks[body.index()].kind = self.ast.block(block).kind;
        }
    }

    /// A static entity exists once: it cannot leave and come back.
    fn scope_entities(&mut self, scope: Name) {
        let roots: Vec<_> = self
            .scenes
            .roots
            .iter()
            .map(|(_, scene)| scene.clone())
            .collect();
        for root in roots {
            let entity = self.ast.declarations.iter().any(|node| {
                matches!(node.kind, Decl::Entity { name, .. } if name.symbol == root.name.symbol)
            });
            let own = self
                .ast
                .entries
                .get(root.entries)
                .iter()
                .find_map(|entry| match entry.key {
                    WorldKey::Component(name) if name.symbol == scope.symbol => Some(name.span),
                    _ => None,
                });
            if entity && let Some(span) = own {
                self.diagnostics.push(
                    Diagnostic::new(
                        "E303",
                        span,
                        "an entity of the scene cannot begin again with a scope",
                    )
                    .help("spawn it where the scope starts, or give its values back there"),
                );
            }
        }
    }

    fn scope_template(&mut self, tree: bool, symbols: &[(&'static str, Symbol)], span: Span) {
        self.ast.template_anchor.get_or_insert(span);
        let base = engine::SOURCE.find(engine::SCOPE).expect("the template");
        let half = base + engine::SCOPE.find("// The other form").unwrap();
        let (start, end) = if tree {
            (base, half)
        } else {
            (half, base + engine::SCOPE.len())
        };
        let source = Source::new(engine::file(self.file), "<scope>", engine::SOURCE).unwrap();
        let mut p = Parser::new(&source, Lexer::range(&source, start, end));
        std::mem::swap(&mut self.ast, &mut p.ast);
        std::mem::swap(&mut self.symbols, &mut p.symbols);
        p.synthetic = Some(span);
        p.symbols.extend(symbols.iter().copied());
        p.declarations();
        assert!(p.diagnostics.is_empty(), "invalid scope template");
        self.ast = p.ast;
        self.symbols = p.symbols;
        self.symbols.retain(|text, _| {
            !text.starts_with("__") || !symbols.iter().any(|(key, _)| key == text)
        });
    }

    fn expand_time_scale(&mut self) {
        let named = |p: &Self, name: Name, text| p.source.get(name.span.range()) == Some(text);
        let mut scale: Option<Name> = None;
        for index in 0..self.ast.expressions.len() {
            let Node {
                span,
                kind: Expr::Member { base, field },
            } = self.ast.expressions[index]
            else {
                continue;
            };
            let Expr::Name(time) = self.ast.expression(base).kind else {
                continue;
            };
            if !named(self, field, "scale") || !named(self, time, "time") {
                continue;
            }
            let name = *scale.get_or_insert_with(|| self.fresh(span));
            self.ast.expressions[index].kind = Expr::Name(Name { span, ..name });
        }
        let Some(name) = scale else { return };
        let ty = TypeRef {
            span: name.span,
            name: self.known_name("f32", name.span),
            mode: PassMode::Value,
            dims: Default::default(),
            buffer: false,
        };
        let value = self.node(
            name.span,
            Expr::Number(Number::GeneratedF32(1f32.to_bits())),
        );
        self.ast.time_scale = Some(name.symbol);
        self.hide(
            name.span,
            Decl::Global {
                mutable: true,
                name,
                ty: Some(ty),
                value,
            },
        );
    }
}
