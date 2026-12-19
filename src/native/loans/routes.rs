//! HIR effect summaries retain one witness per effect. Bind every call path
//! that can reach the access through an independent address.
use crate::ir::{AccessRoot, EffectId, EffectKind, Hir, LocalId, Operation, Origin, Site, ValueId};
use crate::native::low::{Module, Op};
use crate::syntax::ast::{DeclId, PassMode, Unary};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum Root {
    Independent,
    Parameter(LocalId),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) struct State {
    pub owner: DeclId,
    root: Root,
}

#[derive(Clone, Copy)]
struct Edge {
    caller: DeclId,
    site: ValueId,
}

pub(super) struct Calls<'a> {
    hir: &'a Hir,
    incoming: Vec<Vec<Edge>>,
}

pub(super) struct Route {
    pub start: State,
    pub leaf: State,
    /// Nodes are visited in deterministic discovery order.
    pub nodes: Vec<State>,
    pub edges: HashMap<State, Vec<(ValueId, State)>>,
    pub trace: bool,
}

impl<'a> Calls<'a> {
    pub fn new(hir: &'a Hir, module: &Module<'_>) -> Self {
        let mut owners = vec![None; module.temps.len()];
        for (index, function) in module.functions.iter().enumerate() {
            if let Some(function) = function {
                owners[function.temps.clone()].fill(Some(DeclId::from_index(index)));
            }
        }
        for (&index, projection) in &module.projections {
            for (_, field) in &projection.fields {
                owners[field.temps.clone()].fill(Some(DeclId::from_index(index)));
            }
        }
        let mut incoming = vec![Vec::new(); hir.declarations.len()];
        for step in &module.steps {
            if let Op::Call(out, callee, _, site) = step.op {
                incoming[callee.index()].push(Edge {
                    caller: owners[out.0].expect("call owner"),
                    site,
                });
            }
        }
        Self { hir, incoming }
    }

    pub fn direct(&self, call: ValueId, mut effect: EffectId) -> (State, Site) {
        let mut owner = callee(self.hir, call);
        while let Some((inner, next)) = self.hir.analysis.effects[effect.index()].via {
            owner = callee(self.hir, inner);
            effect = next;
        }
        let effect = self.hir.analysis.effects[effect.index()];
        let (EffectKind::Access(access, _) | EffectKind::Acquire(access, ..)) = effect.kind else {
            unreachable!("loan conflict requires an access or acquisition effect");
        };
        let root = match self.hir.analysis.accesses[access.index()].root {
            AccessRoot::Parameter(local) => Root::Parameter(local),
            AccessRoot::Global(_) | AccessRoot::Data { .. } => Root::Independent,
            AccessRoot::Local(_) => unreachable!("local access effect"),
        };
        (State { owner, root }, effect.site)
    }

    pub fn from(&self, call: ValueId, leaf: State) -> Option<Route> {
        let start = State {
            owner: callee(self.hir, call),
            root: Root::Independent,
        };
        let mut edges = HashMap::<State, Vec<(ValueId, State)>>::new();
        let mut seen = HashSet::from([leaf]);
        let mut pending = vec![leaf];
        let mut cursor = 0;
        while let Some(&state) = pending.get(cursor) {
            cursor += 1;
            for &edge in &self.incoming[state.owner.index()] {
                let Some(root) = self.caller_root(edge.site, state) else {
                    continue;
                };
                let caller = State {
                    owner: edge.caller,
                    root,
                };
                edges.entry(caller).or_default().push((edge.site, state));
                if seen.insert(caller) {
                    pending.push(caller);
                }
            }
        }
        assert!(
            seen.contains(&start),
            "effect witness must reach the access"
        );
        seen.clear();
        seen.insert(start);
        pending.clear();
        pending.push(start);
        cursor = 0;
        let mut trace = false;
        while let Some(state) = pending.get(cursor) {
            cursor += 1;
            if let Some(edges) = edges.get(state) {
                trace |= edges.len() != 1;
                for &(_, child) in edges {
                    if seen.insert(child) {
                        pending.push(child);
                    } else {
                        trace = true;
                    }
                }
            }
        }
        Some(Route {
            start,
            leaf,
            nodes: pending,
            edges,
            trace,
        })
    }

    fn caller_root(&self, call: ValueId, state: State) -> Option<Root> {
        let Root::Parameter(parameter) = state.root else {
            return Some(Root::Independent);
        };
        let Operation::Call(_, ref args) = self.hir.values[call.index()].operation else {
            unreachable!("verified call");
        };
        let offset = parameter.0 - self.hir.declarations[state.owner.index()].parameters.start;
        let argument = self.hir.operands[(args.start + offset) as usize];
        let Operation::Unary(Unary::Borrow | Unary::BorrowMut, mut input) =
            self.hir.values[argument.index()].operation
        else {
            unreachable!("reference argument");
        };
        loop {
            match self.hir.values[input.index()].operation {
                Operation::Field(base, _) | Operation::Index { base, .. } => input = base,
                Operation::Global(_) => return Some(Root::Independent),
                Operation::Local(local) => {
                    return match self.hir.locals[local.index()].origin {
                        Origin::Parameter(PassMode::Shared | PassMode::Exclusive) => {
                            Some(Root::Parameter(local))
                        }
                        Origin::Query(..) | Origin::Presence(_)
                            if matches!(
                                self.hir.locals[local.index()].ty,
                                crate::ir::Type::Record(_)
                            ) =>
                        {
                            Some(Root::Independent)
                        }
                        _ => None,
                    };
                }
                _ => unreachable!("borrow place"),
            }
        }
    }
}

fn callee(hir: &Hir, call: ValueId) -> DeclId {
    let Operation::Call(callee, _) = hir.values[call.index()].operation else {
        unreachable!("verified call");
    };
    callee
}
