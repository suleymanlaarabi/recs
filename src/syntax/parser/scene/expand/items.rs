//! Walks loops, conditions and children of a scene body.
use super::*;

impl<T: TokenStream> Parser<'_, T> {
    pub(super) fn items(
        &mut self,
        expansion: &mut Expansion,
        entities: &mut Vec<Entity>,
        items: &[Item],
        scope: &Scope,
    ) {
        for item in items {
            if expansion.exhausted || self.diagnostics.is_saturated() {
                return;
            }
            match item {
                Item::Slot(slot) => {
                    let Some(frame) = expansion
                        .insertions
                        .iter()
                        .rev()
                        .find(|f| f.items.contains_key(&slot.span))
                    else {
                        self.issue(slot.span, "slot declarations require a prefab");
                        continue;
                    };
                    let items = frame.items[&slot.span].clone();
                    let insertion = Scope {
                        kind: scope.kind,
                        parent: scope.parent,
                        bindings: frame.bindings.clone(),
                        caller: frame.caller,
                        defaults: scope.defaults.clone(),
                    };
                    // A caller can explicitly nest the same slotted prefab.
                    let suspended = expansion.active.split_off(frame.depth);
                    self.items(expansion, entities, &items, &insertion);
                    expansion.active.extend(suspended);
                }
                Item::Entity(scene) => self.instantiate(expansion, entities, scene, scope),
                Item::With(defaults, children) => {
                    let mut entries = scope.defaults.clone();
                    let mut values = defaults.clone();
                    for entry in &mut values {
                        entry.value = entry.value.map(|v| self.substitute(v, &scope.bindings));
                    }
                    Self::overlay(&mut entries, values);
                    self.items(
                        expansion,
                        entities,
                        children,
                        &Scope {
                            kind: scope.kind,
                            parent: scope.parent,
                            caller: scope.caller,
                            defaults: entries,
                            bindings: scope.bindings.clone(),
                        },
                    );
                }
                Item::If(condition, then, otherwise) => {
                    let Some(value) = self.scene_condition(expansion, *condition, &scope.bindings)
                    else {
                        continue;
                    };
                    let chosen = if value { then } else { otherwise };
                    self.items(expansion, entities, chosen, scope);
                }
                #[cfg(feature = "native")]
                Item::Repeat(var, ..)
                    if self.compact
                        && !expansion.in_set
                        && expansion.expand_loop_depth == 0
                        && !self.expanded_ranges.contains(&var.span)
                        && expansion
                            .constructor
                            .as_ref()
                            .is_some_and(|c| c.params.is_empty())
                        && self.spawn_domain(expansion, entities, item, scope) => {}
                Item::Repeat(var, ..)
                    if self.compact
                        && !self.expanded_ranges.contains(&var.span)
                        && expansion.expand_loop_depth == 0
                        && !expansion.in_set
                        && scope.parent.is_none()
                        && expansion.constructor.is_none()
                        && self.instance_set(expansion, entities, item, scope) => {}
                Item::Repeat(var, iteration, children) => {
                    let range_values;
                    let array_values;
                    let values = match iteration {
                        Iteration::Query {
                            query,
                            bindings,
                            key,
                            order,
                        } => {
                            self.query_rows(
                                expansion, scope, entities, *query, bindings, key, *order, children,
                            );
                            continue;
                        }
                        Iteration::List(values) => values.as_slice(),
                        Iteration::Array(base) => {
                            if let Expr::Name(query) = self.ast.expression(*base).kind
                                && self.ast.declarations.iter().any(|d| matches!(d.kind, Decl::Query {name, ..} if name.symbol == query.symbol)) {
                                self.query_rows(expansion, scope, entities, query, &[*var], &[], None, children);
                                continue;
                            }
                            let base = self.substitute(*base, &scope.bindings);
                            let Some(values) = self.scene_array_items(expansion, base) else {
                                continue;
                            };
                            array_values = values;
                            &array_values
                        }
                        Iteration::Range(from, to) => {
                            let Some(start) = self.range_bound(expansion, *from, &scope.bindings)
                            else {
                                continue;
                            };
                            let Some(end) = self.range_bound(expansion, *to, &scope.bindings)
                            else {
                                continue;
                            };
                            if end.saturating_sub(start) as usize
                                > MAX_ITERATIONS - expansion.iterations
                            {
                                self.issue(var.span, ITERATION_LIMIT_MESSAGE);
                                expansion.exhausted = true;
                                return;
                            }
                            range_values = expansion
                                .ranges
                                .entry((*from, *to, start, end))
                                .or_insert_with(|| {
                                    (start..end)
                                        .map(|value| {
                                            self.node(
                                                var.span,
                                                Expr::Number(Number::Generated(value)),
                                            )
                                        })
                                        .collect()
                                })
                                .clone();
                            &range_values
                        }
                    };
                    let mut inner = Scope {
                        kind: scope.kind,
                        parent: scope.parent,
                        caller: scope.caller,
                        defaults: scope.defaults.clone(),
                        bindings: scope.bindings.clone(),
                    };
                    // A partial parse samples the first iteration.
                    let values = if self.partial {
                        &values[..values.len().min(1)]
                    } else {
                        values
                    };
                    for &value in values {
                        expansion.iterations += 1;
                        if expansion.exhausted {
                            return;
                        }
                        if expansion.iterations > MAX_ITERATIONS {
                            self.issue(var.span, ITERATION_LIMIT_MESSAGE);
                            expansion.exhausted = true;
                            return;
                        }
                        if self.diagnostics.is_saturated() {
                            return;
                        }
                        inner
                            .bindings
                            .insert(var.symbol, self.substitute(value, &scope.bindings));
                        // A rejected outer range can still contain compact inner ranges.
                        let depth = usize::from(!self.expanded_ranges.contains(&var.span));
                        expansion.expand_loop_depth += depth;
                        self.items(expansion, entities, children, &inner);
                        expansion.expand_loop_depth -= depth;
                    }
                }
            }
        }
    }

    /// Instantiate the body of a root range once. Nested loops share the set
    /// when the body has no other item. Return false to unroll the loop.
    fn instance_set(
        &mut self,
        expansion: &mut Expansion,
        entities: &mut Vec<Entity>,
        item: &Item,
        scope: &Scope,
    ) -> bool {
        let Item::Repeat(var, ..) = item else {
            unreachable!()
        };
        let span = var.span;
        let mut vars: Vec<Name> = Vec::new();
        let mut ranges = Vec::new();
        let mut nest = std::slice::from_ref(item);
        while let [Item::Repeat(var, Iteration::Range(from, to), children)] = nest {
            if self.expanded_ranges.contains(&var.span)
                || vars.iter().any(|outer| {
                    outer.symbol == var.symbol
                        || self.mentions(*from, outer.symbol)
                        || self.mentions(*to, outer.symbol)
                })
            {
                break;
            }
            let start = self.range_bound(expansion, *from, &scope.bindings);
            let end = self.range_bound(expansion, *to, &scope.bindings);
            let (Some(start), Some(end)) = (start, end) else {
                return true;
            };
            if end <= start {
                return true;
            }
            vars.push(*var);
            ranges.push((start, end));
            nest = children;
        }
        if vars.is_empty() || !self.anonymous(expansion, nest) {
            return false;
        }
        if nest.is_empty() {
            return true;
        }
        let Some(count) = ranges
            .iter()
            .try_fold(1u32, |count, &(start, end)| count.checked_mul(end - start))
        else {
            self.issue(span, "scene range exceeds entity handle capacity");
            return true;
        };
        if count == 1 {
            return false;
        }
        // A cut on the leading axis preserves source order, including all
        // inner iterations. Singleton slices become ordinary declarations.
        let axis = ranges.iter().position(|&(lo, hi)| hi - lo > 1).unwrap();
        let (mut lo, end) = ranges[axis];
        let mut cuts = self.splits.get(&span).cloned().unwrap_or_default();
        cuts.retain(|&cut| lo < cut && cut < end);
        cuts.sort_unstable();
        cuts.dedup();
        for hi in cuts.into_iter().chain([end]) {
            ranges[axis] = (lo, hi);
            self.instance_slice(
                expansion,
                entities,
                nest,
                scope,
                (span, hi - lo > 1),
                vars.clone(),
                ranges.clone(),
            );
            lo = hi;
        }
        true
    }

    fn instance_slice(
        &mut self,
        expansion: &mut Expansion,
        entities: &mut Vec<Entity>,
        nest: &[Item],
        scope: &Scope,
        (span, leading): (Span, bool),
        mut vars: Vec<Name>,
        mut ranges: Vec<(u32, u32)>,
    ) {
        let mut loop_bindings = scope.bindings.clone();
        let count = ranges.iter().map(|&(lo, hi)| hi - lo).product::<u32>();
        let mut axis = 0;
        vars.retain(|var| {
            let (start, end) = ranges[axis];
            axis += 1;
            if end - start != 1 {
                return true;
            }
            let span = self.ast.symbols[var.symbol.index()];
            let number = self.node(span, Expr::Number(Number::Generated(start)));
            loop_bindings.insert(var.symbol, number);
            false
        });
        ranges.retain(|&(start, end)| end - start != 1);
        let first_slot = expansion.slots;
        expansion.slots += vars.len();
        if expansion.slots > usize::from(u16::MAX) {
            self.ast.expanded_ranges.push(span);
            return;
        }
        for (offset, (&var, &(value, _))) in vars.iter().zip(&ranges).enumerate() {
            let slot = (first_slot + offset) as u16;
            let span = self.ast.symbols[var.symbol.index()];
            let number = self.node(span, Expr::Number(Number::Iteration { slot, value }));
            loop_bindings.insert(var.symbol, number);
        }
        let inner = Scope {
            kind: scope.kind,
            parent: None,
            caller: scope.caller,
            defaults: scope.defaults.clone(),
            bindings: loop_bindings,
        };
        let start = entities.len();
        let parameters = self.ast.declarations.len();
        expansion.domain = ranges
            .first()
            .filter(|_| leading)
            .map(|&(lo, hi)| (span, first_slot as u16, lo, hi));
        expansion.in_set = true;
        expansion.shape_axis = u16::MAX;
        let extents = self.ast.extents.len();
        self.items(expansion, entities, nest, &inner);
        self.varying_extents(expansion, extents);
        expansion.in_set = false;
        expansion.sources.clear();
        expansion.domain = None;
        if std::mem::take(&mut expansion.varying_set) {
            self.ast.expanded_ranges.push(span);
            return;
        }
        if expansion.shape_axis != u16::MAX {
            // Peel only the dependent suffix. Its variants stay inside one
            // template shared by the independent prefix, in iteration order.
            let axis = usize::from(expansion.shape_axis).saturating_sub(first_slot);
            self.ast
                .expanded_ranges
                .push(if axis == 0 { span } else { vars[axis].span });
            return;
        }
        let nodes = entities.len() - start;
        // The template consumes the expansion budget once. Logical slots
        // are checked independently, including every member of each copy.
        expansion.compact_entities += u64::from(count - 1) * nodes as u64;
        if expansion.compact_entities + expansion.count as u64 > u64::from(u32::MAX) {
            self.issue(span, "scene exceeds entity handle capacity");
            return;
        }
        if nodes != 0 && count > 1 {
            expansion.sets.push(InstanceSet {
                span,
                ranges,
                first_slot: first_slot as u16,
                parameters: parameters..self.ast.declarations.len(),
                declarations: start..entities.len(),
            });
        }
    }

    /// `Cube { ... }` and `Water { ... }`: the name is what the entity is made
    /// of, not a name of its own.
    pub(in crate::syntax::parser) fn anonymous_base(
        &self,
        is_prefab: impl Fn(Symbol) -> bool,
        scene: &Scene,
    ) -> bool {
        scene.base.is_none()
            && (is_prefab(scene.name.symbol)
                || self.ast.engine.is_some()
                    && !scene_properties(|key| self.is(scene.name, key)).is_empty())
    }

    // A named entity repeated by a loop is a duplicate declaration.
    pub(super) fn anonymous(&self, expansion: &Expansion, items: &[Item]) -> bool {
        items.iter().all(|item| match item {
            Item::Slot(_) => false,
            Item::Entity(scene) => {
                self.is(scene.name, "_")
                    || self.anonymous_base(|name| expansion.prefabs.contains_key(&name), scene)
            }
            Item::With(_, children) | Item::Repeat(_, _, children) => {
                self.anonymous(expansion, children)
            }
            Item::If(_, then, otherwise) => {
                self.anonymous(expansion, then) && self.anonymous(expansion, otherwise)
            }
        })
    }

    pub(super) fn scene_array_items(
        &mut self,
        expansion: &mut Expansion,
        base: ExprId,
    ) -> Option<Rc<[ExprId]>> {
        if let Some(items) = expansion.arrays.get(&base) {
            return Some(Rc::clone(items));
        }
        let (length, index) = self.constant(expansion, |constants, source, ast| {
            constants.array(source, ast, base)
        })?;
        let span = self.ast.expression(base).span;
        let index_type = index.map(|index| {
            let Decl::Enum { name, .. } = self.ast.declaration(index).kind else {
                unreachable!("array index type is an enum");
            };
            name
        });
        let items: Rc<[ExprId]> = (0..length)
            .map(|i| {
                let value = self.node(span, Expr::Number(Number::Generated(i)));
                let index =
                    index_type.map_or(value, |ty| self.node(span, Expr::Cast { value, ty }));
                self.node(span, Expr::Index { base, index })
            })
            .collect();
        expansion.arrays.insert(base, Rc::clone(&items));
        Some(items)
    }

    pub(super) fn known_bound(&self, expansion: &Expansion, expr: ExprId) -> Option<u32> {
        let node = self.ast.expression(expr);
        match node.kind {
            Expr::Number(Number::Generated(value)) => Some(value),
            Expr::Number(Number::Integer | Number::U32) if node.span.file == self.file => {
                let text = self.source.get(node.span.range())?;
                text.strip_suffix("u32").unwrap_or(text).parse().ok()
            }
            _ => expansion.bounds.get(&expr).copied().flatten(),
        }
    }

    pub(super) fn scene_condition(
        &mut self,
        expansion: &mut Expansion,
        expr: ExprId,
        bindings: &Bindings,
    ) -> Option<bool> {
        let expr = self.substitute(expr, bindings);
        if expansion.in_set
            && let axis = self.shape_axis(expansion, expr)
            && axis != u16::MAX
            && !self.partition_condition(expansion, expr)
        {
            // Instances choose different items.
            expansion.shape_axis = expansion.shape_axis.min(axis);
            return None;
        }
        if let Some(value) = expansion.conditions.get(&expr) {
            return *value;
        }
        let value = self.constant(expansion, |constants, source, ast| {
            constants.condition(source, ast, expr)
        });
        expansion.conditions.insert(expr, value);
        value
    }

    pub(super) fn range_bound(
        &mut self,
        expansion: &mut Expansion,
        expr: ExprId,
        bindings: &Bindings,
    ) -> Option<u32> {
        let expr = self.substitute(expr, bindings);
        if expansion.in_set
            && let axis = self.shape_axis(expansion, expr)
            && axis != u16::MAX
        {
            // Instances have different shapes.
            expansion.shape_axis = expansion.shape_axis.min(axis);
            return None;
        }
        if let Some(bound) = self.known_bound(expansion, expr) {
            return Some(bound);
        }
        if let Some(value) = expansion.bounds.get(&expr) {
            return *value;
        }
        let value = self.constant(expansion, |constants, source, ast| {
            constants.bound(source, ast, expr)
        });
        expansion.bounds.insert(expr, value);
        value
    }
}
