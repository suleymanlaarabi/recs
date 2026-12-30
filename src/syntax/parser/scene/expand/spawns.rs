//! Keep regular child spawns as a single typed constructor body.
use super::*;

impl<T: TokenStream> Parser<'_, T> {
    pub(super) fn spawn_domain(
        &mut self,
        expansion: &mut Expansion,
        entities: &mut Vec<Entity>,
        item: &Item,
        scope: &Scope,
    ) -> bool {
        let mut axes: Vec<(Name, ExprId, ExprId)> = Vec::new();
        let mut body = std::slice::from_ref(item);
        while let [Item::Repeat(var, Iteration::Range(from, to), children)] = body {
            if axes.iter().any(|(name, _, _)| name.symbol == var.symbol) {
                return false;
            }
            axes.push((*var, *from, *to));
            body = children;
        }
        if axes.is_empty()
            || expansion.slots + axes.len() > u16::MAX as usize
            || !matches!(body, [Item::Entity(_)])
            || !self.anonymous(expansion, body)
        {
            return false;
        }
        let before = expansion.iterations;
        let mut bindings = scope.bindings.clone();
        let mut first = Vec::new();
        let mut count = 0;
        let Some(range) =
            self.spawn_ranges(expansion, &axes, &mut bindings, &mut first, &mut count, 1)
        else {
            return true;
        };
        let domain = SpawnDomain {
            span: axes[0].0.span,
            child: entities.len(),
            first_slot: expansion.slots as u16,
            first,
            range,
            count,
        };
        if domain.count == 0 {
            return true;
        }
        if domain.count < 16 {
            expansion.iterations = before;
            return false;
        }
        for ((var, _, _), &value) in axes.iter().zip(&domain.first) {
            let slot = expansion.slots as u16;
            expansion.slots += 1;
            let number = self.node(var.span, Expr::Number(Number::Iteration { slot, value }));
            bindings.insert(var.symbol, number);
        }
        let inner = Scope {
            kind: scope.kind,
            parent: scope.parent,
            caller: scope.caller,
            defaults: scope.defaults.clone(),
            bindings,
        };
        expansion.in_set = true;
        expansion.shape_axis = u16::MAX;
        let extents = self.ast.extents.len();
        self.items(expansion, entities, body, &inner);
        self.varying_extents(expansion, extents);
        expansion.in_set = false;
        expansion.sources.clear();
        // Subtrees with internal handles need their own per-copy remapping.
        if std::mem::take(&mut expansion.varying_set)
            || expansion.shape_axis != u16::MAX
            || entities.len() != domain.child + 1
        {
            self.ast.expanded_ranges.push(domain.span);
        } else {
            expansion.compact_entities += (domain.count - 1) as u64;
            if expansion.compact_entities + expansion.count as u64 > u64::from(u32::MAX) {
                self.issue(domain.span, "scene exceeds entity handle capacity");
                expansion.exhausted = true;
                return true;
            }
            expansion.constructor.as_mut().unwrap().domains.push(domain);
        }
        true
    }

    fn spawn_ranges(
        &mut self,
        expansion: &mut Expansion,
        axes: &[(Name, ExprId, ExprId)],
        bindings: &mut Bindings,
        first: &mut Vec<u32>,
        total: &mut usize,
        copies: usize,
    ) -> Option<SpawnRange> {
        let (&(var, from, to), rest) = axes.split_first()?;
        let start = self.range_bound(expansion, from, bindings)?;
        let end = self.range_bound(expansion, to, bindings)?;
        let mut range = SpawnRange {
            values: start..end,
            children: Vec::new(),
        };
        if end <= start {
            return Some(range);
        }
        let count = copies.saturating_mul((end - start) as usize);
        if count > MAX_ITERATIONS - expansion.iterations {
            self.issue(var.span, ITERATION_LIMIT_MESSAGE);
            expansion.exhausted = true;
            return None;
        }
        expansion.iterations += count;
        let depth = first.len();
        if *total == 0 {
            first.push(start);
        }
        if rest.is_empty() {
            *total += count;
        } else if rest
            .iter()
            .any(|&(_, lo, hi)| self.mentions(lo, var.symbol) || self.mentions(hi, var.symbol))
        {
            let old = bindings.remove(&var.symbol);
            for n in start..end {
                if *total == 0 {
                    first[depth] = n;
                }
                bindings.insert(
                    var.symbol,
                    self.node(var.span, Expr::Number(Number::Generated(n))),
                );
                range
                    .children
                    .push(self.spawn_ranges(expansion, rest, bindings, first, total, copies)?);
            }
            bindings.remove(&var.symbol);
            if let Some(old) = old {
                bindings.insert(var.symbol, old);
            }
        } else {
            range
                .children
                .push(self.spawn_ranges(expansion, rest, bindings, first, total, count)?);
        }
        if *total == 0 {
            first.truncate(depth);
        }
        Some(range)
    }
}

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
