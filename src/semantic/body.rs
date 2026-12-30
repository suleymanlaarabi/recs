use super::*;

pub(super) struct Loop {
    next: FlowId,
    exit: FlowId,
    scopes: usize,
    parallel: bool,
}

impl Checker<'_, '_> {
    /// Iterations may run together. One that writes a component buffer must be
    /// the only one to touch the element, so every use of a written buffer
    /// names the loop index itself.
    fn check_component_buffers(&mut self, index: LocalId, first: usize) {
        use crate::syntax::ast::Unary;
        let values = &self.hir.values[first..];
        // The buffers written by the body, by the local that holds the component.
        let buffer = |mut id: ValueId| {
            let mut found = None;
            let mut fields = Vec::new();
            loop {
                match self.hir.values[id.index()].operation {
                    Operation::Field(base, field) => {
                        fields.push(field);
                        id = base;
                    }
                    Operation::Index { base, .. } => {
                        if matches!(self.hir.values[base.index()].ty, Type::Buffer(_)) {
                            fields.clear();
                            found = Some(base);
                        }
                        id = base;
                    }
                    Operation::Local(local) => return found.map(|_| (local, fields)),
                    _ => return None,
                }
            }
        };
        let mut written = std::collections::HashSet::new();
        for flow in &self.hir.flows {
            if let Flow::Assign { target, .. } = flow.kind
                && target.index() >= first
            {
                written.extend(buffer(target));
            }
        }
        for value in values {
            if let Operation::Unary(Unary::BorrowMut, target) = value.operation {
                written.extend(buffer(target));
            }
        }
        if written.is_empty() {
            return;
        }
        let mut wrong = Vec::new();
        let mut used = std::collections::HashSet::new();
        for (at, value) in values.iter().enumerate() {
            let (base, own) = match value.operation {
                Operation::Index {
                    base, index: at, ..
                } => (
                    base,
                    matches!(self.hir.values[at.index()].operation, Operation::Local(l) if l == index),
                ),
                Operation::Buffer { base, .. } => (base, true),
                Operation::Field(base, _) => {
                    // A path that goes on is judged at its end.
                    used.insert(base);
                    continue;
                }
                _ => continue,
            };
            used.insert(base);
            if own || !matches!(self.hir.values[base.index()].ty, Type::Buffer(_)) {
                continue;
            }
            let mut path = Vec::new();
            let mut root = base;
            while let Operation::Field(parent, field) = self.hir.values[root.index()].operation {
                path.push(field);
                root = parent;
            }
            if let Operation::Local(local) = self.hir.values[root.index()].operation
                && written.contains(&(local, path))
            {
                wrong.push(self.hir.values[first + at].span);
            }
        }
        // The whole component must not reach a function or another place.
        for (at, value) in values.iter().enumerate() {
            if let Operation::Local(local) = value.operation
                && !used.contains(&ValueId((first + at) as u32))
                && written.iter().any(|(root, _)| *root == local)
            {
                wrong.push(value.span);
            }
        }
        for span in wrong {
            self.error(
                "E315",
                span,
                "a component buffer written by a parallel for loop is used only at the loop index",
            );
        }
    }

    pub(super) fn flow(&mut self, span: Span, kind: Flow) -> FlowId {
        let id = FlowId(self.hir.flows.len() as u32);
        self.hir.flows.push(Node { span, kind });
        id
    }

    pub(super) fn patch(&mut self, slot: FlowId, kind: Flow) {
        self.hir.flows[slot.index()].kind = kind;
    }

    pub(super) fn leaving(&mut self, span: Span, tail: FlowId, scopes: usize) -> FlowId {
        self.leaving_from(span, tail, self.scope.marks[scopes])
    }

    /// Leave the locals bound since the first `start` changes of the scope.
    pub(super) fn leaving_from(&mut self, span: Span, tail: FlowId, start: usize) -> FlowId {
        let end = self.scope.changes.len();
        if end == start {
            return tail;
        }
        self.flow(
            span,
            Flow::Leave {
                from: self.scope.point(end).unwrap(),
                until: self.scope.point(start),
                next: tail,
            },
        )
    }

    pub(super) fn system_rows(
        &mut self,
        span: Span,
        body: BlockId,
        query: ir::QueryId,
        locals: std::ops::Range<u32>,
        end: FlowId,
    ) -> FlowId {
        let next = self.flow(span, Flow::End);
        let row = self.flow(span, Flow::End);
        let cleanup = self.leaving(span, next, self.scope.marks.len() - 1);
        self.body_exit = Some((cleanup, self.scope.marks.len()));
        self.block(body, row, cleanup);
        self.patch(
            next,
            Flow::QueryNext {
                query,
                locals,
                row,
                end,
            },
        );
        self.flow(span, Flow::QueryStart { query, next })
    }

    pub(super) fn block(&mut self, id: BlockId, start: FlowId, end: FlowId) {
        self.scope.enter();
        self.block_in_scope(id, start, end);
        self.scope.leave();
    }

    fn block_in_scope(&mut self, id: BlockId, start: FlowId, end: FlowId) {
        self.filtered_block(id, None, start, end);
    }

    /// `filter`: what `where` asks, with the names of the row.
    fn filtered_block(&mut self, id: BlockId, filter: Option<ExprId>, start: FlowId, end: FlowId) {
        let block = *self.ast.block(id);
        let mut cursor = start;
        if let Some(filter) = filter {
            let scopes = self.scope.marks.len() - 1;
            cursor = self.keep_row(&[filter], cursor, end, scopes);
        }
        for &stmt in self.ast.instructions(block.kind) {
            let after = self.flow(self.ast.statement(stmt).span, Flow::End);
            self.statement(stmt, cursor, after);
            cursor = after;
        }
        let end = self.leaving(block.span, end, self.scope.marks.len() - 1);
        self.patch(cursor, Flow::Jump(end));
    }

    // A group is a chain of ordinary presence edges with one captured receiver.
    // Failed edges leave all earlier loans before entering the shared else block.
    fn group_presence(
        &mut self,
        source: ExprId,
        bindings: List<GroupBinding>,
        body: BlockId,
        yes: FlowId,
        no: FlowId,
        after: FlowId,
    ) -> Flow {
        let span = self.ast.expression(source).span;
        if self.initial != Initial::Runtime {
            self.world_read(span);
        }
        let receiver = self.owned(source, Some(Type::Entity), false);
        let bindings = self.ast.groups(bindings);
        self.scope.enter();
        let outer = self.scope.marks.len() - 1;
        let place = Place::Addressable {
            mutable: false,
            alias: false,
        };
        // The first user binding shadows this private local in the inner scope.
        let local = self.bind(
            Name {
                span,
                symbol: bindings[0].name.symbol,
            },
            Type::Entity,
            place,
            Origin::Owned,
        );
        let done = self.leaving(span, after, outer);
        self.scope.enter();
        let first = self.flow(span, Flow::End);
        let mut cursor = first;
        for (index, item) in bindings.iter().enumerate() {
            let at = item.component.span;
            if let Some(prior) = bindings[..index]
                .iter()
                .find(|b| b.component.symbol == item.component.symbol)
            {
                self.duplicate(at, prior.component.span);
            }
            let base = self.value(span, Type::Entity, place, Operation::Local(local));
            let value = if let Some(Key::Component(id)) =
                self.world_key(WorldKey::Component(item.component), true)
            {
                let mutable = !matches!(self.ast.declaration(id).kind, Decl::Projection { .. });
                self.value(
                    at,
                    Type::Record(id),
                    Place::Optional { mutable },
                    Operation::Access(base, Key::Component(id)),
                )
            } else {
                self.bad(at)
            };
            let fail = self.leaving(at, no, outer);
            let mutable = matches!(self.get(value).place, Place::Optional { mutable: true });
            let mutable = self.binding_mutability(item.borrow, mutable, true, item.name.span);
            let alias = self.bind(
                item.name,
                self.get(value).ty,
                Place::Addressable {
                    mutable,
                    alias: true,
                },
                Origin::Presence(value),
            );
            let next = if index + 1 == bindings.len() {
                yes
            } else {
                self.flow(at, Flow::End)
            };
            self.patch(
                cursor,
                Flow::Present {
                    value,
                    alias,
                    yes: next,
                    no: fail,
                },
            );
            cursor = next;
        }
        self.block_in_scope(body, yes, done);
        self.scope.leave();
        self.scope.leave();
        Flow::Bind(local, receiver, first)
    }

    /// Bind the scrutinee once, then test the arms in order. Each test is an
    /// equality, so the C compiler can form a jump table. When the arms cover
    /// every variant of an enum, the last arm needs no test.
    fn match_statement(
        &mut self,
        span: Span,
        binding: Name,
        scrutinee: ExprId,
        arms: List<Arm>,
        entity_dispatch: bool,
        after: FlowId,
    ) -> Flow {
        let value = self.scrutinee(scrutinee);
        let ty = self.get(value).ty;
        self.scope.enter();
        let local = self.bind(
            binding,
            ty,
            Place::Addressable {
                mutable: false,
                alias: false,
            },
            Origin::Owned,
        );
        let exit = self.leaving(span, after, self.scope.marks.len() - 1);
        let arms = self.ast.arms(arms);
        let (tests, exhaustive, wildcard) = self.match_patterns(
            span,
            ty,
            entity_dispatch,
            arms.iter().map(|arm| (arm.span, arm.patterns)),
        );
        let tests: Vec<_> = arms
            .iter()
            .zip(tests)
            .map(|(arm, (patterns, unconditional))| (arm, patterns, unconditional))
            .collect();
        // Without a wildcard, a failed last test leaves the match.
        let last = tests.len().saturating_sub(1);
        let mut next = self.flow(span, Flow::End);
        let first = next;
        for (index, (arm, patterns, unconditional)) in tests.into_iter().enumerate() {
            let start = self.flow(arm.span, Flow::End);
            self.block(arm.body, start, exit);
            if unconditional || (exhaustive && index == last && wildcard.is_none()) {
                self.patch(next, Flow::Jump(start));
                next = self.flow(span, Flow::End);
                break;
            }
            for pattern in patterns {
                let read = self.value(
                    self.get(pattern).span,
                    ty,
                    Place::Addressable {
                        mutable: false,
                        alias: false,
                    },
                    Operation::Local(local),
                );
                let span = self.get(pattern).span;
                let condition = self.value(
                    span,
                    Type::Bool,
                    Place::Owned,
                    Operation::Binary(Binary::Equal, read, pattern),
                );
                let no = self.flow(span, Flow::End);
                self.patch(
                    next,
                    Flow::Branch {
                        condition,
                        yes: start,
                        no,
                    },
                );
                next = no;
            }
        }
        self.patch(next, Flow::Jump(exit));
        self.scope.leave();
        Flow::Bind(local, value, first)
    }

    /// The value that the arms test. A machine gives its variant.
    pub(super) fn scrutinee(&mut self, id: ExprId) -> ValueId {
        if let Some(Type::Record(owner)) = self.place_type(id)
            && let Some(state) = self.ast.machine_state
            && let Some(&index) = self.members.get(&(owner, state))
        {
            let base = self.expression(id, None);
            self.readable(base);
            let span = self.get(base).span;
            let ty = self.hir.fields[index as usize].ty;
            let mutable = false;
            let place = Place::Addressable {
                mutable,
                alias: false,
            };
            return self.value(span, ty, place, Operation::Field(base, FieldId(index)));
        }
        self.owned(id, None, false)
    }

    /// Resolve the patterns of each arm against the scrutinee type. Report
    /// unreachable arms, duplicates and missing variants. Returns the tested
    /// values of each arm and whether it is unconditional, whether the enum
    /// arms are exhaustive, and the first wildcard.
    pub(super) fn match_patterns(
        &mut self,
        span: Span,
        ty: Type,
        entity_dispatch: bool,
        arms: impl Iterator<Item = (Span, List<Pattern>)>,
    ) -> (Vec<(Vec<ValueId>, bool)>, bool, Option<Span>) {
        let variants = match ty {
            Type::Enum(id) => Some((id, self.hir.declarations[id.index()].variants.len())),
            Type::Entity if entity_dispatch => None,
            Type::Int { .. } | Type::Bool | Type::Error => None,
            _ => {
                let label = self.type_label(ty).into_owned();
                self.error("E346", span, format!("cannot match on {label}"));
                None
            }
        };
        let mut covered = vec![false; variants.map_or(0, |(_, count)| count)];
        let mut wildcard = None;
        let mut tests = Vec::new();
        for (arm_span, arm_patterns) in arms {
            if let Some(previous) = wildcard {
                self.diagnostics.push(
                    Diagnostic::new("E346", arm_span, "this arm is unreachable")
                        .note(previous, "the wildcard arm above matches every value"),
                );
            }
            let mut patterns = Vec::new();
            for &pattern in self.ast.patterns(arm_patterns) {
                match pattern {
                    Pattern::Wildcard(span) => {
                        wildcard.get_or_insert(span);
                        patterns.clear();
                        break;
                    }
                    Pattern::Variant(name) => {
                        let Some((id, _)) = variants else {
                            if ty != Type::Error {
                                self.error(
                                    "E346",
                                    name.span,
                                    "a bare variant needs an enum value; write a literal",
                                );
                            }
                            continue;
                        };
                        let Some(&index) = self.members.get(&(id, name.symbol)) else {
                            let label = self.type_label(ty).into_owned();
                            self.error("E308", name.span, format!("unknown variant of {label}"));
                            continue;
                        };
                        if std::mem::replace(&mut covered[index as usize], true) {
                            self.error("E346", name.span, "this variant is already matched");
                        }
                        let literal = self.value(
                            name.span,
                            ty,
                            Place::Owned,
                            Operation::Literal(Constant::Int(index.into())),
                        );
                        patterns.push(literal);
                    }
                    Pattern::Value(expr) => {
                        let value = self.owned(expr, Some(ty), false);
                        let node = self.get(value);
                        if let Operation::Literal(Constant::Int(index)) = node.operation
                            && variants.is_some()
                            && node.ty == ty
                            && let Some(done) = usize::try_from(index)
                                .ok()
                                .and_then(|index| covered.get_mut(index))
                            && std::mem::replace(done, true)
                        {
                            let span = self.get(value).span;
                            self.error("E346", span, "this variant is already matched");
                        }
                        patterns.push(value);
                    }
                }
            }
            tests.push((patterns, wildcard.is_some()));
        }
        let exhaustive = variants.is_some() && covered.iter().all(|&done| done);
        if !entity_dispatch && wildcard.is_none() && !exhaustive && ty != Type::Error {
            let message = match variants {
                Some((id, _)) => {
                    let missing: Vec<_> = covered
                        .iter()
                        .enumerate()
                        .filter(|&(_, &done)| !done)
                        .map(|(index, _)| self.hir.variant_name(id, index as i128))
                        .collect();
                    format!(
                        "the arms do not cover {}; add them or a `_` arm",
                        missing.join(", ")
                    )
                }
                None => "the arms do not cover every value; add a `_` arm".to_owned(),
            };
            self.error("E346", span, message);
        }
        (tests, exhaustive, wildcard)
    }

    /// `place += value` on a struct calls its `+` operator. The place is a
    /// path without effects, so reading it again observes the same value.
    /// `s.value = x` where `s` is a `place T` calls the function that writes it.
    fn assign_place(
        &mut self,
        span: Span,
        target: ExprId,
        op: Assign,
        value: ExprId,
        after: FlowId,
    ) -> Option<Flow> {
        let Expr::Member { base, field } = self.ast.expression(target).kind else {
            return None;
        };
        if self.ast.places.is_empty() || self.spelling(field) != "value" {
            return None;
        }
        let place = self.expression(base, None);
        let ty = self.place_functions(self.get(place).ty)?;
        let (get, set) = (self.find(ty.get)?, self.find(ty.set)?);
        let element = self.result(get);
        let value = if matches!(op, Assign::Set) {
            self.owned(value, Some(element), true)
        } else {
            if !self.pure_place(base) {
                self.error(
                    "E344",
                    span,
                    "a compound update needs a place in a plain variable or field",
                );
            }
            let current = self.expression(target, None);
            let binary = update_operator(op);
            if matches!(element, Type::Record(_)) {
                self.binary_operator(span, binary, current, value, None)
            } else {
                if !(if op.is_bitwise() {
                    element.is_integer()
                } else {
                    element.is_numeric()
                }) {
                    self.error("E305", span, "this type has no such compound assignment");
                }
                let value = self.owned(value, Some(element), true);
                self.value(
                    span,
                    element,
                    Place::Owned,
                    Operation::Binary(binary, current, value),
                )
            }
        };
        let call = self.call_operator(span, set, &[place, value]);
        Some(Flow::Evaluate(call, after))
    }

    fn record_update(
        &mut self,
        span: Span,
        place: ExprId,
        target: ValueId,
        op: Assign,
        value: ExprId,
        after: FlowId,
    ) -> Flow {
        if !self.pure_place(place) {
            self.error(
                "E344",
                span,
                "a compound struct update needs a plain variable, field or global",
            );
        }
        let binary = update_operator(op);
        let current = self.expression(place, None);
        let result = self.binary_operator(span, binary, current, value, None);
        let (ty, actual) = (self.get(target).ty, self.get(result));
        self.require(actual.span, actual.ty, ty);
        Flow::Assign {
            target,
            op: Assign::Set,
            value: result,
            next: after,
        }
    }

    pub(super) fn pure_place(&self, id: ExprId) -> bool {
        match self.ast.expression(id).kind {
            Expr::Name(_) => true,
            Expr::Group(inner) | Expr::Member { base: inner, .. } => self.pure_place(inner),
            _ => false,
        }
    }

    /// A buffer variable starts empty.
    fn empty_buffer(&mut self, ty: TypeRef, value: ExprId) -> ValueId {
        let node = self.ast.expression(value);
        if !matches!(node.kind, Expr::Array(items) if self.ast.args(items).is_empty()) {
            self.error("E304", node.span, "a buffer must start with []");
        }
        let element = self.value_type_ref(ty, false);
        let ty = self.plain_buffer(ty.span, element);
        if ty == Type::Error {
            return self.bad(node.span);
        }
        self.value(
            node.span,
            ty,
            Place::Owned,
            Operation::Literal(Constant::EmptyBuffer),
        )
    }

    /// Whether a lone name after `in` is a variable and not a query.
    pub(super) fn names_elements(&self, name: Name) -> bool {
        self.scope.get(name.symbol).is_some()
            || self
                .find(name)
                .is_some_and(|id| matches!(self.ast.declaration(id).kind, Decl::Global { .. }))
    }

    /// `for item in items` and `for i, item in items`: the item is the element
    /// at a hidden index, not a copy.
    fn each(
        &mut self,
        span: Span,
        terms: List<QueryTerm>,
        source: ExprId,
        filter: Option<ExprId>,
        body: BlockId,
        after: FlowId,
    ) -> Flow {
        let base = self.expression(source, None);
        let input = self.get(base);
        let (ty, at, place) = (input.ty, input.span, input.place);
        let mut names = Vec::new();
        for term in self.ast.terms(terms) {
            match term.selector {
                Selector::Name(name) if term.binding.is_none() => names.push((name, term.borrow)),
                _ => self.error("E207", term.span, "a loop over elements takes plain names"),
            }
        }
        let (index, (item, borrow)) = match names[..] {
            [item] => (None, item),
            [(index, None), item] => (Some(index), item),
            _ => {
                self.error(
                    "E207",
                    span,
                    "write for item in items or for i, item in items",
                );
                return Flow::Jump(after);
            }
        };
        let end = match ty {
            Type::Error => return Flow::Jump(after),
            _ if !self.repeatable(base) => {
                self.error(
                    "E306",
                    at,
                    "a loop needs a variable or a field here: name the value first with let or if let",
                );
                return Flow::Jump(after);
            }
            Type::Buffer(_) => Operation::Buffer {
                base,
                op: crate::ir::BufferOp::Count,
                arguments: [None; 2],
            },
            Type::Array(id) if self.hir.arrays[id.index()].index.is_none() => {
                let length = self.hir.arrays[id.index()].length;
                Operation::Literal(Constant::Int(length.into()))
            }
            _ => {
                let label = self.type_label(ty).into_owned();
                self.error("E305", at, format!("a loop cannot go through {label}"));
                return Flow::Jump(after);
            }
        };
        let end = self.value(at, U32, Place::Owned, end);
        let mutable = borrow.is_some_and(|mode| matches!(mode, PassMode::Exclusive));
        if mutable && !matches!(place, Place::Addressable { mutable: true, .. }) {
            self.error("E306", at, "expected a mutable place");
        }
        let zero = self.value(at, U32, Place::Owned, Operation::Literal(Constant::Int(0)));
        self.iterated.push(base);
        let flow = self.counted(
            span,
            index.unwrap_or(item),
            Some((index.map(|_| item), base, mutable)),
            zero,
            end,
            (filter, body),
            after,
        );
        self.iterated.pop();
        flow
    }

    /// Run `body` with `index` from `start` to `end`, which are read once.
    /// `element` is the name of the element when it is not `index` itself, what
    /// holds it, and whether the body can write it.
    #[allow(clippy::too_many_arguments)]
    fn counted(
        &mut self,
        span: Span,
        index: Name,
        element: Option<(Option<Name>, ValueId, bool)>,
        start: ValueId,
        end: ValueId,
        (filter, body): (Option<ExprId>, BlockId),
        after: FlowId,
    ) -> Flow {
        let fixed = Place::Addressable {
            mutable: false,
            alias: false,
        };
        let moving = Place::Addressable {
            mutable: true,
            alias: false,
        };
        let scopes = self.scope.marks.len();
        self.scope.enter();
        let [cursor, limit] = [moving, fixed].map(|place| {
            let id = LocalId(self.hir.locals.len() as u32);
            self.hir.locals.push(Local {
                previous: None,
                ty: U32,
                place,
                span: index.span,
                origin: Origin::Owned,
            });
            self.install_hidden(index.symbol, id);
            id
        });
        let exit = self.leaving(span, after, scopes);
        self.scope.enter();
        let local = self.bind(index, U32, fixed, Origin::Owned);
        if element.is_none_or(|(item, ..)| item.is_some()) {
            self.scope.counters.insert(local);
        }
        let row = self.flow(span, Flow::End);
        let mut first = self.flow(span, Flow::End);
        let value = self.value(index.span, U32, moving, Operation::Local(cursor));
        self.patch(row, Flow::Bind(local, value, first));
        if let Some((name, base, mutable)) = element {
            let holder = if let Some(name) = name {
                let holder = self.bind(name, U32, fixed, Origin::Owned);
                let value = self.value(name.span, U32, fixed, Operation::Local(local));
                let next = self.flow(span, Flow::End);
                self.patch(first, Flow::Bind(holder, value, next));
                first = next;
                holder
            } else {
                local
            };
            self.scope.elements.insert(holder, (base, mutable));
        }
        let header = self.flow(span, Flow::End);
        let target = self.value(index.span, U32, moving, Operation::Local(cursor));
        let one = self.value(
            index.span,
            U32,
            Place::Owned,
            Operation::Literal(Constant::Int(1)),
        );
        let increment = self.flow(
            index.span,
            Flow::Assign {
                target,
                op: Assign::Add,
                value: one,
                next: header,
            },
        );
        self.loops.push(Loop {
            next: increment,
            exit,
            scopes: scopes + 1,
            parallel: false,
        });
        self.filtered_block(body, filter, first, increment);
        self.loops.pop();
        self.scope.leave();
        self.scope.leave();
        let left = self.value(index.span, U32, moving, Operation::Local(cursor));
        let right = self.value(index.span, U32, fixed, Operation::Local(limit));
        let condition = self.value(
            index.span,
            Type::Bool,
            Place::Owned,
            Operation::Binary(Binary::Less, left, right),
        );
        self.patch(
            header,
            Flow::Branch {
                condition,
                yes: row,
                no: exit,
            },
        );
        let second = self.flow(span, Flow::Bind(limit, end, header));
        Flow::Bind(cursor, start, second)
    }

    // Each alias holds the same immutable row. Name resolution projects
    // column aliases through it, preserving ordinary indexing and loan rules.
    fn bind_dense(
        &mut self,
        query: QueryId,
        locals: &std::ops::Range<u32>,
        dense: Vec<(Name, Name)>,
        span: Span,
        mut start: FlowId,
    ) -> FlowId {
        let source = locals
            .clone()
            .next()
            .map(|i| self.hir.local_lists[i as usize])
            .filter(|id| self.hir.locals[id.index()].ty == Type::Entity);
        if let Some(source) = source
            && let Some(columns) = self.hir.query_locals.get(&query.index()).cloned()
        {
            let mut first = None;
            for (alias, field) in dense {
                let column = columns.clone().map(|i| DeclId::from_index(i as usize)).find(|&id| {
                    matches!(self.ast.declaration(id).kind, Decl::QueryLocal { name, .. } if name.symbol == field.symbol)
                });
                if column.is_none() && self.spelling(field) != "index" {
                    self.error("E308", field.span, "expected index or a query local");
                    continue;
                }
                let place = Place::Addressable {
                    mutable: false,
                    alias: false,
                };
                let row = self.bind(alias, U32, place, Origin::Owned);
                if let Some(column) = column {
                    self.scope.columns.insert(row, column);
                }
                let value = if let Some(id) = first {
                    self.value(alias.span, U32, place, Operation::Local(id))
                } else {
                    first = Some(row);
                    let entity = self.value(
                        alias.span,
                        Type::Entity,
                        self.hir.locals[source.index()].place,
                        Operation::Local(source),
                    );
                    self.value(
                        alias.span,
                        U32,
                        Place::Owned,
                        Operation::QueryIndex { query, entity },
                    )
                };
                let next = self.flow(span, Flow::End);
                self.patch(start, Flow::Bind(row, value, next));
                start = next;
            }
        } else {
            self.error(
                "E306",
                span,
                "dense bindings require a query with an entity binding and locals",
            );
        }
        start
    }

    fn statement(&mut self, id: StmtId, at: FlowId, after: FlowId) {
        let node = *self.ast.statement(id);
        let span = node.span;
        self.hir.flows[at.index()].span = span;
        let elements = match node.kind {
            Stmt::For {
                source: Some(source),
                query,
                ..
            } if query.is_none_or(|name| self.names_elements(name)) => Some(source),
            _ => None,
        };
        let hoisted = self.searches_in(node.kind);
        let (mut at, mut after) = (at, after);
        let scoped = !hoisted.is_empty() && !matches!(node.kind, Stmt::Bind { .. });
        if scoped {
            self.scope.enter();
        }
        for search in hoisted {
            at = self.hoist(search, at);
        }
        if scoped {
            after = self.leaving(span, after, self.scope.marks.len() - 1);
        }
        if self.initial == Initial::Function
            && elements.is_none()
            && matches!(
                node.kind,
                Stmt::For { .. }
                    | Stmt::Emit { .. }
                    | Stmt::Transition { .. }
                    | Stmt::Despawn(_)
                    | Stmt::Stop
            )
        {
            self.world_read(span);
        }
        let op = match node.kind {
            Stmt::Block(block) => {
                let start = self.flow(span, Flow::End);
                self.block(block, start, after);
                Flow::Jump(start)
            }
            Stmt::Bind {
                mutable,
                name,
                ty,
                value,
            } => {
                let value = match ty {
                    Some(ty) if ty.buffer => {
                        if !mutable {
                            self.error("E304", ty.span, "a buffer variable needs mut");
                        }
                        self.empty_buffer(ty, value)
                    }
                    ty => {
                        let ty = ty.map(|ty| self.type_ref(ty, false));
                        self.owned(value, ty, true)
                    }
                };
                let local = self.bind(
                    name,
                    self.get(value).ty,
                    Place::Addressable {
                        mutable,
                        alias: false,
                    },
                    Origin::Owned,
                );
                Flow::Bind(local, value, after)
            }
            Stmt::Assign {
                target: place,
                op,
                value,
            } => {
                if let Some(flow) = self.assign_place(span, place, op, value, after) {
                    self.patch(at, flow);
                    if scoped {
                        self.scope.leave();
                    }
                    return;
                }
                let target = self.expression(place, None);
                self.writable(target);
                let ty = self.get(target).ty;
                if !matches!(op, Assign::Set) && matches!(ty, Type::Record(_)) {
                    self.record_update(span, place, target, op, value, after)
                } else {
                    let value = self.owned(value, Some(ty), true);
                    if !matches!(op, Assign::Set) && ty != Type::Error {
                        if op.is_bitwise() && !ty.is_integer() {
                            self.error(
                                "E305",
                                span,
                                "bitwise compound assignment needs integer operands",
                            );
                        } else if !op.is_bitwise()
                            && !ty.is_numeric()
                            && !(ty.is_simd()
                                && matches!(
                                    op,
                                    Assign::Add
                                        | Assign::Subtract
                                        | Assign::Multiply
                                        | Assign::Divide
                                ))
                        {
                            self.error("E305", span, "compound assignment needs numeric operands");
                        }
                    }
                    Flow::Assign {
                        target,
                        op,
                        value,
                        next: after,
                    }
                }
            }
            Stmt::Expr(expr) => Flow::Evaluate(self.owned(expr, None, false), after),
            Stmt::If {
                condition,
                body,
                alternative,
            } => {
                let yes = self.flow(span, Flow::End);
                let no = alternative.map_or(after, |_| self.flow(span, Flow::End));
                let branch = match condition {
                    Condition::First { .. } | Condition::Chain(_) | Condition::View { .. } => {
                        self.scope.enter();
                        let outer = self.scope.changes.len();
                        let start = self.flow(span, Flow::End);
                        let found = self.meet(condition, start, no, outer);
                        self.patch(yes, Flow::Jump(after));
                        self.block_in_scope(body, found, yes);
                        self.scope.leave();
                        Flow::Jump(start)
                    }
                    Condition::Value(expr) => {
                        let condition = self.owned(expr, Some(Type::Bool), false);
                        self.block(body, yes, after);
                        Flow::Branch { condition, yes, no }
                    }
                    Condition::Group { source, bindings } => {
                        self.group_presence(source, bindings, body, yes, no, after)
                    }
                    Condition::Let {
                        binding,
                        borrow,
                        value,
                    } => {
                        let value = self.expression(value, None);
                        let input = self.get(value);
                        let mutable = match input.place {
                            Place::Optional { mutable } => mutable,
                            _ => {
                                if input.ty != Type::Error {
                                    self.error(
                                        "E306",
                                        input.span,
                                        "if let requires an optional access or binding",
                                    );
                                }
                                false
                            }
                        };
                        let ty = self.get(value).ty;
                        let mutable = self.binding_mutability(
                            borrow,
                            mutable,
                            ty != Type::Entity,
                            binding.span,
                        );
                        self.scope.enter();
                        let alias = self.bind(
                            binding,
                            ty,
                            Place::Addressable {
                                mutable,
                                alias: ty != Type::Entity,
                            },
                            Origin::Presence(value),
                        );
                        self.block_in_scope(body, yes, after);
                        self.scope.leave();
                        Flow::Present {
                            value,
                            alias,
                            yes,
                            no,
                        }
                    }
                };
                match alternative {
                    Some(Else::Block(block)) => self.block(block, no, after),
                    Some(Else::If(stmt)) => self.statement(stmt, no, after),
                    None => {}
                };
                branch
            }
            Stmt::Match {
                binding,
                scrutinee,
                arms,
                entity_dispatch,
            } => self.match_statement(span, binding, scrutinee, arms, entity_dispatch, after),
            Stmt::Unless {
                condition,
                otherwise,
            } => {
                if !self.leaves(otherwise) {
                    self.diagnostics.push(
                        Diagnostic::new(
                            "E310",
                            self.ast.block(otherwise).span,
                            "the else block of a let must leave the scope",
                        )
                        .help("end it with return, continue or break"),
                    );
                }
                let no = self.flow(span, Flow::End);
                self.block(otherwise, no, after);
                let start = self.flow(span, Flow::End);
                let until = self.scope.changes.len();
                let found = self.meet(condition, start, no, until);
                self.patch(found, Flow::Jump(after));
                Flow::Jump(start)
            }
            Stmt::While { condition, body } => {
                let condition = self.owned(condition, Some(Type::Bool), false);
                let yes = self.flow(span, Flow::End);
                self.loops.push(Loop {
                    next: at,
                    exit: after,
                    scopes: self.scope.marks.len(),
                    parallel: false,
                });
                self.block(body, yes, at);
                self.loops.pop();
                Flow::Branch {
                    condition,
                    yes,
                    no: after,
                }
            }
            Stmt::ParallelFor {
                partition,
                index,
                start,
                end,
                body,
            } => {
                let start = self.owned(start, Some(U32), false);
                let sv = self.get(start);
                self.require(sv.span, sv.ty, U32);
                let end = self.owned(end, Some(U32), false);
                let ev = self.get(end);
                self.require(ev.span, ev.ty, U32);
                if self.parallel_depth > 0 {
                    self.error("E315", span, "parallel loops cannot nest");
                }
                let partition = partition.map(|args| args.map(|arg| self.typed(arg, None)));
                if let Some(args) = partition
                    && self.hir.partition_shape(args).is_none()
                {
                    self.error("E315",span,"partition requires distinct global buffers of [u32; W], u32 and destination elements");
                }
                let outer_scopes = self.scope.marks.len();
                self.scope.enter();
                let index_local = self.bind(
                    index,
                    U32,
                    Place::Addressable {
                        mutable: false,
                        alias: false,
                    },
                    Origin::Owned,
                );
                self.scope.counters.insert(index_local);
                let body_start = self.flow(span, Flow::End);
                let body_done = self.flow(span, Flow::ParallelEnd);
                let body_leave = self.leaving(span, body_done, outer_scopes);
                let old_floor = self.parallel_local_floor;
                self.parallel_local_floor = self.hir.locals.len();
                self.parallel_depth += 1;
                self.parallel_index = Some(index_local);
                let first_value = self.hir.values.len();
                self.loops.push(Loop {
                    next: body_leave,
                    exit: body_leave,
                    scopes: self.scope.marks.len(),
                    parallel: true,
                });
                self.block(body, body_start, body_leave);
                self.loops.pop();
                self.parallel_depth -= 1;
                self.check_component_buffers(index_local, first_value);
                self.parallel_local_floor = old_floor;
                self.scope.leave();
                Flow::ParallelFor {
                    partition,
                    index: index_local,
                    start,
                    end,
                    body: body_start,
                    next: after,
                }
            }
            Stmt::Range {
                index,
                start,
                end,
                body,
            } => {
                let start = self.owned(start, Some(U32), false);
                let end = self.owned(end, Some(U32), false);
                self.counted(span, index, None, start, end, (None, body), after)
            }
            Stmt::For {
                terms,
                filter,
                body,
                ..
            } if let Some(source) = elements => self.each(span, terms, source, filter, body, after),
            Stmt::For {
                terms,
                query: None,
                filter,
                body,
                ..
            } if self.chosen(self.ast.terms(terms)) => self.rows(
                span,
                self.ast.terms(terms),
                filter,
                after,
                |checker, start, next, end, scopes| {
                    checker.loops.push(Loop {
                        next,
                        exit: end,
                        scopes,
                        parallel: false,
                    });
                    checker.block_in_scope(body, start, next);
                    checker.loops.pop();
                },
            ),
            Stmt::For {
                terms,
                query,
                filter,
                body,
                ..
            } => {
                let mut scopes = self.scope.marks.len();
                self.scope.enter();
                let mut ordinal = None;
                let mut dense = Vec::new();
                let mut end = after;
                let (query, locals, lookups) = match query {
                    Some(name) => {
                        let id = self.expect_decl(name, "a named query", |kind| {
                            matches!(kind, Decl::Query { .. })
                        });
                        let Some(query) = id.and_then(|id| self.hir.declarations[id.index()].query)
                        else {
                            self.scope.leave();
                            self.patch(at, Flow::Jump(after));
                            return;
                        };
                        let mut names: Vec<_> = self
                            .ast
                            .terms(terms)
                            .iter()
                            .filter_map(|term| match term.selector {
                                Selector::Name(name) => {
                                    if let Some(alias) = term.binding {
                                        dense.push((alias, name));
                                        None
                                    } else {
                                        Some((name, term.borrow))
                                    }
                                }
                                _ => None,
                            })
                            .collect();
                        let bindings = self.hir.queries[query.index()].bindings.len();
                        if names.len() == bindings + 1 {
                            let (name, borrow) = names.remove(0);
                            if borrow.is_some() {
                                self.error("E306", name.span, "a row index cannot be a borrow");
                            }
                            let counter = LocalId(self.hir.locals.len() as u32);
                            self.hir.locals.push(Local {
                                previous: None,
                                ty: U32,
                                place: Place::Addressable {
                                    mutable: true,
                                    alias: false,
                                },
                                span: name.span,
                                origin: Origin::Owned,
                            });
                            self.install_hidden(name.symbol, counter);
                            end = self.leaving(span, after, scopes);
                            scopes += 1;
                            self.scope.enter();
                            ordinal = Some((name, counter));
                        } else {
                            self.arity(name.span, names.len(), bindings);
                        }
                        let (locals, lookups) = self.bind_query_modes(query, names);
                        (query, locals, lookups)
                    }
                    None => {
                        let (query, names) = self.query_with_names(self.ast.terms(terms), false);
                        let (locals, lookups) = self.bind_query(query, names);
                        (query, locals, lookups)
                    }
                };
                let next = self.flow(span, Flow::End);
                let row = self.flow(span, Flow::End);
                self.loops.push(Loop {
                    next,
                    exit: end,
                    scopes,
                    parallel: false,
                });
                let start = if let Some((name, counter)) = ordinal {
                    let index = self.bind(
                        name,
                        U32,
                        Place::Addressable {
                            mutable: false,
                            alias: false,
                        },
                        Origin::Owned,
                    );
                    self.scope.counters.insert(index);
                    let value = self.value(
                        name.span,
                        U32,
                        self.hir.locals[counter.index()].place,
                        Operation::Local(counter),
                    );
                    let increment = self.flow(name.span, Flow::End);
                    let start = self.flow(span, Flow::End);
                    let one = self.value(
                        name.span,
                        U32,
                        Place::Owned,
                        Operation::Literal(Constant::Int(1)),
                    );
                    self.patch(
                        increment,
                        Flow::Assign {
                            target: value,
                            op: Assign::Add,
                            value: one,
                            next: start,
                        },
                    );
                    self.patch(row, Flow::Bind(index, value, increment));
                    start
                } else {
                    row
                };
                let mut start = start;
                if !dense.is_empty() {
                    start = self.bind_dense(query, &locals, dense, span, start);
                }
                start = self.skip_absent(span, lookups, start, next, scopes);
                self.filtered_block(body, filter, start, next);
                self.scope.leave();
                self.loops.pop();
                self.patch(
                    next,
                    Flow::QueryNext {
                        query,
                        locals,
                        row,
                        end,
                    },
                );
                let start = Flow::QueryStart { query, next };
                if let Some((name, counter)) = ordinal {
                    self.scope.leave();
                    let zero = self.value(
                        name.span,
                        U32,
                        Place::Owned,
                        Operation::Literal(Constant::Int(0)),
                    );
                    let start = self.flow(span, start);
                    Flow::Bind(counter, zero, start)
                } else {
                    start
                }
            }
            Stmt::Break | Stmt::Continue => {
                if let Some(frame) = self.loops.last() {
                    if matches!(node.kind, Stmt::Break) && frame.parallel {
                        self.error("E310", span, "cannot break out of a parallel for loop");
                        Flow::Jump(after)
                    } else {
                        let to = if matches!(node.kind, Stmt::Break) {
                            frame.exit
                        } else {
                            frame.next
                        };
                        Flow::Jump(self.leaving(span, to, frame.scopes))
                    }
                } else {
                    self.error("E310", span, "loop control outside a loop");
                    Flow::Jump(after)
                }
            }
            Stmt::Return(None)
                if self.function.is_none()
                    && self.parallel_depth == 0
                    && let Some((exit, scopes)) = self.body_exit =>
            {
                Flow::Jump(self.leaving(span, exit, scopes))
            }
            Stmt::Return(expr) => {
                if self.parallel_depth > 0 {
                    self.error(
                        "E310",
                        span,
                        "cannot return from inside a parallel for loop",
                    );
                }
                if self.function.is_none() {
                    self.error("E310", span, "return outside a function");
                }
                let value = if let Some(expr) = expr
                    && self.function.is_some()
                    && self.returns.is_none()
                    && matches!(
                        self.ast.expression(expr).kind,
                        Expr::Number(Number::Integer | Number::Decimal)
                    ) {
                    let slot = self.bad(self.ast.expression(expr).span);
                    self.pending_returns.push((slot, expr));
                    Some(slot)
                } else {
                    let value = expr.map(|expr| self.owned(expr, self.returns, true));
                    let ty = value.map_or(Type::Unit, |value| self.get(value).ty);
                    if let Some(expected) = self.returns {
                        self.require(span, ty, expected);
                    } else {
                        self.returns = Some(ty);
                    }
                    value
                };
                Flow::Return(value, self.scope.point(self.scope.changes.len()))
            }
            Stmt::Emit { event, args } => {
                if self.parallel_depth > 0 {
                    self.error("E315", span, "emit is forbidden inside a parallel for loop");
                }
                if let Some(id) =
                    self.expect_decl(event, "an event", |kind| matches!(kind, Decl::Event { .. }))
                {
                    let args = self.ast.args(args);
                    let fields = self.hir.declarations[id.index()].fields.clone();
                    self.arity(event.span, args.len(), fields.len());
                    let mut values = Vec::with_capacity(args.len());
                    for (&arg, field) in args.iter().zip(fields) {
                        values.push(self.owned(
                            arg,
                            Some(self.hir.fields[field as usize].ty),
                            true,
                        ));
                    }
                    Flow::Emit(id, self.operands(values), after)
                } else {
                    Flow::Jump(after)
                }
            }
            Stmt::Transition { state, variant } => {
                if self.parallel_depth > 0 {
                    self.error(
                        "E315",
                        span,
                        "transition is forbidden inside a parallel for loop",
                    );
                }
                if let Some((state, index)) = self.state_variant(state, variant) {
                    Flow::Transition(state, index, after)
                } else {
                    Flow::Jump(after)
                }
            }
            Stmt::Despawn(entity) => {
                if self.parallel_depth > 0 {
                    self.error(
                        "E315",
                        span,
                        "despawn is forbidden inside a parallel for loop",
                    );
                }
                Flow::Despawn(self.owned(entity, Some(Type::Entity), false), after)
            }
            Stmt::Stop => {
                if self.parallel_depth > 0 {
                    self.error("E315", span, "stop is forbidden inside a parallel for loop");
                }
                Flow::Stop(after)
            }
        };
        self.patch(at, op);
        if scoped {
            self.scope.leave();
        }
    }

    pub(super) fn finish_returns(&mut self) {
        let mut cursor = self.return_floor;
        while cursor < self.pending_returns.len() {
            let (slot, expr) = self.pending_returns[cursor];
            let node = self.ast.expression(expr);
            let Expr::Number(number) = node.kind else {
                unreachable!()
            };
            let literal = self.number_data(node.span, number, self.returns, false);
            if let Some(ty) = self.returns {
                self.require(node.span, literal.ty, ty);
            }
            if self.returns.is_none() {
                self.returns = Some(literal.ty);
            }
            self.hir.values[slot.index()] = literal;
            cursor += 1;
        }
        self.pending_returns.truncate(self.return_floor);
    }

    pub(super) fn state_variant(&mut self, state: Name, variant: Name) -> Option<(DeclId, u32)> {
        let state = self.expect_decl(state, "a state machine", |kind| {
            matches!(kind, Decl::State { .. })
        })?;
        self.variant(state, variant).map(|index| (state, index))
    }
}

/// The operator of `a op= b`.
fn update_operator(op: Assign) -> Binary {
    match op {
        Assign::Add => Binary::Add,
        Assign::Subtract => Binary::Subtract,
        Assign::Multiply => Binary::Multiply,
        Assign::Divide => Binary::Divide,
        Assign::Remainder => Binary::Remainder,
        Assign::BitAnd => Binary::BitAnd,
        Assign::BitOr => Binary::BitOr,
        Assign::BitXor => Binary::BitXor,
        Assign::Shl => Binary::Shl,
        Assign::Shr => Binary::Shr,
        Assign::Set => unreachable!(),
    }
}
