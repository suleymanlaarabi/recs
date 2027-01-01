//! World commands, component entries and the initial world.
use super::*;

impl Checker<'_, '_> {
    pub(super) fn world_key(&mut self, key: WorldKey, readonly: bool) -> Option<Key> {
        match key {
            WorldKey::Component(name) => self
                .expect_decl(name, "a component or tag", |kind| {
                    matches!(kind, Decl::Struct { .. } | Decl::Tag { .. })
                        || readonly && matches!(kind, Decl::Projection { .. })
                })
                .map(|id| {
                    if !readonly
                        && self.hir.engine.as_ref().is_some_and(|engine| {
                            engine.snapshot(id) && Some(name.span) != engine.anchor
                        })
                    {
                        self.error(
                            "E338",
                            name.span,
                            "computed components are managed by the engine",
                        );
                    }
                    Key::Component(id)
                }),
            WorldKey::Pair { relation, target } => {
                let relation = self.expect_decl(relation, "a relation", |kind| {
                    matches!(kind, Decl::Relation { .. })
                })?;
                let target = self.owned(target, Some(Type::Entity), false);
                Some(Key::Pair { relation, target })
            }
        }
    }

    fn entry(&mut self, span: Span, key: Key, expression: Option<ExprId>) -> ir::Entry {
        let id = match key {
            Key::Component(id) | Key::Pair { relation: id, .. } => id,
        };
        let value = if let Some(expr) = expression {
            if matches!(self.ast.declaration(id).kind, Decl::Tag { .. })
                || matches!(self.ast.declaration(id).kind, Decl::Relation { .. })
                    && self.hir.declarations[id.index()].fields.is_empty()
            {
                self.error("E313", span, "this entry has no data");
            }
            if self.initial == Initial::Static
                && let Some(&value) = self.entry_values.get(&(id, expr))
            {
                Some(value)
            } else {
                let value = self.owned(expr, Some(Type::Record(id)), true);
                if self.initial == Initial::Static {
                    self.entry_values.insert((id, expr), value);
                }
                Some(value)
            }
        } else if matches!(self.ast.declaration(id).kind, Decl::Struct { .. })
            || !self.hir.declarations[id.index()].fields.is_empty()
        {
            Some(self.record(span, id, &[]))
        } else {
            None
        };
        ir::Entry { span, key, value }
    }

    pub(super) fn world_entries(&mut self, entries: &[ast::Entry]) -> std::ops::Range<u32> {
        let mut lowered = Vec::with_capacity(entries.len());
        let mut seen = HashMap::default();
        for entry in entries {
            if let Some(key) = self.world_key(entry.key, false) {
                let data = self.entry(entry.span, key, entry.value);
                if self.initial == Initial::Runtime {
                    let identity = match key {
                        Key::Component(id) => Some(StaticKey::Component(id)),
                        Key::Pair { relation, target } => match self.get(target).operation {
                            Operation::Global(id)
                                if matches!(self.ast.declaration(id).kind, Decl::Entity { .. }) =>
                            {
                                Some(StaticKey::Pair(relation, id))
                            }
                            _ => None,
                        },
                    };
                    if let Some(key) = identity
                        && let Some(previous) = seen.insert(key, entry.span)
                    {
                        self.duplicate(entry.span, previous);
                    }
                }
                lowered.push(data);
            }
        }
        let start = self.hir.entries.len() as u32;
        self.hir.entries.extend(lowered);
        start..self.hir.entries.len() as u32
    }

    pub(super) fn command(
        &mut self,
        span: Span,
        base: ExprId,
        add: bool,
        args: &[ExprId],
    ) -> ValueId {
        if self.parallel_depth > 0 {
            self.error(
                "E315",
                span,
                "structural commands are forbidden inside a parallel for loop",
            );
        }
        if self.initial != Initial::Runtime {
            self.world_read(span);
        }
        let base = self.owned(base, Some(Type::Entity), false);
        if args.is_empty() || args.len() > if add { 2 } else { 1 } {
            self.error(
                "E309",
                span,
                "invalid number of arguments for world command",
            );
            return self.bad(span);
        }
        let node = self.ast.expression(args[0]);
        let key = match node.kind {
            Expr::Name(name) => WorldKey::Component(name),
            Expr::Pair { relation, target } => WorldKey::Pair { relation, target },
            _ => {
                self.error("E303", node.span, "expected a component or pair selector");
                return self.bad(span);
            }
        };
        let Some(key) = self.world_key(key, false) else {
            return self.bad(span);
        };
        let operation = if add {
            Operation::Add(base, self.entry(span, key, args.get(1).copied()))
        } else {
            Operation::Remove(base, key)
        };
        self.value(span, Type::Unit, Place::Owned, operation)
    }

    pub(super) fn lower_defaults(&mut self) {
        for field in std::mem::take(&mut self.buffer_fields) {
            let crate::ir::Field { ty, span, .. } = self.hir.fields[field.index()];
            let Type::Buffer(shape) = ty else {
                unreachable!()
            };
            if !self.plain_buffer_element(self.hir.arrays[shape.index()].element) {
                self.error(
                    "E304",
                    span,
                    "buffer elements must have a fixed layout without owned values",
                );
            }
            let empty = self.value(
                span,
                ty,
                Place::Owned,
                Operation::Literal(Constant::EmptyBuffer),
            );
            self.hir.fields[field.index()].default = Some(empty);
        }
        for (field, expression) in std::mem::take(&mut self.pending_defaults) {
            let value = self.owned(expression, Some(self.hir.fields[field.index()].ty), true);
            self.hir.fields[field.index()].default = Some(value);
        }
    }

    pub(super) fn prepare(&mut self) {
        self.initial = Initial::Static;
        self.lower_defaults();
        let has_world = self
            .hir
            .declaration_info
            .iter()
            .any(|node| matches!(node.kind, DeclarationKind::Entity | DeclarationKind::Prefab));
        if !has_world
            && self.runtime_defaults.is_empty()
            && !self
                .hir
                .declarations
                .iter()
                .any(|decl| decl.value.is_some() || decl.period.is_some() || decl.times.is_some())
        {
            return;
        }
        let (input, inheritance) = if has_world {
            self.lower_initial_world()
        } else {
            (Vec::new(), Vec::new())
        };
        let mut evaluator =
            eval::Evaluator::new(self.hir.values.len(), self.has_constant_functions);
        for (id, node) in self.ast.declarations() {
            let constant = match node.kind {
                Decl::Global { .. } | Decl::QueryLocal { .. } => self.hir.declarations[id.index()]
                    .value
                    .and_then(|value| evaluator.evaluate(self, value)),
                _ => None,
            };
            self.hir.declarations[id.index()].initial_value = constant;
            if let Some(default) = self.hir.declarations[id.index()].query_local_default {
                self.hir.declarations[id.index()].prepared_query_local =
                    evaluator.evaluate(self, default);
            }
            if let Some(period) = self.hir.declarations[id.index()].period {
                let prepared = evaluator.evaluate(self, period);
                self.hir.declarations[id.index()].prepared_period = prepared;
            }
            if let Some(times) = self.hir.declarations[id.index()].times {
                let prepared = evaluator.evaluate(self, times);
                self.hir.declarations[id.index()].prepared_times = prepared;
            }
        }
        for field in std::mem::take(&mut self.runtime_defaults) {
            if let Some(value) = self.hir.fields[field.index()].default {
                evaluator.evaluate(self, value);
            }
        }
        for (value, owner) in self.step_reads.drain(..) {
            if let Some(period) = self.hir.declarations[owner.index()].prepared_period {
                self.hir.values[value.index()].operation =
                    Operation::Literal(self.hir.constants[period.index()].clone());
            }
        }

        if has_world {
            self.prepare_initial_world(&input, &inheritance, &mut evaluator);
        }
        for index in 0..self.hir.fields.len() {
            if let Some(value) = self.hir.fields[index].default {
                self.hir.fields[index].prepared = evaluator.cached(value);
            }
        }
    }

    fn lower_initial_world(&mut self) -> (Vec<std::ops::Range<u32>>, Vec<Option<usize>>) {
        let count = self.hir.declarations.len();
        let mut input = vec![0..0; count];
        let mut inheritance = vec![None; count];
        for (id, node) in self.ast.declarations() {
            let (base, entries) = match node.kind {
                Decl::Prefab { base, entries, .. } | Decl::Entity { base, entries, .. } => {
                    (base, entries)
                }
                _ => continue,
            };
            if let Some(name) = base
                && let Some(base) =
                    self.expect_decl(name, "a prefab", |kind| matches!(kind, Decl::Prefab { .. }))
            {
                self.hir.declarations[id.index()].base = Some(base);
                inheritance[id.index()] = Some(base.index());
            }
            input[id.index()] = self.world_entries(self.ast.entries(entries));
        }
        (input, inheritance)
    }

    fn prepare_initial_world(
        &mut self,
        input: &[std::ops::Range<u32>],
        inheritance: &[Option<usize>],
        evaluator: &mut eval::Evaluator,
    ) {
        let count = self.hir.declarations.len();
        let mut visited = vec![false; count];
        let mut positions = HashMap::default();
        let sets = &self.ast.instances;
        let mut set_entries = vec![Vec::new(); sets.len()];
        for index in graph::postorder(count, |node| inheritance[node].as_slice()) {
            let id = DeclId::from_index(index);
            let node = self.ast.declaration(id);
            if !matches!(node.kind, Decl::Prefab { .. } | Decl::Entity { .. }) {
                continue;
            }
            let start = self.hir.initial_entries.len() as u32;
            let inherited = inheritance[index]
                .map_or(0, |base| self.hir.declarations[base].initial_entries.len());
            if positions.capacity() > (input[index].len() + inherited).max(16) * 4 {
                positions = HashMap::default();
            } else {
                positions.clear();
            }
            if let Some(base) = self.hir.declarations[index].base {
                if visited[base.index()] {
                    let range = self.hir.declarations[base.index()].initial_entries.clone();
                    for i in range {
                        let entry = self.hir.initial_entries[i as usize];
                        positions.insert(entry.key, (self.hir.initial_entries.len(), false));
                        self.hir.initial_entries.push(entry);
                    }
                } else {
                    let mut diagnostic =
                        Diagnostic::new("E312", node.span, "cyclic prefab inheritance");
                    let mut parent = base;
                    while parent != id {
                        diagnostic = diagnostic.note(
                            self.ast.declaration(parent).span,
                            "inherits through this prefab",
                        );
                        parent = self.hir.declarations[parent.index()].base.unwrap();
                    }
                    self.diagnostics.push(diagnostic);
                }
            }
            // Expansion emits disjoint declaration ranges in source order.
            let set = sets.partition_point(|set| set.declarations.end <= index);
            let repeated = sets
                .get(set)
                .is_some_and(|s| s.declarations.contains(&index));
            for index in input[index].clone() {
                let entry = self.hir.entries[index as usize];
                let key = match entry.key {
                    Key::Component(id) => StaticKey::Component(id),
                    Key::Pair { relation, target } => {
                        let Some(value) = evaluator.evaluate(self, target) else {
                            continue;
                        };
                        let Constant::Entity(target) = self.hir.constants[value.index()] else {
                            continue;
                        };
                        StaticKey::Pair(relation, target)
                    }
                };
                let value = entry
                    .value
                    .and_then(|value| evaluator.evaluate(self, value));
                if self.ast.ui.is_some()
                    && let StaticKey::Component(owner) = key
                    && owner.index() >= self.ast.engine_start
                    && let Some(value) = value
                    && let Decl::Struct { name, .. } = self.ast.declaration(owner).kind
                    && !valid_ui_constant(&self.hir, self.spelling(name), value)
                {
                    self.error("E339",entry.span,"invalid UI constant: lengths and weights must be nonnegative and opacity must be in 0..1");
                }
                let prepared = InitialEntry {
                    key,
                    value,
                    span: entry.span,
                };
                if repeated && let Some(value) = entry.value {
                    let at = positions
                        .get(&key)
                        .map_or(self.hir.initial_entries.len(), |&(index, _)| index);
                    set_entries[set].push((at as u32, value));
                }
                match positions.entry(key) {
                    std::collections::hash_map::Entry::Occupied(mut slot) => {
                        let (index, declared) = *slot.get();
                        if declared {
                            self.duplicate(entry.span, self.hir.initial_entries[index].span);
                        } else {
                            self.hir.initial_entries[index] = prepared;
                            slot.insert((index, true));
                        }
                    }
                    std::collections::hash_map::Entry::Vacant(slot) => {
                        slot.insert((self.hir.initial_entries.len(), true));
                        self.hir.initial_entries.push(prepared);
                    }
                }
            }
            self.hir.declarations[index].initial_entries =
                start..self.hir.initial_entries.len() as u32;
            visited[index] = true;
        }
        self.validate_relations();
        self.evaluate_instances(&set_entries, evaluator);
    }

    fn validate_relations(&mut self) {
        // Strictly decreasing declaration IDs prove acyclicity. If any edge
        // breaks that order, check every edge of that relation together.
        let mut unordered = vec![false; self.hir.declarations.len()];
        let mut edges = Vec::new();
        let mut exclusive = vec![None; self.hir.declarations.len()];
        let mut held = HashMap::default();
        for (source, node) in self.ast.declarations() {
            if !matches!(node.kind, Decl::Entity { .. } | Decl::Prefab { .. }) {
                continue;
            }
            for index in self.hir.declarations[source.index()]
                .initial_entries
                .clone()
            {
                let entry = self.hir.initial_entries[index as usize];
                let StaticKey::Pair(relation, target) = entry.key else {
                    continue;
                };
                let Decl::Relation {
                    exclusive: one,
                    acyclic,
                    unique,
                    ..
                } = self.ast.declaration(relation).kind
                else {
                    unreachable!()
                };
                if one
                    && let Some((previous_source, previous)) =
                        exclusive[relation.index()].replace((source, entry.span))
                    && previous_source == source
                {
                    self.diagnostics.push(
                        Diagnostic::new(
                            "E316",
                            entry.span,
                            "exclusive relation has multiple initial targets",
                        )
                        .note(previous, "other target supplied here")
                        .note(node.span, "composition prepared here"),
                    );
                }
                if unique
                    && matches!(node.kind, Decl::Entity { .. })
                    && let Some((previous_source, previous)) =
                        held.insert((relation, target), (source, entry.span))
                    && previous_source != source
                {
                    self.diagnostics.push(
                        Diagnostic::new(
                            "E316",
                            entry.span,
                            "unique relation has two initial sources for one target",
                        )
                        .note(previous, "other source supplied here"),
                    );
                }
                if acyclic && matches!(node.kind, Decl::Entity { .. }) {
                    unordered[relation.index()] |= target.index() >= source.index();
                    edges.push((source, relation, target, entry.span));
                }
            }
        }

        let mut graph = HashMap::<_, Vec<_>>::default();
        let mut roots = Vec::new();
        for (source, relation, target, span) in edges {
            if unordered[relation.index()] {
                let children = graph.entry((relation, source)).or_insert_with(|| {
                    roots.push((relation, source));
                    Vec::new()
                });
                children.push(((relation, target), span));
            }
        }
        let mut visited = HashMap::default();
        let mut stack = Vec::new();
        for root in roots {
            if visited.contains_key(&root) {
                continue;
            }
            visited.insert(root, Visit::Active);
            stack.push((root, graph[&root].iter(), self.ast.declaration(root.1).span));
            while let Some((key, children, _)) = stack.last_mut() {
                if let Some(&(child, span)) = children.next() {
                    match visited.get(&child) {
                        Some(Visit::Active) => {
                            let mut error = Diagnostic::new(
                                "E316",
                                span,
                                "initial relation graph contains a cycle",
                            );
                            for &(key, _, entry) in stack.iter().rev() {
                                if key == child {
                                    break;
                                }
                                error = error.note(entry, "cycle passes through this pair");
                            }
                            self.diagnostics.push(error);
                        }
                        Some(Visit::Done) => {}
                        _ => {
                            if let Some(children) = graph.get(&child) {
                                visited.insert(child, Visit::Active);
                                stack.push((child, children.iter(), span));
                            } else {
                                visited.insert(child, Visit::Done);
                            }
                        }
                    }
                } else {
                    visited.insert(*key, Visit::Done);
                    stack.pop();
                }
            }
        }
    }
}

// Check folded values too, including prefab parameters and arithmetic. Offsets,
// shadow displacement and margins are signed. Color channels are already u8.
fn valid_ui_constant(hir: &Hir, component: &str, value: ConstantId) -> bool {
    fn fields(hir: &Hir, id: ConstantId) -> &[ConstantId] {
        let Constant::Record { fields, .. } = &hir.constants[id.index()] else {
            return &[];
        };
        &hir.constant_fields[fields.start as usize..fields.end as usize]
    }
    fn nonnegative(hir: &Hir, id: ConstantId) -> bool {
        match hir.constants[id.index()] {
            Constant::F32(x) => x.is_finite() && x >= 0.0,
            Constant::Record { .. } => fields(hir, id).iter().all(|&v| nonnegative(hir, v)),
            _ => true,
        }
    }
    let data = fields(hir, value);
    let valid = |i: usize| data.get(i).is_none_or(|&field| nonnegative(hir, field));
    match component {
        "UiSize" | "UiFlexItem" | "UiRadius" | "UiFont" => nonnegative(hir, value),
        "UiSpacing" => valid(1),
        "UiFlex" | "UiShadow" => valid(2),
        "UiBorder" => valid(0),
        "UiAppearance" => data.get(1).is_none_or(
            |v| matches!(hir.constants[v.index()], Constant::F32(x) if (0.0..=1.0).contains(&x)),
        ),
        _ => true,
    }
}
