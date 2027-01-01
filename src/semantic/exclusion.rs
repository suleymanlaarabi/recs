//! `exclusive(A, B);`: an entity has one of these at most. Adding one removes
//! the others with ordinary commands, so observers and queries see them leave.
use super::*;

impl Checker<'_, '_> {
    pub(super) fn exclusions(&mut self) {
        for names in &self.ast.exclusions {
            let mut group = Vec::new();
            for &name in names {
                let Some(id) = self.expect_decl(name, "a component or a tag", |kind| {
                    matches!(kind, Decl::Struct { .. } | Decl::Tag { .. })
                }) else {
                    continue;
                };
                if group.contains(&id) {
                    self.error("E349", name.span, "a component is listed twice");
                } else {
                    group.push(id);
                }
            }
            if names.len() < 2 {
                self.error("E349", names[0].span, "exclusive needs two components");
            }
            self.hir.exclusions.push(group);
        }
    }

    /// The components that cannot stay beside `component`.
    fn excluded_by(&self, component: DeclId) -> Vec<DeclId> {
        let mut others: Vec<_> = self
            .hir
            .exclusions
            .iter()
            .filter(|group| group.contains(&component))
            .flatten()
            .copied()
            .filter(|&other| other != component)
            .collect();
        others.sort_unstable_by_key(|id| id.index());
        others.dedup();
        others
    }

    /// Put the removals that an `add` statement implies before `add`.
    pub(super) fn remove_excluded(
        &mut self,
        span: Span,
        expr: ExprId,
        value: ValueId,
        add: Flow,
    ) -> Flow {
        let Operation::Add(_, entry) = self.hir.values[value.index()].operation else {
            return add;
        };
        let Key::Component(component) = entry.key else {
            return add;
        };
        let others = self.excluded_by(component);
        if others.is_empty() {
            return add;
        }
        let Expr::Call { callee, .. } = self.ast.expression(expr).kind else {
            return add;
        };
        let Expr::Member { base, .. } = self.ast.expression(callee).kind else {
            return add;
        };
        if !self.named(base) {
            self.error(
                "E349",
                span,
                "name the entity with let before adding an exclusive component",
            );
            return add;
        }
        let mut next = add;
        for other in others.into_iter().rev() {
            let at = self.flow(span, next);
            let entity = self.owned(base, Some(Type::Entity), false);
            let removal = self.value(
                span,
                Type::Unit,
                Place::Owned,
                Operation::Remove(entity, Key::Component(other)),
            );
            next = Flow::Evaluate(removal, at);
        }
        next
    }

    /// Whether evaluating the expression twice reads the same entity.
    fn named(&self, expr: ExprId) -> bool {
        match self.ast.expression(expr).kind {
            Expr::Name(_) => true,
            Expr::Member { base, .. } => self.named(base),
            _ => false,
        }
    }

    /// No entity of the scene, prefab or spawn starts with two of a group.
    pub(super) fn validate_exclusions(&mut self) {
        if self.hir.exclusions.is_empty() {
            return;
        }
        let mut compositions = Vec::new();
        for declaration in &self.hir.declarations {
            let entries = &self.hir.initial_entries[declaration.initial_entries.start as usize
                ..declaration.initial_entries.end as usize];
            compositions.extend(entries.first().map(|first| {
                let keys: Vec<_> = entries
                    .iter()
                    .filter_map(|entry| match entry.key {
                        StaticKey::Component(id) => Some(id),
                        StaticKey::Pair(..) => None,
                    })
                    .collect();
                (first.span, keys)
            }));
        }
        for value in &self.hir.values {
            let Operation::Spawn(prefab, ref entries) = value.operation else {
                continue;
            };
            let template = self
                .hir
                .spawn_template(prefab)
                .iter()
                .filter_map(|entry| match entry.key {
                    StaticKey::Component(id) => Some(id),
                    StaticKey::Pair(..) => None,
                });
            let written = entries
                .clone()
                .filter_map(|i| match self.hir.entries[i as usize].key {
                    Key::Component(id) => Some(id),
                    Key::Pair { .. } => None,
                });
            compositions.push((value.span, template.chain(written).collect()));
        }
        for (span, keys) in compositions {
            let both = self
                .hir
                .exclusions
                .iter()
                .any(|group| group.iter().filter(|id| keys.contains(id)).count() > 1);
            if both {
                self.error("E349", span, "this entity would have two exclusive components");
            }
        }
    }
}
