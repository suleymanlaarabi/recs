//! Rows chosen by the program: targets computed before a loop, `where`,
//! `first`, `any`, `count`, and the conditions that bind what they find.
use super::*;

const FIXED: Place = Place::Addressable {
    mutable: false,
    alias: false,
};
const MOVING: Place = Place::Addressable {
    mutable: true,
    alias: false,
};

/// A term of a sought row, read from its source.
enum Part {
    /// The row needs this component or pair.
    Present(ValueId, bool),
    Absent(ValueId),
}

impl Checker<'_, '_> {
    /// A name that no program can write.
    fn hidden(&self, span: Span) -> Name {
        Name {
            symbol: Symbol::from_index(self.ast.symbol_count()),
            span,
        }
    }

    fn hidden_local(&mut self, span: Span, ty: Type, place: Place) -> LocalId {
        let name = self.hidden(span);
        self.bind(name, ty, place, Origin::Owned)
    }

    fn read_local(&mut self, span: Span, local: LocalId) -> ValueId {
        let info = self.hir.locals[local.index()];
        self.value(span, info.ty, info.place, Operation::Local(local))
    }

    fn alias(&mut self, name: Name, ty: Type, mutable: bool, value: ValueId) -> LocalId {
        self.bind(
            name,
            ty,
            Place::Addressable {
                mutable,
                alias: true,
            },
            Origin::Presence(value),
        )
    }

    fn literal(&mut self, span: Span, ty: Type, value: Constant) -> ValueId {
        self.value(span, ty, Place::Owned, Operation::Literal(value))
    }

    fn step(&mut self, span: Span, at: &mut FlowId, make: impl FnOnce(FlowId) -> Flow) {
        let next = self.flow(span, Flow::End);
        self.patch(*at, make(next));
        *at = next;
    }

    fn assign(&mut self, span: Span, at: &mut FlowId, local: LocalId, value: ValueId) {
        let target = self.read_local(span, local);
        self.step(span, at, |next| Flow::Assign {
            target,
            op: Assign::Set,
            value,
            next,
        });
    }

    /// Continue with the row only when every condition holds.
    pub(super) fn keep_row(
        &mut self,
        conditions: &[ExprId],
        mut at: FlowId,
        next: FlowId,
        scopes: usize,
    ) -> FlowId {
        for &condition in conditions {
            let span = self.ast.expression(condition).span;
            let condition = self.owned(condition, Some(Type::Bool), false);
            let no = self.leaving(span, next, scopes);
            self.step(span, &mut at, |yes| Flow::Branch { condition, yes, no });
        }
        at
    }

    /// A row whose pair target lacks a looked-up component is skipped.
    /// Skipping releases the row like `continue`.
    pub(super) fn skip_absent(
        &mut self,
        span: Span,
        lookups: Vec<(ValueId, LocalId)>,
        mut at: FlowId,
        next: FlowId,
        scopes: usize,
    ) -> FlowId {
        let until = self.scope.point(self.scope.marks[scopes]);
        for (value, alias) in lookups {
            let no = match self.hir.locals[alias.index()].previous {
                Some(from) if Some(from) != until => {
                    self.flow(span, Flow::Leave { from, until, next })
                }
                _ => next,
            };
            self.step(span, &mut at, |yes| Flow::Present {
                value,
                alias,
                yes,
                no,
            });
        }
        at
    }

    /// Whether a name is a static entity rather than a value of the program.
    fn static_entity(&self, name: Name) -> bool {
        self.scope.get(name.symbol).is_none()
            && self.find(name).is_none_or(|id| {
                !matches!(
                    self.ast.declaration(id).kind,
                    Decl::Global { .. } | Decl::Derive { .. }
                )
            })
    }

    /// Static targets keep their name, others become expressions.
    fn settle(&mut self, term: &QueryTerm) -> (QueryTerm, Option<Result<ExprId, Name>>) {
        let mut term = *term;
        let mut value = None;
        if let Selector::Pair { target, .. } = &mut term.selector {
            match *target {
                QueryTarget::Fixed(name) if !self.static_entity(name) => value = Some(Err(name)),
                QueryTarget::Value(expr) => match self.ast.expression(expr).kind {
                    Expr::Name(name) if self.static_entity(name) => {
                        *target = QueryTarget::Fixed(name);
                    }
                    _ => value = Some(Ok(expr)),
                },
                _ => {}
            }
        }
        (term, value)
    }

    /// Whether an entity known before the loop chooses the pairs it follows.
    pub(super) fn chosen(&mut self, terms: &[QueryTerm]) -> bool {
        terms
            .iter()
            .any(|term| matches!(term.selector, Selector::From(_)))
            || self.sought(terms)
    }

    pub(super) fn sought(&mut self, terms: &[QueryTerm]) -> bool {
        terms
            .iter()
            .any(|term| term.filter == Filter::Required && self.settle(term).1.is_some())
    }

    fn target_value(&mut self, target: Result<ExprId, Name>) -> ValueId {
        match target {
            Ok(expr) => self.owned(expr, Some(Type::Entity), false),
            Err(name) => {
                let value = self.name_value(name);
                let ty = self.get(value).ty;
                self.require(name.span, ty, Type::Entity);
                self.check_owned(value);
                value
            }
        }
    }

    /// Go through the rows of `terms`. `body` receives its first flow, the
    /// flow of the next row, the exit of the loop and the scope of a row.
    pub(super) fn rows(
        &mut self,
        span: Span,
        terms: &[QueryTerm],
        filter: Option<ExprId>,
        after: FlowId,
        body: impl FnOnce(&mut Self, FlowId, FlowId, FlowId, usize),
    ) -> Flow {
        if let Some(at) = terms
            .iter()
            .position(|term| matches!(term.selector, Selector::From(_)))
        {
            return self.outgoing(span, &terms[..at], terms[at], filter, after, body);
        }
        if self.sought(terms) {
            return self.seek(span, terms, filter, after, body);
        }
        let scopes = self.scope.marks.len();
        self.scope.enter();
        let terms: Vec<_> = terms.iter().map(|term| self.settle(term).0).collect();
        let (query, names) = self.query_with_names(&terms, false);
        let (locals, lookups) = self.bind_query(query, names);
        self.each_row(
            span,
            (query, locals),
            after,
            scopes,
            |checker, row, next| {
                let start = checker.skip_absent(span, lookups, row, next, scopes);
                let start = checker.keep_row(filter.as_slice(), start, next, scopes);
                body(checker, start, next, after, scopes);
            },
        )
    }

    /// `for need: (Needs, as kind) from recipe`: follow the pairs of a source
    /// known before the loop.
    fn outgoing(
        &mut self,
        span: Span,
        terms: &[QueryTerm],
        from: QueryTerm,
        filter: Option<ExprId>,
        after: FlowId,
        body: impl FnOnce(&mut Self, FlowId, FlowId, FlowId, usize),
    ) -> Flow {
        let Selector::From(source) = from.selector else {
            unreachable!("the clause of the loop")
        };
        let pairs = terms
            .iter()
            .filter(|term| matches!(term.selector, Selector::Pair { .. }))
            .count();
        let fits = |term: &QueryTerm| match term.selector {
            Selector::Pair { target, .. } => {
                term.filter == Filter::Required
                    && matches!(target, QueryTarget::Binding(_) | QueryTarget::Any)
            }
            Selector::Lookup { .. } => true,
            _ => false,
        };
        if pairs != 1 || !terms.iter().all(fits) {
            self.diagnostics.push(
                Diagnostic::new(
                    "E314",
                    from.span,
                    "from takes one relation and what its targets hold",
                )
                .help("write for need: (Needs, as kind), price: Price of Needs from recipe"),
            );
            return Flow::Jump(after);
        }
        let scopes = self.scope.marks.len();
        self.scope.enter();
        let value = self.owned(source, Some(Type::Entity), false);
        let local = self.hidden_local(from.span, Type::Entity, FIXED);
        let end = self.leaving(span, after, scopes);
        let scopes = scopes + 1;
        self.scope.enter();
        let (query, names) = self.query_with_names(terms, false);
        self.hir.queries[query.index()].seek = Some(local);
        self.hir.queries[query.index()].outgoing = true;
        let (locals, lookups) = self.bind_query(query, names);
        let flow = self.each_row(span, (query, locals), end, scopes, |checker, row, next| {
            let start = checker.skip_absent(span, lookups, row, next, scopes);
            let start = checker.keep_row(filter.as_slice(), start, next, scopes);
            body(checker, start, next, end, scopes);
        });
        self.scope.leave();
        let next = self.flow(span, flow);
        Flow::Bind(local, value, next)
    }

    fn each_row(
        &mut self,
        span: Span,
        (query, locals): (QueryId, std::ops::Range<u32>),
        end: FlowId,
        scopes: usize,
        body: impl FnOnce(&mut Self, FlowId, FlowId),
    ) -> Flow {
        let next = self.flow(span, Flow::End);
        let row = self.flow(span, Flow::End);
        body(self, row, next);
        debug_assert_eq!(self.scope.marks.len(), scopes + 1);
        self.scope.leave();
        self.patch(
            next,
            Flow::QueryNext {
                query,
                locals,
                row,
                end,
            },
        );
        Flow::QueryStart { query, next }
    }

    /// `(ChildOf, = home)`: follow the pairs of a target known before the
    /// loop, then read the other terms from each source.
    fn seek(
        &mut self,
        span: Span,
        terms: &[QueryTerm],
        filter: Option<ExprId>,
        after: FlowId,
        body: impl FnOnce(&mut Self, FlowId, FlowId, FlowId, usize),
    ) -> Flow {
        let scopes = self.scope.marks.len();
        self.scope.enter();
        let settled: Vec<_> = terms.iter().map(|term| self.settle(term)).collect();
        let driver = settled
            .iter()
            .position(|(term, value)| term.filter == Filter::Required && value.is_some())
            .expect("a computed target");
        // Targets are evaluated once, in source order.
        let mut binds = Vec::new();
        let targets: Vec<_> = settled
            .iter()
            .map(|(term, value)| {
                value.map(|value| {
                    let value = self.target_value(value);
                    let local = self.hidden_local(term.span, Type::Entity, FIXED);
                    binds.push((local, value));
                    local
                })
            })
            .collect();
        let end = self.leaving(span, after, scopes);
        let scopes = scopes + 1;
        self.scope.enter();

        let mut pair = settled[driver].0;
        let Selector::Pair { relation, target } = &mut pair.selector else {
            unreachable!("a pair has a target")
        };
        let relation = *relation;
        *target = QueryTarget::Any;
        let named = |term: &&(QueryTerm, _)| matches!(term.0.selector, Selector::Name(name) if self.spelling(name) == "entity");
        // The source of a row is always read, even without a name.
        let source = settled.iter().find(named).map(|term| term.0);
        let entity = source.unwrap_or(QueryTerm {
            span: pair.span,
            binding: Some(self.hidden(pair.span)),
            borrow: None,
            filter: Filter::Required,
            selector: Selector::Name(self.hidden(pair.span)),
        });
        let (query, names) = self.query_with_names(&[entity, pair], false);
        self.hir.queries[query.index()].seek = targets[driver];
        let (locals, _) = self.bind_query(query, names);
        let row_source = self.hir.local_lists.get(locals.start as usize).copied();
        let flow = self.each_row(span, (query, locals), end, scopes, |checker, row, next| {
            let mut at = row;
            let Some(source) = row_source else {
                return;
            };
            for (index, (term, _)) in settled.iter().enumerate() {
                if index == driver
                    || matches!(term.selector, Selector::Name(name) if checker.spelling(name) == "entity")
                {
                    continue;
                }
                let home = (relation, targets[driver].unwrap());
                let Some(part) = checker.sought_part(term, targets[index], source, home) else {
                    continue;
                };
                let skip = checker.leaving(term.span, next, scopes);
                match part {
                    Part::Absent(value) => {
                        let ty = checker.get(value).ty;
                        let found = checker.flow(term.span, Flow::End);
                        checker.scope.enter();
                        let alias = checker.alias(checker.hidden(term.span), ty, false, value);
                        let out = checker.leaving(term.span, next, scopes);
                        checker.scope.leave();
                        checker.patch(found, Flow::Jump(out));
                        checker.step(term.span, &mut at, |no| Flow::Present {
                            value,
                            alias,
                            yes: found,
                            no,
                        });
                    }
                    Part::Present(value, mutable) => {
                        let ty = checker.get(value).ty;
                        let name = term.binding;
                        let mutable = checker.binding_mutability(
                            term.borrow,
                            mutable,
                            name.is_some(),
                            term.span,
                        );
                        let name = name.unwrap_or_else(|| checker.hidden(term.span));
                        let alias = checker.alias(name, ty, mutable, value);
                        checker.step(term.span, &mut at, |yes| Flow::Present {
                            value,
                            alias,
                            yes,
                            no: skip,
                        });
                    }
                }
            }
            let start = checker.keep_row(filter.as_slice(), at, next, scopes);
            body(checker, start, next, end, scopes);
        });
        self.scope.leave();
        let mut start = flow;
        for (local, value) in binds.into_iter().rev() {
            let next = self.flow(span, start);
            start = Flow::Bind(local, value, next);
        }
        start
    }

    fn sought_error(&mut self, span: Span, help: &'static str) -> Option<Part> {
        self.diagnostics.push(
            Diagnostic::new(
                "E314",
                span,
                "this term cannot be combined with a target computed at run time",
            )
            .help(help),
        );
        None
    }

    fn sought_part(
        &mut self,
        term: &QueryTerm,
        target: Option<LocalId>,
        source: LocalId,
        (relation, home): (Name, LocalId),
    ) -> Option<Part> {
        let span = term.span;
        match term.filter {
            Filter::Required | Filter::Excluded => {}
            Filter::Optional => {
                return self.sought_error(
                    span,
                    "read it in the body with if let value = id[Component]",
                );
            }
            Filter::Changed => {
                return self.sought_error(span, "use a query with a static target or without one");
            }
        }
        let base = self.read_local(span, source);
        let (key, base) = match term.selector {
            Selector::From(_) => {
                return self.sought_error(span, "write from after a pair with as or _");
            }
            Selector::Name(name) => (self.world_key(WorldKey::Component(name), true)?, base),
            Selector::Pair {
                relation,
                target: to,
            } => {
                let id = self.expect_decl(relation, "a relation", |kind| {
                    matches!(kind, Decl::Relation { .. })
                })?;
                let to = match (target, to) {
                    (Some(local), _) => self.read_local(span, local),
                    (None, QueryTarget::Fixed(name)) => self.name_value(name),
                    _ => {
                        return self.sought_error(
                            span,
                            "keep one pair with an open target in the query and compare it with where",
                        );
                    }
                };
                (
                    Key::Pair {
                        relation: id,
                        target: to,
                    },
                    base,
                )
            }
            Selector::Lookup {
                component,
                relation: first,
                path,
            } => {
                let key = self.world_key(WorldKey::Component(component), true)?;
                let mut base = base;
                let mut steps = vec![first];
                steps.extend(self.ast.variants(path));
                if first.symbol == relation.symbol {
                    steps.remove(0);
                    base = self.read_local(span, home);
                }
                for step in steps {
                    let id = self.expect_decl(step, "an exclusive relation", |kind| {
                        matches!(
                            kind,
                            Decl::Relation {
                                exclusive: true,
                                ..
                            }
                        )
                    })?;
                    base = self.value(
                        span,
                        Type::Entity,
                        Place::Owned,
                        Operation::Follow(base, id),
                    );
                }
                (key, base)
            }
        };
        let (Key::Component(id) | Key::Pair { relation: id, .. }) = key;
        let value = self.optional_access(span, base, Some(key));
        let mutable = matches!(self.get(value).place, Place::Optional { mutable: true });
        if term.filter == Filter::Excluded {
            if term.binding.is_some() {
                self.error("E314", span, "excluded terms cannot bind data");
            }
            return Some(Part::Absent(value));
        }
        if term.binding.is_some() && self.hir.declarations[id.index()].fields.is_empty() {
            self.error("E314", span, "this term has no data binding");
        }
        Some(Part::Present(value, mutable))
    }

    /// The terms of a search. Those of a named query keep its names.
    fn search_terms(&mut self, search: &Search) -> Option<Vec<QueryTerm>> {
        let Some(name) = search.query else {
            let terms = self.ast.terms(search.terms).iter();
            return Some(terms.map(|&term| self.plain_term(term)).collect());
        };
        let id = self.expect_decl(name, "a named query", |kind| {
            matches!(kind, Decl::Query { .. })
        })?;
        let Decl::Query { terms, .. } = self.ast.declaration(id).kind else {
            unreachable!()
        };
        let terms = self.ast.terms(terms).iter();
        Some(terms.map(|&term| self.plain_term(term)).collect())
    }

    /// `b: Brood` on a tag is the tag alone: there is nothing to bind.
    pub(super) fn plain_term(&self, term: QueryTerm) -> QueryTerm {
        let tag = matches!(term.selector, Selector::Name(name)
            if self.find(name).is_some_and(|id| matches!(self.ast.declaration(id).kind, Decl::Tag { .. })));
        QueryTerm {
            binding: term.binding.filter(|_| !tag),
            ..term
        }
    }

    /// The searches of a statement that always run, in source order. They run
    /// before the statement.
    pub(super) fn searches_in(&self, statement: Stmt) -> Vec<ExprId> {
        let mut found = Vec::new();
        if self.ast.searches.is_empty() {
            return found;
        }
        let mut roots = match statement {
            Stmt::Bind { value, .. }
            | Stmt::Expr(value)
            | Stmt::Despawn(value)
            | Stmt::Return(Some(value))
            | Stmt::Match {
                scrutinee: value, ..
            }
            | Stmt::If {
                condition: Condition::Value(value),
                ..
            } => vec![value],
            Stmt::Assign { target, value, .. } => vec![target, value],
            Stmt::Range { start, end, .. } | Stmt::ParallelFor { start, end, .. } => {
                vec![start, end]
            }
            Stmt::Emit { fields, .. } => (self.ast.values(fields).iter())
                .map(|field| field.value)
                .collect(),
            _ => Vec::new(),
        };
        roots.reverse();
        while let Some(id) = roots.pop() {
            let mark = roots.len();
            match self.ast.expression(id).kind {
                Expr::Search(_) => found.push(id),
                Expr::Group(v)
                | Expr::Unary { arg: v, .. }
                | Expr::Cast { value: v, .. }
                | Expr::Member { base: v, .. }
                | Expr::Access { base: v, .. }
                | Expr::If { condition: v, .. }
                | Expr::Match { scrutinee: v, .. } => roots.push(v),
                Expr::Binary {
                    op: Binary::And | Binary::Or,
                    left,
                    right,
                    ..
                } => {
                    // The right side runs only when the left one lets it.
                    if self.searches_in(Stmt::Expr(right)).is_empty() {
                        roots.push(left);
                    } else {
                        found.push(id);
                    }
                }
                Expr::Binary { left, right, .. }
                | Expr::Index {
                    base: left,
                    index: right,
                } => roots.extend([left, right]),
                Expr::Call { args: items, .. } | Expr::Array(items) => {
                    roots.extend(self.ast.args(items));
                }
                Expr::Record { fields, .. } => {
                    roots.extend(self.ast.values(fields).iter().map(|field| field.value));
                }
                Expr::String(parts) => {
                    roots.extend(self.ast.parts(parts).iter().filter_map(|part| match part {
                        StringPart::Interpolation(value) => Some(*value),
                        StringPart::Text(_) => None,
                    }));
                }
                _ => {}
            }
            roots[mark..].reverse();
        }
        found
    }

    /// The value of a search that ran before its statement.
    pub(super) fn search_value(&mut self, id: ExprId) -> ValueId {
        let span = self.ast.expression(id).span;
        if let Some(&local) = self.searches.get(&id) {
            return self.read_local(span, local);
        }
        let Expr::Search(index) = self.ast.expression(id).kind else {
            unreachable!("a search")
        };
        let (message, help) = if self.ast.searches[index as usize].kind == SearchKind::First {
            (
                "first can find nothing",
                "write if let id = first Query { ... } or let id = first Query else { return; }",
            )
        } else {
            (
                "a search cannot run here",
                "name it before with let, in a statement of its own. A bind calls a fn that returns it",
            )
        };
        self.diagnostics
            .push(Diagnostic::new("E315", span, message).help(help));
        self.bad(span)
    }

    /// Run `left && right` or `left || right` from `at`, with the searches of
    /// `right` at their place.
    fn hoist_logic(
        &mut self,
        id: ExprId,
        and: bool,
        [left, right]: [ExprId; 2],
        mut at: FlowId,
    ) -> FlowId {
        let span = self.ast.expression(id).span;
        for search in self.searches_in(Stmt::Expr(left)) {
            at = self.hoist(search, at);
        }
        let value = self.owned(left, Some(Type::Bool), false);
        let result = self.hidden_local(span, Type::Bool, MOVING);
        self.step(span, &mut at, |next| Flow::Bind(result, value, next));
        let done = self.flow(span, Flow::End);
        let mut run = self.flow(span, Flow::End);
        let condition = self.read_local(span, result);
        let (yes, no) = if and { (run, done) } else { (done, run) };
        self.patch(at, Flow::Branch { condition, yes, no });
        self.scope.enter();
        for search in self.searches_in(Stmt::Expr(right)) {
            run = self.hoist(search, run);
        }
        let value = self.owned(right, Some(Type::Bool), false);
        self.assign(span, &mut run, result, value);
        let out = self.leaving(span, done, self.scope.marks.len() - 1);
        self.patch(run, Flow::Jump(out));
        self.scope.leave();
        self.searches.insert(id, result);
        done
    }

    /// Run an `any` or a `count` from `at`. Its result stays in scope.
    pub(super) fn hoist(&mut self, id: ExprId, mut at: FlowId) -> FlowId {
        if let Expr::Binary { op, left, right } = self.ast.expression(id).kind {
            return self.hoist_logic(id, op == Binary::And, [left, right], at);
        }
        let Node {
            span,
            kind: Expr::Search(index),
        } = *self.ast.expression(id)
        else {
            unreachable!("a search")
        };
        let search = self.ast.searches[index as usize];
        if search.kind == SearchKind::First {
            return at;
        }
        self.searching(span);
        let any = search.kind == SearchKind::Any;
        let (ty, zero) = if any {
            (Type::Bool, Constant::Bool(false))
        } else {
            (U32, Constant::Int(0))
        };
        let result = self.hidden_local(span, ty, MOVING);
        self.searches.insert(id, result);
        let zero = self.literal(span, ty, zero);
        self.step(span, &mut at, |next| Flow::Bind(result, zero, next));
        let Some(terms) = self.search_terms(&search) else {
            return at;
        };
        let done = self.flow(span, Flow::End);
        let rows = self.rows(
            span,
            &terms,
            search.filter,
            done,
            |checker, mut row, next, end, scopes| {
                let target = checker.read_local(span, result);
                let value = if any {
                    Constant::Bool(true)
                } else {
                    Constant::Int(1)
                };
                let value = checker.literal(span, ty, value);
                checker.step(span, &mut row, |next| Flow::Assign {
                    target,
                    op: if any { Assign::Set } else { Assign::Add },
                    value,
                    next,
                });
                let out = checker.leaving(span, if any { end } else { next }, scopes);
                checker.patch(row, Flow::Jump(out));
            },
        );
        self.patch(at, rows);
        done
    }

    fn searching(&mut self, span: Span) {
        if self.initial != Initial::Runtime {
            self.world_read(span);
        }
        if self.parallel_depth > 0 {
            self.error(
                "E315",
                span,
                "a search cannot run inside a parallel for loop",
            );
        }
    }

    /// Test a condition from `at` and return where it holds. Its names stay in
    /// the current scope. A failure leaves the locals since `outer`.
    pub(super) fn meet(
        &mut self,
        condition: Condition,
        mut at: FlowId,
        no: FlowId,
        outer: usize,
    ) -> FlowId {
        match condition {
            Condition::Chain(parts) => {
                for &part in self.ast.conditions(parts) {
                    at = self.meet(part, at, no, outer);
                }
            }
            Condition::Value(expr) => {
                let span = self.ast.expression(expr).span;
                for search in self.searches_in(Stmt::Expr(expr)) {
                    at = self.hoist(search, at);
                }
                let condition = self.owned(expr, Some(Type::Bool), false);
                let no = self.leaving_from(span, no, outer);
                self.step(span, &mut at, |yes| Flow::Branch { condition, yes, no });
            }
            Condition::Let {
                binding,
                borrow,
                value,
            } => {
                let value = self.expression(value, None);
                self.found(binding, borrow, value, &mut at, no, outer);
            }
            Condition::View {
                binding,
                borrow,
                value,
            } => {
                let span = self.ast.expression(value).span;
                let place = self.expression(value, None);
                self.readable(place);
                let ty = self.get(place).ty;
                if ty != Type::Error && !self.repeatable(place) {
                    self.error(
                        "E306",
                        span,
                        "name the machine first with let or if let, then match it",
                    );
                }
                let mutable = matches!(borrow, Some(PassMode::Exclusive));
                if mutable
                    && !matches!(
                        self.get(place).place,
                        Place::Addressable { mutable: true, .. }
                    )
                {
                    self.error(
                        "E306",
                        binding.span,
                        "an exclusive borrow needs writable data",
                    );
                }
                // The name has no storage: it reads and writes the place.
                let local = self.bind(binding, U32, FIXED, Origin::Owned);
                self.scope.views.insert(local, (place, mutable));
                let zero = self.literal(binding.span, U32, Constant::Int(0));
                self.step(span, &mut at, |next| Flow::Bind(local, zero, next));
            }
            Condition::Group { source, bindings } => {
                let span = self.ast.expression(source).span;
                if self.initial != Initial::Runtime {
                    self.world_read(span);
                }
                let receiver = self.owned(source, Some(Type::Entity), false);
                let local = self.hidden_local(span, Type::Entity, FIXED);
                self.step(span, &mut at, |next| Flow::Bind(local, receiver, next));
                let bindings = self.ast.groups(bindings);
                for (index, item) in bindings.iter().enumerate() {
                    if let Some(prior) = bindings[..index]
                        .iter()
                        .find(|b| b.component.symbol == item.component.symbol)
                    {
                        self.duplicate(item.component.span, prior.component.span);
                    }
                    let base = self.read_local(span, local);
                    let key = self.world_key(WorldKey::Component(item.component), true);
                    let value = self.optional_access(item.component.span, base, key);
                    self.found(item.name, item.borrow, value, &mut at, no, outer);
                }
            }
            Condition::First { names, search } => {
                at = self.first(names, search, at, no, outer);
            }
        }
        at
    }

    fn optional_access(&mut self, span: Span, base: ValueId, key: Option<Key>) -> ValueId {
        let Some(key) = key else {
            return self.bad(span);
        };
        let (Key::Component(id) | Key::Pair { relation: id, .. }) = key;
        let mutable = !matches!(self.ast.declaration(id).kind, Decl::Projection { .. });
        self.value(
            span,
            Type::Record(id),
            Place::Optional { mutable },
            Operation::Access(base, key),
        )
    }

    /// Bind an optional value, or go to `no` when it is absent.
    fn found(
        &mut self,
        name: Name,
        borrow: Option<PassMode>,
        value: ValueId,
        at: &mut FlowId,
        no: FlowId,
        outer: usize,
    ) {
        let (ty, span) = (self.get(value).ty, self.get(value).span);
        let mutable = match self.get(value).place {
            Place::Optional { mutable } => mutable,
            _ => {
                if ty != Type::Error {
                    self.error(
                        "E306",
                        span,
                        "if let requires an optional access or binding",
                    );
                }
                false
            }
        };
        let mutable = self.binding_mutability(borrow, mutable, ty != Type::Entity, name.span);
        let no = self.leaving_from(span, no, outer);
        let alias = self.bind(
            name,
            ty,
            Place::Addressable {
                mutable,
                alias: ty != Type::Entity,
            },
            Origin::Presence(value),
        );
        self.step(span, at, |yes| Flow::Present {
            value,
            alias,
            yes,
            no,
        });
    }

    /// `let id, &mut g = first Query where condition by key`.
    fn first(
        &mut self,
        names: List<QueryTerm>,
        expr: ExprId,
        mut at: FlowId,
        no: FlowId,
        outer: usize,
    ) -> FlowId {
        let Node {
            span,
            kind: Expr::Search(index),
        } = *self.ast.expression(expr)
        else {
            unreachable!("a search")
        };
        self.searching(span);
        let search = self.ast.searches[index as usize];
        let Some(mut terms) = self.search_terms(&search) else {
            return at;
        };
        // Every kept row is found again by its source.
        let source = match terms.iter().position(
            |term| matches!(term.selector, Selector::Name(name) if self.spelling(name) == "entity"),
        ) {
            Some(index) => terms[index].binding,
            None => {
                let name = self.hidden(span);
                terms.insert(
                    0,
                    QueryTerm {
                        span,
                        binding: Some(name),
                        borrow: None,
                        filter: Filter::Required,
                        selector: Selector::Name(name),
                    },
                );
                Some(name)
            }
        };
        let source = source.unwrap_or_else(|| self.hidden(span));

        // What to keep of the best row: its source and the targets it names.
        let mut kept = vec![(source, self.hidden_local(span, Type::Entity, MOVING))];
        for term in &terms {
            if let Selector::Pair {
                target: QueryTarget::Binding(name) | QueryTarget::From(Some(name)),
                ..
            } = term.selector
            {
                kept.push((name, self.hidden_local(name.span, Type::Entity, MOVING)));
            }
        }
        let found = self.hidden_local(span, Type::Bool, MOVING);
        let best = search
            .key
            .map(|key| self.hidden_local(self.ast.expression(key).span, U32, MOVING));
        let done = self.flow(span, Flow::End);
        let mut key_type = U32;
        let rows = self.rows(
            span,
            &terms,
            search.filter,
            done,
            |checker, mut row, next, _, scopes| {
                let current = kept
                    .iter()
                    .map(|&(name, _)| checker.row_entity(name, span))
                    .collect::<Vec<_>>();
                let key = search.key.map(|key| {
                    let at = checker.ast.expression(key).span;
                    let value = checker.owned(key, None, false);
                    key_type = checker.get(value).ty;
                    if key_type != Type::Error && !key_type.is_numeric() {
                        checker.error("E305", at, "the key of first is a number or a duration");
                        key_type = Type::Error;
                    }
                    let local = checker.hidden_local(at, key_type, FIXED);
                    checker.step(at, &mut row, |next| Flow::Bind(local, value, next));
                    checker.hir.locals[best.unwrap().index()].ty = key_type;
                    local
                });
                let skip = checker.leaving(span, next, scopes);
                let wins = checker.flow(span, Flow::End);
                // NaN is equal to nothing, itself included, so it never wins.
                if let Some(key) = key
                    && matches!(key_type, Type::Float { .. })
                {
                    let condition = checker.compare(span, Binary::Equal, key, key);
                    checker.step(span, &mut row, |yes| Flow::Branch {
                        condition,
                        yes,
                        no: skip,
                    });
                }
                let condition = checker.read_local(span, found);
                checker.step(span, &mut row, |yes| Flow::Branch {
                    condition,
                    yes,
                    no: wins,
                });
                if let (Some(key), Some(best)) = (key, best) {
                    let condition = checker.compare(span, Binary::Less, key, best);
                    checker.step(span, &mut row, |no| Flow::Branch {
                        condition,
                        yes: wins,
                        no,
                    });
                    let condition = checker.compare(span, Binary::Equal, key, best);
                    checker.step(span, &mut row, |yes| Flow::Branch {
                        condition,
                        yes,
                        no: skip,
                    });
                }
                let left = checker.repeat_value(current[0]);
                let right = checker.read_local(span, kept[0].1);
                let condition = checker.value(
                    span,
                    Type::Bool,
                    Place::Owned,
                    Operation::Binary(Binary::Less, left, right),
                );
                checker.patch(
                    row,
                    Flow::Branch {
                        condition,
                        yes: wins,
                        no: skip,
                    },
                );
                let mut at = wins;
                for (&(_, local), value) in kept.iter().zip(current) {
                    checker.assign(span, &mut at, local, value);
                }
                if let (Some(key), Some(best)) = (key, best) {
                    let value = checker.read_local(span, key);
                    checker.assign(span, &mut at, best, value);
                }
                let yes = checker.literal(span, Type::Bool, Constant::Bool(true));
                checker.assign(span, &mut at, found, yes);
                checker.patch(at, Flow::Jump(skip));
            },
        );
        for &(_, local) in &kept {
            let value = self.literal(span, Type::Entity, Constant::Int(0));
            self.step(span, &mut at, |next| Flow::Bind(local, value, next));
        }
        let value = self.literal(span, Type::Bool, Constant::Bool(false));
        self.step(span, &mut at, |next| Flow::Bind(found, value, next));
        if let Some(best) = best {
            let zero = match key_type {
                Type::Float { bits: 32 } => Constant::F32(0.0),
                Type::Float { .. } => Constant::F64(0.0),
                Type::Duration => Constant::Duration(0),
                _ => Constant::Int(0),
            };
            let value = self.literal(span, key_type, zero);
            self.step(span, &mut at, |next| Flow::Bind(best, value, next));
        }
        self.patch(at, rows);
        let mut at = done;
        let condition = self.read_local(span, found);
        let miss = self.leaving_from(span, no, outer);
        self.step(span, &mut at, |yes| Flow::Branch {
            condition,
            yes,
            no: miss,
        });
        for wanted in self.ast.terms(names) {
            let Selector::Name(name) = wanted.selector else {
                unreachable!("a plain name")
            };
            self.first_name(name, wanted.borrow, &terms, &kept, &mut at, no, outer);
        }
        at
    }

    /// The entity bound to a name of the current row.
    fn row_entity(&mut self, name: Name, span: Span) -> ValueId {
        let local = self.scope.get(name.symbol);
        match local {
            Some(local) if self.hir.locals[local.index()].ty == Type::Entity => {
                self.read_local(span, local)
            }
            _ => self.bad(span),
        }
    }

    fn repeat_value(&mut self, id: ValueId) -> ValueId {
        let value = self.get(id).clone();
        self.value(value.span, value.ty, value.place, value.operation)
    }

    fn compare(&mut self, span: Span, op: Binary, left: LocalId, right: LocalId) -> ValueId {
        let left = self.read_local(span, left);
        let right = self.read_local(span, right);
        self.value(
            span,
            Type::Bool,
            Place::Owned,
            Operation::Binary(op, left, right),
        )
    }

    /// Bind one name of the row that `first` kept.
    #[allow(clippy::too_many_arguments)]
    fn first_name(
        &mut self,
        name: Name,
        borrow: Option<PassMode>,
        terms: &[QueryTerm],
        kept: &[(Name, LocalId)],
        at: &mut FlowId,
        no: FlowId,
        outer: usize,
    ) {
        let span = name.span;
        if let Some(&(_, local)) = kept.iter().find(|(kept, _)| kept.symbol == name.symbol) {
            if borrow.is_some() {
                self.error("E306", span, "an explicit borrow needs a data binding");
            }
            let value = self.read_local(span, local);
            let local = self.bind(name, Type::Entity, FIXED, Origin::Owned);
            self.step(span, at, |next| Flow::Bind(local, value, next));
            return;
        }
        let Some(term) = terms
            .iter()
            .find(|term| term.binding.is_some_and(|b| b.symbol == name.symbol))
        else {
            let spelling = self.spelling(name).to_owned();
            self.diagnostics.push(
                Diagnostic::new(
                    "E302",
                    span,
                    format!("the query does not bind `{spelling}`"),
                )
                .help("first keeps bindings by the names that the query gives them"),
            );
            return;
        };
        let source = self.read_local(span, kept[0].1);
        let (base, key) = match term.selector {
            Selector::From(_) => {
                self.error("E314", span, "first does not take from: use a for loop");
                return;
            }
            _ if term.filter == Filter::Optional => {
                self.diagnostics.push(
                    Diagnostic::new("E306", span, "first cannot bind an optional component")
                        .help("bind the entity and read the component with if let"),
                );
                return;
            }
            Selector::Name(name) => (source, self.world_key(WorldKey::Component(name), true)),
            Selector::Pair { relation, target } => {
                let relation = self.expect_decl(relation, "a relation", |kind| {
                    matches!(kind, Decl::Relation { .. })
                });
                let target = match target {
                    QueryTarget::Binding(name) => kept
                        .iter()
                        .find(|(kept, _)| kept.symbol == name.symbol)
                        .map(|&(_, local)| self.read_local(span, local)),
                    QueryTarget::From(_) => {
                        self.diagnostics.push(
                            Diagnostic::new("E306", span, "first cannot bind the data of a pair from its target")
                                .help("name the source with from and read the pair from it"),
                        );
                        None
                    }
                    QueryTarget::Fixed(name) => Some(self.name_value(name)),
                    QueryTarget::Value(value) => Some(self.owned(value, Some(Type::Entity), false)),
                    QueryTarget::Any => {
                        self.diagnostics.push(
                            Diagnostic::new("E306", span, "first needs the target of this pair")
                                .help("name it in the query with as"),
                        );
                        None
                    }
                };
                let key = relation
                    .zip(target)
                    .map(|(relation, target)| Key::Pair { relation, target });
                (source, key)
            }
            Selector::Lookup {
                component,
                relation,
                path,
            } => {
                let mut base = source;
                for step in std::iter::once(relation).chain(self.ast.variants(path).iter().copied())
                {
                    let Some(id) = self.expect_decl(step, "an exclusive relation", |kind| {
                        matches!(
                            kind,
                            Decl::Relation {
                                exclusive: true,
                                ..
                            }
                        )
                    }) else {
                        return;
                    };
                    base = self.value(
                        span,
                        Type::Entity,
                        Place::Owned,
                        Operation::Follow(base, id),
                    );
                }
                (base, self.world_key(WorldKey::Component(component), true))
            }
        };
        let value = self.optional_access(span, base, key);
        self.found(name, borrow, value, at, no, outer);
    }

    /// Whether control never reaches the end of a block.
    pub(super) fn leaves(&self, block: BlockId) -> bool {
        let Some(&last) = self.ast.instructions(self.ast.block(block).kind).last() else {
            return false;
        };
        match self.ast.statement(last).kind {
            Stmt::Return(_) | Stmt::Break | Stmt::Continue => true,
            Stmt::Block(block) => self.leaves(block),
            _ => self.leaves_through(last),
        }
    }

    fn leaves_through(&self, statement: StmtId) -> bool {
        match self.ast.statement(statement).kind {
            Stmt::If {
                body,
                alternative: Some(alternative),
                ..
            } => {
                self.leaves(body)
                    && match alternative {
                        Else::Block(block) => self.leaves(block),
                        Else::If(statement) => self.leaves_through(statement),
                    }
            }
            _ => false,
        }
    }
}
