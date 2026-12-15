//! Bind relation operations and initial values used by reachable native work.
use super::commands::{Action, SpawnPair};
use super::low::{Exit, Module, Presence};
use crate::ir::{DeclarationKind, Hir, InitialEntry, StaticKey};
use crate::syntax::ast::DeclId;
use std::collections::BTreeMap;

#[derive(Debug, PartialEq)]
pub(super) struct Relation {
    pub exclusive: bool,
    pub route: usize,
    pub indexes: u8,
    pub declaration: crate::source::Span,
    pub acyclic: bool,
    pub data: bool,
    pub add: bool,
    pub remove: bool,
    pub spawn: bool,
    pub overrides: bool,
    pub initial: Vec<(DeclId, InitialEntry)>,
}

const SOURCE: u8 = 1;
const TARGET: u8 = 2;
const IDENTITY: u8 = 4;

pub(super) type Plan = BTreeMap<usize, Relation>;

pub(super) fn plan(hir: &Hir, module: &Module<'_>) -> Plan {
    let mut used = Plan::new();
    for projection in module.projections.values() {
        for term in &projection.pairs {
            use_relation(&mut used, hir, term.relation).indexes |= if term.target.is_some() {
                IDENTITY
            } else {
                SOURCE
            };
        }
        for &(local, binding) in &projection.bindings {
            if let super::world::Binding::PairData { relation, .. } = binding
                && module.world_use.locals[local.index()]
            {
                use_relation(&mut used, hir, relation).data = true;
            }
        }
    }
    let feedback_scans = module.feedback_scans().collect::<Vec<_>>();
    for id in module.feedback_projections(&feedback_scans) {
        for term in &module.projections[&id].pairs {
            use_relation(&mut used, hir, term.relation).indexes |= SOURCE;
        }
    }
    for (id, scan) in module.scans.iter().enumerate() {
        if !scan.tables.is_empty() || module.commands.creates_tables() {
            for term in &scan.pairs {
                let plan = use_relation(&mut used, hir, term.relation);
                if feedback_scans.contains(&id) {
                    plan.indexes |= SOURCE;
                }
                plan.indexes |= match (scan.pair_driver, term.target) {
                    (true, Some(_)) => TARGET,
                    (true, None) => 0,
                    (false, Some(_)) => IDENTITY,
                    (false, None) => SOURCE,
                };
            }
            for &(local, binding) in &scan.bindings {
                if let super::world::Binding::PairData { relation, .. } = binding
                    && module.world_use.locals[local.index()]
                {
                    use_relation(&mut used, hir, relation).data = true;
                }
            }
        }
    }
    for block in &module.blocks {
        if let Exit::Present {
            input: Presence::Pair { relation, .. },
            alias,
            ..
        } = block.exit
        {
            let plan = use_relation(&mut used, hir, relation);
            plan.data |= module.world_use.locals[alias.index()];
            plan.indexes |= IDENTITY;
        }
    }
    for command in &module.commands.commands {
        match &command.action {
            Action::Pair { relation, add, .. } => {
                let plan = use_relation(&mut used, hir, *relation);
                plan.add |= *add;
                plan.remove |= !*add;
                plan.indexes |= IDENTITY;
            }
            Action::Spawn { pairs, .. } => {
                for pair in pairs {
                    let (SpawnPair::Prepared(relation, ..) | SpawnPair::Override(relation, ..)) =
                        pair;
                    let plan = use_relation(&mut used, hir, *relation);
                    plan.spawn = true;
                    if matches!(pair, SpawnPair::Override(..)) {
                        plan.overrides = true;
                        plan.indexes |= IDENTITY;
                    }
                }
            }
            _ => {}
        }
    }
    if used.is_empty() {
        return used;
    }
    for &source in &module.world.entities {
        for index in hir.declarations[source.index()].initial_entries.clone() {
            let entry = hir.initial_entries[index as usize];
            if let StaticKey::Pair(relation, _) = entry.key
                && let Some(plan) = used.get_mut(&relation.index())
            {
                plan.initial.push((source, entry));
            }
        }
    }
    for (route, plan) in used.values_mut().enumerate() {
        plan.route = route;
        if plan.exclusive && plan.indexes & IDENTITY != 0 {
            plan.indexes = (plan.indexes & !IDENTITY) | SOURCE;
        }
        if plan.add && plan.acyclic {
            plan.indexes |= SOURCE;
        }
    }
    used
}

fn use_relation<'a>(used: &'a mut Plan, hir: &Hir, id: DeclId) -> &'a mut Relation {
    used.entry(id.index()).or_insert_with(|| {
        let info = &hir.declaration_info[id.index()];
        let DeclarationKind::Relation { exclusive, acyclic } = info.kind else {
            unreachable!("verified relation");
        };
        Relation {
            exclusive,
            acyclic,
            declaration: info.span,
            data: false,
            route: 0,
            indexes: 0,
            add: false,
            remove: false,
            spawn: false,
            overrides: false,
            initial: Vec::new(),
        }
    })
}
