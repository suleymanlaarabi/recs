//! Bind residual loan comparisons to concrete access sites and call arguments.
mod routes;

use super::low::{Exit, Module, Op, Storage, Temp};
use crate::ir::{AccessMode, AccessRoot, AliasCheck, EffectId, Hir, LocalId, Site, ValueId};
use crate::source::Span;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Pointer {
    Local(LocalId),
    Argument(Temp),
    Forward(usize),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Parameter {
    pub id: usize,
    pub trace: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Forward {
    pub pointer: Pointer,
    pub parent: Option<usize>,
    pub starts: bool,
}

#[derive(Debug, PartialEq)]
pub(super) struct Check {
    pub first: Pointer,
    pub first_size: u64,
    pub offset: Option<i64>,
    pub nullable: bool,
    pub start: Span,
    pub at: Span,
    pub calls: Vec<Span>,
    pub context: Option<(usize, bool)>,
}

type CheckSite = (Site, AccessMode, Option<LocalId>);

#[derive(Default, Debug, PartialEq)]
pub(super) struct Plan {
    pub checks: HashMap<CheckSite, Vec<Check>>,
    pub parameters: Vec<Vec<Parameter>>,
    pub arguments: HashMap<(ValueId, usize), Forward>,
    pub call_locations: HashMap<ValueId, Span>,
}

impl Plan {
    pub fn bind(hir: &Hir, module: &Module<'_>) -> Self {
        let mut plan = Self {
            parameters: vec![Vec::new(); hir.declarations.len()],
            ..Self::default()
        };
        if hir.analysis.alias_checks.is_empty() {
            return plan;
        }
        let mut call_emitted = vec![false; hir.values.len()];
        let mut borrows = vec![None; hir.values.len()];
        let mut accesses = vec![0u8; hir.values.len()];
        for step in &module.steps {
            match step.op {
                Op::Borrow(temp, _, site) => {
                    borrows[site.index()] = Some(temp);
                    accesses[site.index()] |= if module.references[temp.0] == Storage::Exclusive {
                        2
                    } else {
                        1
                    };
                }
                Op::Read { place, .. } => accesses[module.places[place.0].origin.index()] |= 1,
                Op::Store(place, _) => accesses[module.places[place.0].origin.index()] |= 2,
                Op::Call(_, _, _, site) => call_emitted[site.index()] = true,
                _ => {}
            }
        }
        let mut binding_emitted = vec![false; hir.flows.len()];
        for block in &module.blocks {
            if matches!(
                block.exit,
                Exit::Present { .. }
                    | Exit::StaticPresence {
                        location: Some(_),
                        ..
                    }
                    | Exit::ScanNext { .. }
            ) {
                binding_emitted[block.origin.index()] = true;
            }
        }
        let mut parameters = 0;
        let mut calls = None;
        let mut seen = HashSet::new();
        for obligation in &hir.analysis.alias_checks {
            let first = obligation.first;
            let (pointer, ty, nullable) = match (first.alias, first.start) {
                (Some(local), _) => {
                    let local_info = hir.locals[local.index()];
                    (
                        Pointer::Local(local),
                        local_info.ty,
                        matches!(local_info.place, crate::ir::Place::Optional { .. }),
                    )
                }
                (None, Site::Value(site)) => {
                    let Some(temp) = borrows[site.index()] else {
                        continue;
                    };
                    (Pointer::Argument(temp), module.ty(temp), false)
                }
                _ => unreachable!("loan has no concrete origin"),
            };
            let mut check = Check {
                first: pointer,
                first_size: module.layouts.get(ty).size,
                offset: offset(hir, module, obligation),
                nullable,
                start: span(hir, first.start),
                at: span(hir, obligation.second.start),
                calls: Vec::new(),
                context: None,
            };
            let mut site = obligation.second.start;
            if let Some((call, effect)) = obligation.through_call {
                if !call_emitted[call.index()] {
                    continue;
                }
                let calls = calls.get_or_insert_with(|| routes::Calls::new(hir, module));
                let (leaf, origin) = calls.direct(call, effect);
                let access = if obligation.second.mode == AccessMode::Write {
                    2
                } else {
                    1
                };
                let emitted = match origin {
                    Site::Value(value) => accesses[value.index()] & access != 0,
                    Site::Flow(flow) => binding_emitted[flow.index()],
                    Site::Declaration(_) => false,
                };
                if !emitted
                    || !seen.insert((
                        call,
                        leaf,
                        origin,
                        first.start,
                        first.alias,
                        obligation.second.alias,
                        obligation.second.mode,
                    ))
                {
                    continue;
                }
                let Some(route) = calls.from(call, leaf) else {
                    continue;
                };
                site = origin;
                plan.forward(hir, call, effect, route, &mut parameters, &mut check);
            }
            plan.checks
                .entry((site, obligation.second.mode, obligation.second.alias))
                .or_default()
                .push(check);
        }
        plan
    }

    fn forward(
        &mut self,
        hir: &Hir,
        call: ValueId,
        mut effect: EffectId,
        route: routes::Route,
        next: &mut usize,
        check: &mut Check,
    ) {
        let mut ids = HashMap::with_capacity(route.nodes.len());
        for &node in &route.nodes {
            let id = *next;
            *next += 1;
            ids.insert(node, id);
            self.parameters[node.owner.index()].push(Parameter {
                id,
                trace: route.trace,
            });
        }
        for node in route.nodes {
            let id = ids[&node];
            if let Some(edges) = route.edges.get(&node) {
                for &(edge, child) in edges {
                    self.arguments.insert(
                        (edge, ids[&child]),
                        Forward {
                            pointer: Pointer::Forward(id),
                            parent: Some(id),
                            starts: false,
                        },
                    );
                    if route.trace {
                        self.call_locations
                            .insert(edge, span(hir, Site::Value(edge)));
                    }
                }
            }
        }
        let start = (call, ids[&route.start]);
        let inherited = self.arguments.get(&start).and_then(|arg| arg.parent);
        self.arguments.insert(
            start,
            Forward {
                pointer: check.first,
                parent: inherited,
                starts: true,
            },
        );
        let end = ids[&route.leaf];
        check.first = Pointer::Forward(end);
        check.nullable = true;
        if route.trace {
            self.call_locations
                .insert(call, span(hir, Site::Value(call)));
            check.context = Some((end, inherited.is_some()));
            check.offset = None;
        } else {
            check.calls.push(span(hir, Site::Value(call)));
            while let Some((call, next)) = hir.analysis.effects[effect.index()].via {
                check.calls.push(span(hir, Site::Value(call)));
                effect = next;
            }
        }
    }
}

fn offset(hir: &Hir, module: &Module<'_>, check: &AliasCheck) -> Option<i64> {
    let first = &hir.analysis.accesses[check.first.access.index()];
    let second = &hir.analysis.accesses[check.second.access.index()];
    match (first.root, second.root) {
        (AccessRoot::Data { data: a, .. }, AccessRoot::Data { data: b, .. }) if a == b => {
            let offset = |fields: &[crate::ir::FieldId]| {
                fields
                    .iter()
                    .map(|field| module.layouts.offsets[field.index()] as i64)
                    .sum::<i64>()
            };
            Some(offset(&second.fields) - offset(&first.fields))
        }
        _ => None,
    }
}

pub(super) fn span(hir: &Hir, site: Site) -> Span {
    match site {
        Site::Value(id) => hir.values[id.index()].span,
        Site::Flow(id) => hir.flows[id.index()].span,
        Site::Declaration(id) => hir.declaration_info[id.index()].span,
    }
}
