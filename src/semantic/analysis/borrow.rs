//! Overlap of loans and accesses.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Overlap {
    Disjoint,
    Same,
    Dynamic,
}

pub(super) fn identity(left: EntityIdentity, right: EntityIdentity) -> Overlap {
    match (left, right) {
        (EntityIdentity::Static(a), EntityIdentity::Static(b)) if a != b => Overlap::Disjoint,
        (a, b) if a == b && !matches!(a, EntityIdentity::Unknown | EntityIdentity::AnyRow) => {
            Overlap::Same
        }
        _ => Overlap::Dynamic,
    }
}

pub(super) fn overlap(left: &AccessPath, right: &AccessPath) -> Overlap {
    use AccessRoot::*;
    use Overlap::*;
    if !left.fields.starts_with(&right.fields) && !right.fields.starts_with(&left.fields) {
        return Disjoint;
    }
    match (left.root, right.root) {
        (Global(a), Global(b)) if a == b => Same,
        (Local(a), Local(b)) | (Parameter(a), Parameter(b)) if a == b => Same,
        (
            Data {
                data: a,
                source: s,
                target: t,
                ..
            },
            Data {
                data: b,
                source: u,
                target: v,
                ..
            },
        ) if a == b => {
            let source = identity(s, u);
            let pair = match (t, v) {
                (None, None) => Same,
                (Some(t), Some(v)) => identity(t, v),
                _ => Disjoint,
            };
            match (source, pair) {
                (Disjoint, _) | (_, Disjoint) => Disjoint,
                (Same, Same) => Same,
                _ => Dynamic,
            }
        }
        (Parameter(_), Global(_) | Data { .. }) | (Global(_) | Data { .. }, Parameter(_)) => {
            Dynamic
        }
        _ => Disjoint,
    }
}

impl Pass<'_> {
    pub(super) fn loan_definitions(&self) -> Vec<Option<(Site, FlowId)>> {
        let mut definitions = vec![None; self.hir.locals.len()];
        for (index, flow) in self.hir.flows.iter().enumerate() {
            if self.flow_owner[index].is_none() {
                continue;
            }
            match &flow.kind {
                Flow::Present { alias, yes, .. } => {
                    definitions[alias.index()] = Some((Site::Flow(FlowId(index as u32)), *yes))
                }
                Flow::QueryNext { locals, row, .. } => {
                    for &local in slice(&self.hir.local_lists, locals.clone()) {
                        definitions[local.index()] = Some((Site::Flow(FlowId(index as u32)), *row));
                    }
                }
                _ => {}
            }
        }
        definitions
    }

    pub(super) fn record_bindings(&mut self, definitions: &[Option<(Site, FlowId)>]) {
        for (index, definition) in definitions.iter().enumerate() {
            let (Some((Site::Flow(flow), _)), Some(mode)) = (definition, self.alias_modes[index])
            else {
                continue;
            };
            let Some(owner) = self.flow_owner[flow.index()] else {
                continue;
            };
            if !matches!(self.kind(owner), DeclarationKind::Function) {
                continue;
            }
            let local = LocalId(index as u32);
            // An optional local just reborrows the loan established by its scan.
            if self.parent_alias(local).is_some() {
                continue;
            }
            let access = self.local_path(local);
            let site = Site::Flow(*flow);
            let effect = self.effect(
                EffectKind::Acquire(access, mode, Some(local)),
                site,
                None,
                true,
            );
            self.summaries[owner.index()].direct.push(effect);
        }
    }

    pub(super) fn check_borrows(&mut self, preds: &Edges, definitions: &[Option<(Site, FlowId)>]) {
        let count = self.hir.flows.len();
        let mut guard_used = HashSet::new();
        for (_, trace) in &self.expression_traces {
            guard_used.extend(
                self.events[trace.clone()]
                    .iter()
                    .filter_map(|&event| used(event)),
            );
        }
        let mut live = HashSet::new();
        let mut pending = Vec::new();
        for index in 0..count {
            for event in &self.events[self.trace_range(index)] {
                let mut local = used(*event);
                while let Some(id) = local {
                    if definitions[id.index()].is_some()
                        && self.is_loan(id)
                        && live.insert((index, id))
                    {
                        pending.push((index, id));
                    }
                    local = self.parent_alias(id);
                }
            }
        }
        let mut cursor = 0;
        while let Some(&(flow, local)) = pending.get(cursor) {
            cursor += 1;
            if definitions[local.index()].is_some_and(|(_, entry)| entry.index() == flow) {
                continue;
            }
            for &pred in preds.at(flow) {
                if live.insert((pred, local)) {
                    pending.push((pred, local));
                }
            }
        }

        pending.sort_unstable_by_key(|&(flow, local)| (flow, local.index()));
        let mut loans = vec![None; self.hir.locals.len()];
        for (index, definition) in definitions.iter().enumerate() {
            let local = LocalId(index as u32);
            if let (Some((binding, start)), Some(mode)) = (definition, self.alias_modes[index])
                && self.is_loan(local)
                && (live.contains(&(start.index(), local)) || guard_used.contains(&local))
            {
                let loan = Loan {
                    alias: Some(local),
                    access: self.local_path(local),
                    mode,
                    start: *binding,
                    parent: self.parent_alias(local),
                    until_return: None,
                };
                loans[index] = Some(loan);
                self.out.loans.push(loan);
            }
        }

        self.out
            .live_loans
            .extend(pending.iter().map(|&(flow, alias)| LiveLoan {
                flow: FlowId(flow as u32),
                alias,
            }));
        let mut active = Vec::new();
        let mut last_use = HashMap::<LocalId, usize>::new();
        let mut cursor = 0;
        for index in 0..count {
            let start = cursor;
            while pending.get(cursor).is_some_and(|&(flow, _)| flow == index) {
                cursor += 1;
            }
            active.clear();
            last_use.clear();
            let flow = FlowId(index as u32);
            let range = self.trace_range(index);
            for event_index in range.clone() {
                let mut local = used(self.events[event_index]);
                while let Some(id) = local {
                    last_use.insert(id, event_index);
                    local = self.parent_alias(id);
                }
            }
            for &(_, local) in &pending[start..cursor] {
                if let Some(loan) = loans[local.index()] {
                    let end = if self
                        .hir
                        .reachable_successors(flow)
                        .into_iter()
                        .flatten()
                        .any(|to| live.contains(&(to.index(), local)))
                    {
                        usize::MAX
                    } else {
                        last_use.get(&local).copied().unwrap_or(0)
                    };
                    if end != usize::MAX
                        && let Some(&use_at) = last_use.get(&local)
                    {
                        self.loan_end(local, use_at);
                    }
                    active.push((loan, end));
                }
            }
            for pos in range {
                self.check_event(self.events[pos], pos, &mut active);
            }
            match &self.hir.flows[index].kind {
                Flow::Present { alias, yes, .. } => {
                    if let Some(loan) = loans[alias.index()] {
                        self.check_binding(loan, *yes, &live, &active);
                    }
                }
                Flow::QueryNext { locals, row, .. } => {
                    let mut issued = Vec::new();
                    for &local in slice(&self.hir.local_lists, locals.clone()) {
                        if let Some(loan) = loans[local.index()] {
                            self.check_binding(loan, *row, &live, &active);
                            for &first in &issued {
                                self.conflict(first, loan);
                            }
                            issued.push(loan);
                        }
                    }
                }
                _ => {}
            }
        }

        // A row system binds its loans before evaluating the per-row guard.
        // A guard-only loan ends at its last use in that expression.
        for declaration in &self.hir.declarations {
            if declaration.root.is_some() {
                continue;
            }
            let locals = slice(&self.hir.local_lists, declaration.row_locals.clone());
            active.clear();
            for &local in locals {
                if let Some(loan) = loans[local.index()] {
                    for &(first, _) in &active {
                        self.conflict(first, loan);
                    }
                    active.push((loan, usize::MAX));
                }
            }
        }
        for index in 0..self.expression_traces.len() {
            active.clear();
            last_use.clear();
            let (owner, range) = self.expression_traces[index].clone();
            if let Some(declaration) = self.hir.declarations.get(owner)
                && let Some(root) = declaration.root
            {
                let entry = match self.hir.flows[root.index()].kind {
                    Flow::QueryStart { next, .. } => match self.hir.flows[next.index()].kind {
                        Flow::QueryNext { row, .. } => row,
                        _ => unreachable!("query iterator"),
                    },
                    _ => root,
                };
                for pos in range.clone() {
                    if let Some(local) = used(self.events[pos]) {
                        last_use.insert(local, pos);
                    }
                }
                for &local in slice(&self.hir.local_lists, declaration.row_locals.clone()) {
                    if let Some(loan) = loans[local.index()] {
                        if live.contains(&(entry.index(), local)) {
                            active.push((loan, usize::MAX));
                        } else if let Some(&end) = last_use.get(&local) {
                            self.loan_end(local, end);
                            active.push((loan, end));
                        }
                    }
                }
            }
            for pos in range {
                self.check_event(self.events[pos], pos, &mut active);
            }
        }
    }

    fn loan_end(&mut self, alias: LocalId, event: usize) {
        let (after, mode) = match self.events[event] {
            Event::Access(_, mode, site, _) => (site, mode),
            Event::Borrow(argument) => (argument.start, argument.mode),
            Event::Call(..) => unreachable!(),
        };
        self.out.loan_ends.push(LoanEnd { alias, after, mode });
    }

    pub(super) fn is_loan(&self, local: LocalId) -> bool {
        let info = self.hir.locals[local.index()];
        matches!(info.ty, Type::Record(_))
            && matches!(info.origin, Origin::Presence(_) | Origin::Query(..))
    }

    fn check_event(&mut self, event: Event, pos: usize, active: &mut Vec<(Loan, usize)>) {
        match event {
            Event::Borrow(loan) => {
                for &(first, end) in active.iter() {
                    if end >= pos {
                        self.conflict(first, loan);
                    }
                }
                self.out.loans.push(loan);
                active.push((loan, usize::MAX));
            }
            Event::Access(access, mode, start, parent) => {
                if mode != AccessMode::Presence {
                    for &(first, end) in active.iter() {
                        if end >= pos && !self.checked_alias(first.alias, parent, active) {
                            self.conflict(
                                first,
                                Loan {
                                    alias: None,
                                    access,
                                    mode,
                                    start,
                                    parent,
                                    until_return: None,
                                },
                            );
                        }
                    }
                }
            }
            Event::Call(call, callee) => {
                if active.iter().any(|&(_, end)| end >= pos) {
                    for index in 0..self.summaries[callee.index()].effects.len() {
                        let id = self.summaries[callee.index()].effects[index];
                        let effect = self.out.effects[id.index()];
                        let (access, mode, alias) = match effect.kind {
                            EffectKind::Acquire(access, mode, alias) => (access, mode, alias),
                            EffectKind::Access(
                                access,
                                mode @ (AccessMode::Read | AccessMode::Write),
                            ) => {
                                if let Site::Value(value) = effect.site
                                    && self
                                        .local_base(value)
                                        .is_some_and(|local| self.is_loan(local))
                                {
                                    // The callee's binding effect checks the whole loan at acquisition.
                                    continue;
                                }
                                (access, mode, None)
                            }
                            _ => continue,
                        };
                        if !matches!(
                            self.out.accesses[access.index()].root,
                            AccessRoot::Parameter(_)
                        ) {
                            let access = self.instantiate(access, call, callee.index()).unwrap();
                            for &(first, end) in active.iter() {
                                if end >= pos {
                                    self.conflict_at(
                                        first,
                                        Loan {
                                            alias,
                                            access,
                                            mode,
                                            start: effect.site,
                                            parent: None,
                                            until_return: None,
                                        },
                                        Some((call, id)),
                                    );
                                }
                            }
                        }
                    }
                }
                active.retain(|(loan, _)| loan.until_return != Some(call));
            }
        }
    }

    fn checked_alias(
        &self,
        first: Option<LocalId>,
        second: Option<LocalId>,
        active: &[(Loan, usize)],
    ) -> bool {
        let (Some(first), Some(second)) = (first, second) else {
            return false;
        };
        if first == second || !active.iter().any(|(loan, _)| loan.alias == Some(second)) {
            return false;
        }
        let mut parent = self.parent_alias(first);
        while let Some(id) = parent {
            if id == second {
                return false;
            }
            parent = self.parent_alias(id);
        }
        true
    }

    fn check_binding(
        &mut self,
        loan: Loan,
        yes: FlowId,
        live: &HashSet<(usize, LocalId)>,
        active: &[(Loan, usize)],
    ) {
        for &(first, _) in active {
            if first
                .alias
                .is_some_and(|id| live.contains(&(yes.index(), id)))
            {
                self.conflict(first, loan);
            }
        }
    }

    /// Whether a value of the type `inner` is one of `outer` or lies inside it,
    /// also in an array or a buffer.
    fn holds(&self, outer: Type, inner: Type) -> bool {
        let mut pending = vec![outer];
        let mut seen = HashSet::new();
        while let Some(ty) = pending.pop() {
            if ty == inner {
                return true;
            }
            match ty {
                Type::Array(shape) | Type::Buffer(shape) => {
                    pending.push(self.hir.arrays[shape.index()].element);
                }
                Type::Record(id) if seen.insert(id) => {
                    let fields = self.hir.declarations[id.index()].fields.clone();
                    pending.extend(fields.map(|field| self.hir.fields[field as usize].ty));
                }
                _ => {}
            }
        }
        false
    }

    fn conflict(&mut self, first: Loan, second: Loan) {
        self.conflict_at(first, second, None);
    }

    fn conflict_at(
        &mut self,
        first: Loan,
        second: Loan,
        through_call: Option<(ValueId, EffectId)>,
    ) {
        if first.mode != AccessMode::Write && second.mode != AccessMode::Write {
            return;
        }
        let mut parent = second.parent;
        while let Some(id) = parent {
            if first.alias == Some(id) {
                return;
            }
            parent = self.parent_alias(id);
        }
        let left = &self.out.accesses[first.access.index()];
        let right = &self.out.accesses[second.access.index()];
        // A parameter can alias stored data only where a value of its type lies.
        if let (AccessRoot::Parameter(local), other) | (other, AccessRoot::Parameter(local)) =
            (left.root, right.root)
        {
            let stored = match other {
                AccessRoot::Data { data, .. } => Some(Type::Record(data)),
                AccessRoot::Global(id) => self.hir.declarations[id.index()].result,
                _ => None,
            };
            if stored.is_some_and(|stored| !self.holds(stored, self.hir.locals[local.index()].ty)) {
                return;
            }
        }
        // Whole buffer elements have stable addresses during argument
        // evaluation. Structural effects still conflict with the entire loan.
        let element_index = |loan: Loan| {
            let Site::Value(site) = loan.start else {
                return None;
            };
            let Operation::Unary(Unary::Borrow | Unary::BorrowMut, target) =
                self.hir.values[site.index()].operation
            else {
                return None;
            };
            let Operation::Index { base, index, .. } = self.hir.values[target.index()].operation
            else {
                return None;
            };
            matches!(self.hir.values[base.index()].ty, Type::Buffer(_)).then_some(index)
        };
        let mut relation = overlap(left, right);
        if relation == Overlap::Same
            && through_call.is_none()
            && let Some(a) = element_index(first)
            && let Some(b) = element_index(second)
        {
            relation = match (
                &self.hir.values[a.index()].operation,
                &self.hir.values[b.index()].operation,
            ) {
                (Operation::Literal(Constant::Int(i)), Operation::Literal(Constant::Int(j))) => {
                    if i == j {
                        Overlap::Same
                    } else {
                        Overlap::Disjoint
                    }
                }
                _ => Overlap::Dynamic,
            };
        }
        match relation {
            Overlap::Disjoint => {}
            Overlap::Same
                if !through_call
                    .is_some_and(|(_, effect)| self.out.effects[effect.index()].conditional) =>
            {
                let mut diagnostic = Diagnostic::new(
                    "E320",
                    self.span(second.start),
                    "access conflicts with an active loan",
                )
                .note(self.span(first.start), "loan starts here");
                if let Some((call, effect)) = through_call {
                    diagnostic = self.witness(
                        diagnostic.note(self.span(Site::Value(call)), "effect reaches this call"),
                        effect,
                    );
                }
                self.diagnostics.push(diagnostic);
            }
            Overlap::Same | Overlap::Dynamic => self.out.alias_checks.push(AliasCheck {
                first,
                second,
                when_present: true,
                through_call,
            }),
        }
    }
}

fn used(event: Event) -> Option<LocalId> {
    match event {
        Event::Access(_, _, _, local) => local,
        Event::Borrow(loan) => loan.parent,
        Event::Call(..) => None,
    }
}
