mod borrow;
mod conflicts;
mod effects;
mod facts;
mod reactive;
mod schedule;
mod trace;
mod transitions;

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use crate::ir::*;
use crate::source::{Diagnostic, Diagnostics, Span};
use crate::syntax::ast::{Assign, Binary, DeclId, Direction, Filter, PassMode, Unary};

use super::graph::Edges;

struct Pass<'a> {
    hir: &'a Hir,
    #[cfg(feature = "frontend-profile")]
    work: &'a mut crate::profile::Work,
    out: Analysis,
    diagnostics: &'a mut Diagnostics,
    paths: HashMap<AccessPath, AccessId>,
    summaries: Vec<Summary>,
    events: Vec<Event>,
    flows: Vec<Range<u32>>,
    expression_traces: Vec<(usize, Range<usize>)>,
    checked_assignments: Vec<(FlowId, RuntimeCheck)>,
    track_loans: bool,
    flow_owner: Vec<Option<DeclId>>,
    flow_conditional: Vec<bool>,
    local_rows: Vec<Option<LocalId>>,
    pair_targets: Vec<Option<LocalId>>,
    bindings: Vec<Option<ValueId>>,
    modified_handles: Vec<bool>,
    access_cache: Vec<Option<AccessId>>,
    alias_modes: Vec<Option<AccessMode>>,
    conditional: bool,
}

#[derive(Default)]
struct Summary {
    direct: Vec<EffectId>,
    effects: Vec<EffectId>,
    calls: Vec<(ValueId, bool)>,
    guard_direct: usize,
    guard_calls: usize,
}

#[derive(Clone, Copy)]
enum Event {
    Access(AccessId, AccessMode, Site, Option<LocalId>),
    Borrow(Loan),
    Call(ValueId, DeclId),
}

pub(super) fn run(
    hir: &Hir,
    diagnostics: &mut Diagnostics,
    #[cfg(feature = "frontend-profile")] work: &mut crate::profile::Work,
) -> Analysis {
    let mut pass = Pass {
        hir,
        #[cfg(feature = "frontend-profile")]
        work,
        out: Analysis::default(),
        diagnostics,
        paths: HashMap::new(),
        summaries: (0..hir.declarations.len() + hir.fields.len())
            .map(|_| Summary::default())
            .collect(),
        events: Vec::new(),
        flows: vec![0..0; hir.flows.len()],
        expression_traces: Vec::new(),
        checked_assignments: Vec::new(),
        track_loans: hir
            .flows
            .iter()
            .any(|node| matches!(node.kind, Flow::Present { .. } | Flow::QueryNext { .. }))
            || hir
                .declarations
                .iter()
                .any(|declaration| !declaration.row_locals.is_empty())
            || hir.values.iter().any(|value| {
                matches!(
                    value.operation,
                    Operation::Unary(Unary::Borrow | Unary::BorrowMut, _)
                )
            }),
        flow_owner: vec![None; hir.flows.len()],
        flow_conditional: vec![true; hir.flows.len()],
        local_rows: vec![None; hir.locals.len()],
        pair_targets: vec![None; hir.locals.len()],
        bindings: vec![None; hir.locals.len()],
        modified_handles: vec![false; hir.locals.len()],
        access_cache: vec![None; hir.values.len()],
        alias_modes: vec![None; hir.locals.len()],
        conditional: false,
    };
    pass.collect();
    let predecessors =
        (pass.track_loans || !pass.checked_assignments.is_empty()).then(|| pass.predecessors());
    if !pass.checked_assignments.is_empty() {
        pass.numeric_facts(predecessors.as_ref().unwrap());
    }
    let definitions = pass.track_loans.then(|| pass.loan_definitions());
    if let Some(definitions) = &definitions {
        pass.record_bindings(definitions);
    }
    pass.propagate();
    if let Some(definitions) = &definitions {
        pass.check_borrows(predecessors.as_ref().unwrap(), definitions);
    }
    let schedule = pass.schedule();
    #[cfg(feature = "frontend-profile")]
    {
        pass.work.order_nodes = pass.out.slots.len()
            + pass.out.phases.len()
            + pass.out.enter_hooks.len()
            + pass.out.exit_hooks.len();
        pass.work.order_edges = schedule.edges.len();
    }
    pass.reactive();
    pass.transitions();
    pass.check_order(&schedule);
    pass.finish(&schedule);
    pass.out
}

impl Pass<'_> {
    fn span(&self, site: Site) -> Span {
        match site {
            Site::Value(id) => self.hir.values[id.index()].span,
            Site::Flow(id) => self.hir.flows[id.index()].span,
            Site::Declaration(id) => self.hir.declaration_info[id.index()].span,
        }
    }

    fn kind(&self, id: DeclId) -> DeclarationKind {
        self.hir.declaration_info[id.index()].kind
    }

    fn intern(&mut self, path: AccessPath) -> AccessId {
        if let Some(&id) = self.paths.get(&path) {
            return id;
        }
        let id = AccessId(self.out.accesses.len() as u32);
        self.out.accesses.push(path.clone());
        self.paths.insert(path, id);
        id
    }

    fn terms(&self, query: QueryId) -> &[Term] {
        slice(
            &self.hir.terms,
            self.hir.queries[query.index()].terms.clone(),
        )
    }

    fn effect(
        &mut self,
        kind: EffectKind,
        site: Site,
        via: Option<(ValueId, EffectId)>,
        conditional: bool,
    ) -> EffectId {
        let id = EffectId(self.out.effects.len() as u32);
        self.out.effects.push(Effect {
            kind,
            site,
            span: self.span(site),
            via,
            conditional,
        });
        id
    }

    fn direct(&mut self, owner: usize, kind: EffectKind, site: Site) {
        let id = self.effect(kind, site, None, self.conditional);
        self.summaries[owner].direct.push(id);
    }

    #[cold]
    fn witness(&self, mut diagnostic: Diagnostic, mut effect: EffectId) -> Diagnostic {
        while let Some((call, next)) = self.out.effects[effect.index()].via {
            diagnostic = diagnostic.note(self.span(Site::Value(call)), "effect reaches this call");
            effect = next;
        }
        diagnostic
    }

    fn trace_range(&self, flow: usize) -> Range<usize> {
        let range = &self.flows[flow];
        range.start as usize..range.end as usize
    }

    fn predecessors(&self) -> Edges {
        Edges::from_pairs(
            self.hir.flows.len(),
            self.flow_owner
                .iter()
                .enumerate()
                .filter(|(_, owner)| owner.is_some())
                .flat_map(|(from, _)| {
                    self.hir
                        .reachable_successors(FlowId(from as u32))
                        .into_iter()
                        .flatten()
                        .map(move |to| (to.index(), from))
                }),
        )
    }
}

fn slice<T>(table: &[T], range: Range<u32>) -> &[T] {
    &table[range.start as usize..range.end as usize]
}

fn data_key(key: Key) -> DeclId {
    match key {
        Key::Component(data) | Key::Pair { relation: data, .. } => data,
    }
}
