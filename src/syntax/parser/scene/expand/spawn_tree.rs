//! Turns a tree of entities into the constructor that spawns it.
use super::*;

impl<T: TokenStream> Parser<'_, T> {
    pub(super) fn spawn_tree(
        &mut self,
        id: ExprId,
        entities: Vec<Entity>,
        constructor: Constructor,
    ) {
        let span = self.ast.expression(id).span;
        let Some(root) = entities.first() else { return };
        let root_name = root.name;
        // Short constructors are already cheaper to emit inline.
        #[cfg(feature = "native")]
        let batch_candidate = !self.partial
            && constructor.params.is_empty()
            && (entities.len() >= 16 || !constructor.domains.is_empty());
        #[cfg(feature = "native")]
        if !batch_candidate {
            self.ast
                .expanded_ranges
                .extend(constructor.domains.iter().map(|domain| domain.span));
        }
        if entities.len() == 1 && constructor.params.is_empty() && constructor.statements.is_empty()
        {
            let entries = self.ast.entries.store(root.entries.iter().copied());
            self.ast.expressions[id.index()].kind = Expr::Spawn {
                prefab: root.base,
                entries,
            };
            return;
        }
        let function = self.fresh(span);
        let ty = TypeRef {
            span,
            name: self.known_name("entity", span),
            mode: PassMode::Value,
            dims: Default::default(),
            buffer: false,
        };
        let params = self.ast.fields.store(constructor.params);
        let mut statements = constructor.statements;
        let mut views = Vec::new();
        for mut child in entities {
            child.entries.retain(|entry| {
                if let WorldKey::Pair { relation, target } = entry.key
                    && self.is(relation, "View")
                    && entry.value.is_none()
                    && matches!(self.ast.expression(target).kind, Expr::Name(_))
                {
                    views.push((child.name, relation, target));
                    return false;
                }
                true
            });
            let entries = self.ast.entries.store(child.entries);
            let value = self.node(
                span,
                Expr::Spawn {
                    prefab: child.base,
                    entries,
                },
            );
            let stmt = Stmt::Bind {
                mutable: false,
                name: child.name,
                ty: None,
                value,
            };
            statements.push(self.statement_node(span.start, stmt));
        }
        for (window, relation, target) in views {
            let base = self.node(span, Expr::Name(window));
            let field = self.known_name("add", span);
            let callee = self.node(span, Expr::Member { base, field });
            let pair = self.node(span, Expr::Pair { relation, target });
            let args = self.ast.args.store([pair]);
            let call = self.node(span, Expr::Call { callee, args });
            statements.push(self.statement_node(span.start, Stmt::Expr(call)));
        }
        let result = self.node(span, Expr::Name(root_name));
        statements.push(self.statement_node(span.start, Stmt::Return(Some(result))));
        let body = BlockId::from_index(self.ast.blocks.len());
        self.ast.blocks.push(Node {
            span,
            kind: self.ast.instructions.store(statements),
        });
        #[cfg(feature = "native")]
        if batch_candidate {
            self.ast.spawn_constructors.push((
                DeclId::from_index(self.ast.declarations.len()),
                constructor.domains,
            ));
        }
        self.ast.declarations.push(Node {
            span,
            kind: Decl::Function {
                name: function,
                constant: false,
                inline: false,
                operator: None,
                params,
                result: Some(ty),
                body,
            },
        });
        let callee = self.node(span, Expr::Name(function));
        let args = self.ast.args.store(constructor.args);
        self.ast.expressions[id.index()].kind = Expr::Call { callee, args };
    }
}
