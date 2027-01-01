//! Dependency graphs: postorder, cycles, record types and constant calls.
use super::*;

/// Visit dependencies in postorder without using the native stack.
pub(super) fn postorder<'a>(count: usize, edges: impl Fn(usize) -> &'a [usize]) -> Vec<usize> {
    let mut seen = vec![false; count];
    let mut stack = Vec::new();
    let mut order = Vec::with_capacity(count);
    for root in 0..count {
        if std::mem::replace(&mut seen[root], true) {
            continue;
        }
        stack.push((root, edges(root).iter()));
        while let Some((node, next)) = stack.last_mut() {
            if let Some(&child) = next.next() {
                if !std::mem::replace(&mut seen[child], true) {
                    stack.push((child, edges(child).iter()));
                }
            } else {
                order.push(*node);
                stack.pop();
            }
        }
    }
    order
}

pub(super) struct Edges {
    offsets: Vec<usize>,
    targets: Vec<usize>,
}

impl Edges {
    pub(super) fn from_pairs(
        count: usize,
        pairs: impl Iterator<Item = (usize, usize)> + Clone,
    ) -> Self {
        let mut offsets = vec![0; count + 1];
        for (source, _) in pairs.clone() {
            offsets[source + 1] += 1;
        }
        for i in 1..offsets.len() {
            offsets[i] += offsets[i - 1];
        }
        let mut cursors = offsets[..count].to_vec();
        let mut targets = vec![0; offsets[count]];
        for (source, target) in pairs {
            targets[cursors[source]] = target;
            cursors[source] += 1;
        }
        Self { offsets, targets }
    }

    pub(super) fn at(&self, source: usize) -> &[usize] {
        &self.targets[self.offsets[source]..self.offsets[source + 1]]
    }
}

pub(super) fn strongly_connected(
    count: usize,
    pairs: impl Iterator<Item = (usize, usize)> + Clone,
) -> Vec<usize> {
    let edges = Edges::from_pairs(count, pairs.clone());
    let reversed = Edges::from_pairs(count, pairs.map(|(caller, callee)| (callee, caller)));
    let mut groups = vec![usize::MAX; count];
    let mut stack = Vec::new();
    for root in postorder(count, |node| edges.at(node)).into_iter().rev() {
        if groups[root] != usize::MAX {
            continue;
        }
        groups[root] = root;
        stack.push(root);
        while let Some(node) = stack.pop() {
            for &parent in reversed.at(node) {
                if groups[parent] == usize::MAX {
                    groups[parent] = root;
                    stack.push(parent);
                }
            }
        }
    }
    groups
}

impl Checker<'_, '_> {
    // Syntax references provide an ordering hint. Actual recursion is checked
    // on resolved calls, where lexical shadowing has already been applied.
    pub(super) fn dependency_order(&mut self) -> Vec<usize> {
        let mut offsets = Vec::with_capacity(self.visits.len() + 1);
        let mut targets = Vec::new();
        let mut pending = Vec::new();
        for (_, declaration) in self.ast.declarations() {
            offsets.push(targets.len());
            match declaration.kind {
                Decl::Global { value, .. } | Decl::Derive { value, .. } => {
                    pending.push(Item::Expr(value))
                }
                Decl::Function { params, body, .. } => {
                    pending.push(Item::Block(body));
                    pending.extend(
                        self.ast
                            .fields(params)
                            .iter()
                            .map(|param| Item::Name(param.ty.name)),
                    );
                }
                Decl::QueryLocal { default, .. } => pending.push(Item::Expr(default)),
                Decl::Query { terms, .. } => pending.push(Item::Terms(terms)),
                Decl::Projection { fields, query, .. } => {
                    pending.extend(
                        self.ast
                            .values(fields)
                            .iter()
                            .map(|field| Item::Expr(field.value)),
                    );
                    for term in self.ast.terms(query) {
                        if let Selector::Name(name) = term.selector
                            && let Some(other) = self.find(name)
                            && let Decl::Projection { .. } = self.ast.declaration(other).kind
                        {
                            targets.push(other.index());
                        }
                    }
                }
                _ => continue,
            }
            while let Some(item) = pending.pop() {
                let Some(name) = item.expand(self.ast, &mut pending) else {
                    continue;
                };
                if let Some(set) = self.overloads.get(&name.symbol) {
                    targets.extend(set.iter().map(|id| id.index()));
                } else if let Some(other) = self.find(name)
                    && matches!(
                        self.ast.declaration(other).kind,
                        Decl::Function { .. }
                            | Decl::Global { .. }
                            | Decl::Derive { .. }
                            | Decl::Projection { .. }
                            | Decl::Query { .. }
                    )
                {
                    targets.push(other.index());
                }
            }
        }
        offsets.push(targets.len());
        let edges = Edges { offsets, targets };
        postorder(self.visits.len(), |node| edges.at(node))
    }

    pub(super) fn check_record_types(&mut self) {
        let mut states = vec![Visit::New; self.hir.declarations.len()];
        let mut pending = Vec::new();
        for root in 0..states.len() {
            let fields = self.hir.declarations[root].fields.clone();
            if states[root] != Visit::New || fields.is_empty() {
                continue;
            }
            states[root] = Visit::Active;
            pending.push((root, fields, None));
            while let Some((node, fields, _)) = pending.last_mut() {
                let Some(field) = fields.next() else {
                    states[*node] = Visit::Done;
                    pending.pop();
                    continue;
                };
                let field = &self.hir.fields[field as usize];
                let Type::Record(child) = field.ty else {
                    continue;
                };
                match states[child.index()] {
                    Visit::New => {
                        states[child.index()] = Visit::Active;
                        pending.push((
                            child.index(),
                            self.hir.declarations[child.index()].fields.clone(),
                            Some(field.span),
                        ));
                    }
                    Visit::Active => {
                        let mut diagnostic = Diagnostic::new(
                            "E317",
                            field.span,
                            "a record cannot contain itself by value",
                        );
                        for &(node, _, span) in pending.iter().rev().take(8) {
                            if node == child.index() {
                                break;
                            }
                            if let Some(span) = span {
                                diagnostic = diagnostic.note(span, "nested field on the cycle");
                            }
                        }
                        self.diagnostics.push(diagnostic);
                    }
                    Visit::Done => {}
                }
            }
        }
    }

    pub(super) fn check_calls(&mut self) {
        if self.calls.is_empty() {
            self.hir.call_groups = (0..self.visits.len() as u32).collect();
            return;
        }
        let count = self.visits.len();
        let pairs = self
            .calls
            .iter()
            .map(|&(caller, callee, _)| (caller.index(), callee.index()));
        let groups = strongly_connected(count, pairs);
        let mut reported = vec![false; count];
        for &(caller, callee, span) in &self.calls {
            if groups[caller.index()] != groups[callee.index()] {
                continue;
            }
            let node = self.ast.declaration(caller);
            if self.hir.declarations[caller.index()].inline_function
                && !std::mem::replace(&mut reported[caller.index()], true)
            {
                self.diagnostics.push(
                    Diagnostic::new(
                        "E342",
                        node.span,
                        "recursive functions cannot require inlining",
                    )
                    .note(span, "call within the recursive group")
                    .note(self.ast.declaration(callee).span, "callee declared here"),
                );
            }
            if matches!(node.kind, Decl::Function { result: None, .. })
                && !std::mem::replace(&mut reported[caller.index()], true)
            {
                self.diagnostics.push(
                    Diagnostic::new(
                        "E312",
                        node.span,
                        "recursive functions need an explicit return type",
                    )
                    .note(span, "call within the recursive group")
                    .note(self.ast.declaration(callee).span, "callee declared here"),
                );
            }
        }
        self.hir.call_groups = groups.into_iter().map(|index| index as u32).collect();
    }
}

enum Item {
    Name(Name),
    Terms(List<QueryTerm>),
    Expr(ExprId),
    Block(BlockId),
    Stmt(StmtId),
}

impl Item {
    fn condition(ast: &Ast<'_>, condition: Condition, pending: &mut Vec<Self>) {
        match condition {
            Condition::Group { source: expr, .. }
            | Condition::Value(expr)
            | Condition::Let { value: expr, .. }
            | Condition::View { value: expr, .. }
            | Condition::First { search: expr, .. } => pending.push(Self::Expr(expr)),
            Condition::Chain(parts) => {
                for &part in ast.conditions(parts) {
                    Self::condition(ast, part, pending);
                }
            }
        }
    }

    fn expand(self, ast: &Ast<'_>, pending: &mut Vec<Self>) -> Option<Name> {
        match self {
            Self::Name(name) => return Some(name),
            Self::Terms(terms) => {
                pending.extend(
                    ast.terms(terms)
                        .iter()
                        .filter_map(|term| match term.selector {
                            Selector::Name(name)
                            | Selector::Lookup {
                                component: name, ..
                            } => Some(Self::Name(name)),
                            Selector::Pair {
                                target: QueryTarget::Value(value),
                                ..
                            } => Some(Self::Expr(value)),
                            Selector::Pair { .. } => None,
                            Selector::From(value) => Some(Self::Expr(value)),
                        }),
                )
            }
            Self::Block(id) => pending.extend(
                ast.instructions(ast.block(id).kind)
                    .iter()
                    .copied()
                    .map(Self::Stmt),
            ),
            Self::Stmt(id) => match ast.statement(id).kind {
                Stmt::Block(block) => pending.push(Self::Block(block)),
                Stmt::For {
                    terms,
                    query,
                    source,
                    filter,
                    body,
                } => {
                    pending.push(Self::Block(body));
                    pending.extend(filter.map(Self::Expr));
                    pending.push(match (query, source) {
                        (Some(query), _) => Self::Name(query),
                        (None, Some(source)) => Self::Expr(source),
                        (None, None) => Self::Terms(terms),
                    });
                }
                Stmt::Range {
                    start, end, body, ..
                } => pending.extend([Self::Expr(start), Self::Expr(end), Self::Block(body)]),
                Stmt::Bind { ty, value, .. } => {
                    pending.push(Self::Expr(value));
                    pending.extend(ty.map(|ty| Self::Name(ty.name)));
                }
                Stmt::Expr(value) | Stmt::Despawn(value) | Stmt::Return(Some(value)) => {
                    pending.push(Self::Expr(value))
                }
                Stmt::Assign { target, value, .. } => {
                    pending.extend([Self::Expr(target), Self::Expr(value)])
                }
                Stmt::While { condition, body } => {
                    pending.extend([Self::Expr(condition), Self::Block(body)])
                }
                Stmt::ParallelFor {
                    start,
                    end,
                    body,
                    partition,
                    ..
                } => {
                    pending.extend(partition.into_iter().flatten().map(Self::Expr));
                    pending.extend([Self::Expr(start), Self::Expr(end), Self::Block(body)]);
                }
                Stmt::Match {
                    scrutinee, arms, ..
                } => {
                    pending.push(Self::Expr(scrutinee));
                    for arm in ast.arms(arms) {
                        pending.push(Self::Block(arm.body));
                        pending.extend(ast.patterns(arm.patterns).iter().filter_map(|pattern| {
                            match *pattern {
                                Pattern::Value(expr) => Some(Self::Expr(expr)),
                                _ => None,
                            }
                        }));
                    }
                }
                Stmt::If {
                    condition,
                    body,
                    alternative,
                } => {
                    Self::condition(ast, condition, pending);
                    pending.push(Self::Block(body));
                    match alternative {
                        Some(Else::Block(block)) => pending.push(Self::Block(block)),
                        Some(Else::If(stmt)) => pending.push(Self::Stmt(stmt)),
                        None => {}
                    }
                }
                Stmt::Unless {
                    condition,
                    otherwise,
                } => {
                    Self::condition(ast, condition, pending);
                    pending.push(Self::Block(otherwise));
                }
                Stmt::Emit { fields, .. } => pending.extend(
                    ast.values(fields)
                        .iter()
                        .map(|field| Self::Expr(field.value)),
                ),
                _ => {}
            },
            Self::Expr(id) => match ast.expression(id).kind {
                Expr::Name(name) => return Some(name),
                Expr::Group(value)
                | Expr::Unary { arg: value, .. }
                | Expr::Cast { value, .. }
                | Expr::Pair { target: value, .. }
                | Expr::Member { base: value, .. } => pending.push(Self::Expr(value)),
                Expr::Access { base, key } => {
                    pending.push(Self::Expr(base));
                    match key {
                        WorldKey::Pair { target, .. } => pending.push(Self::Expr(target)),
                        WorldKey::Component(name) => return Some(name),
                    }
                }
                Expr::Binary { left, right, .. } => {
                    pending.extend([Self::Expr(left), Self::Expr(right)])
                }
                Expr::If {
                    condition,
                    then,
                    otherwise,
                } => pending.extend([
                    Self::Expr(condition),
                    Self::Expr(then),
                    Self::Expr(otherwise),
                ]),
                Expr::ArrayFor {
                    start, end, item, ..
                } => pending.extend([Self::Expr(start), Self::Expr(end), Self::Expr(item)]),
                Expr::Match { scrutinee, arms } => {
                    pending.push(Self::Expr(scrutinee));
                    for arm in ast.value_arms(arms) {
                        pending.push(Self::Expr(arm.value));
                        for pattern in ast.patterns(arm.patterns) {
                            if let Pattern::Value(value) = pattern {
                                pending.push(Self::Expr(*value));
                            }
                        }
                    }
                }
                Expr::Array(items) => {
                    pending.extend(ast.args(items).iter().copied().map(Self::Expr))
                }
                Expr::Call { callee, args } => {
                    pending.push(Self::Expr(callee));
                    pending.extend(ast.args(args).iter().copied().map(Self::Expr));
                }
                Expr::Extent(index) => pending.extend(
                    ast.extents[index as usize]
                        .args
                        .iter()
                        .map(|arg| Self::Expr(arg.value)),
                ),
                Expr::Search(index) => {
                    let search = ast.searches[index as usize];
                    pending.extend(search.filter.into_iter().chain(search.key).map(Self::Expr));
                    pending.push(match search.query {
                        Some(query) => Self::Name(query),
                        None => Self::Terms(search.terms),
                    });
                }
                Expr::Changed(args) => {
                    pending.extend(ast.args(args).iter().copied().map(Self::Expr))
                }
                Expr::Record { fields, .. } => pending.extend(
                    ast.values(fields)
                        .iter()
                        .map(|field| Self::Expr(field.value)),
                ),
                Expr::SpawnValue { value, entries, .. } => {
                    pending.push(Self::Expr(value));
                    for entry in ast.entries(entries) {
                        pending.extend(entry.value.map(Self::Expr));
                        if let WorldKey::Pair { target, .. } = entry.key {
                            pending.push(Self::Expr(target));
                        }
                    }
                }
                Expr::Spawn { entries, .. } => {
                    for entry in ast.entries(entries) {
                        pending.extend(entry.value.map(Self::Expr));
                        if let WorldKey::Pair { target, .. } = entry.key {
                            pending.push(Self::Expr(target));
                        }
                    }
                }
                Expr::String(parts) => {
                    pending.extend(ast.parts(parts).iter().filter_map(|part| match part {
                        StringPart::Interpolation(expr) => Some(Self::Expr(*expr)),
                        _ => None,
                    }))
                }
                _ => {}
            },
        }
        None
    }
}
