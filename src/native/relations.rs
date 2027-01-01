//! Bind relation operations and initial values used by reachable native work.
use super::commands::{Action, SpawnPair};
use super::low::{Exit, Module, Presence};
use crate::ir::{
    DeclarationKind, EngineFunction, Hir, InitialEntry, Known, StaticKey,
    engine::{Follow, Tree},
};
use crate::syntax::ast::DeclId;
use std::collections::BTreeMap;

#[derive(Debug, PartialEq)]
pub(super) struct Relation {
    pub exclusive: bool,
    /// A target has one source at most.
    pub unique: bool,
    pub direct: bool,
    /// Each source table keeps a constant target column, indexed by row.
    pub column: bool,
    /// A scan iterates the relation's pairs instead of a source table.
    pub driven: bool,
    /// A scan follows the pairs of one source.
    pub outgoing: bool,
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
const SLOTS: u8 = 8;

pub(super) type Plan = BTreeMap<usize, Relation>;

pub(super) fn plan(ecs: &super::ecs::Module<'_>, module: &Module<'_>) -> Plan {
    let hir = ecs.hir;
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
    for scan in &module.scans {
        if !scan.tables.is_empty() || module.commands.creates_tables() {
            for term in &scan.pairs {
                let plan = use_relation(&mut used, hir, term.relation);
                plan.driven |= scan.pair_driver;
                plan.outgoing |= scan.outgoing;
                plan.indexes |= match (scan.pair_driver, term.target) {
                    _ if term.incoming => TARGET,
                    (true, None) if scan.outgoing => SOURCE,
                    (true, None) if scan.seek.is_some() => TARGET,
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
    for step in &module.steps {
        if let super::low::Op::Follow(_, _, relation) = step.op {
            use_relation(&mut used, hir, relation).indexes |= IDENTITY;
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
    if let Some(engine) = module.engine
        && module.engine_graphics
        && let Some(parent) = engine.parent
        && module.calls_engine(EngineFunction::Tree(Tree::Despawn))
    {
        use_relation(&mut used, hir, parent).indexes |= TARGET;
    }
    if let Some(parent) = module
        .engine
        .filter(|_| {
            module.uses_spatial_audio()
                || module.calls_engine(EngineFunction::Follow(Follow::Parent))
        })
        .and_then(|engine| engine.parent)
    {
        // Audio follows ChildOf from an entity handle, independently of a scan row.
        use_relation(&mut used, hir, parent).indexes |= IDENTITY;
    }
    if module.calls_engine(EngineFunction::Follow(Follow::Shape))
        && let Some(shape_of) = module.engine.and_then(|engine| engine.id(Known::ShapeOf))
    {
        use_relation(&mut used, hir, shape_of).indexes |= IDENTITY;
    }
    if used.is_empty() {
        return used;
    }
    for row in ecs.rows() {
        for index in row.entries.clone() {
            let entry = hir.initial_entries[index as usize];
            if let StaticKey::Pair(relation, _) = entry.key
                && let Some(plan) = used.get_mut(&relation.index())
            {
                plan.initial.push((row.id, row.entry(hir, index)));
            }
        }
    }
    // A dense source column replaces both the hash index and the pair rows
    // when the only operation is following an immutable, exclusive edge.
    // Sparse edges keep one constant target column per source table instead,
    // when no row can enter or leave those tables.
    for (route, (&id, plan)) in used.iter_mut().enumerate() {
        // The holder of a target is found before a write takes it.
        if plan.unique && (plan.add || plan.spawn) {
            plan.indexes |= TARGET;
        }
        let fixed = plan.exclusive
            && plan.indexes & !SOURCE == 0
            && !plan.data
            && !plan.outgoing
            && !plan.add
            && !plan.remove
            && !plan.spawn
            && !module.commands.has_despawn()
            && !module.host.versioned_pairs.contains(&id)
            && module.projections.is_empty()
            && !module.host.has_row_reactions()
            && !module.host.uses_subscriptions();
        plan.direct = fixed
            && !module.commands.has_spawn()
            && plan.initial.len() >= module.world.entities.len().div_ceil(4).max(1);
        plan.column = fixed
            && !plan.direct
            && !plan.driven
            && plan.initial.iter().all(|&(source, _)| {
                let table = &module.world.tables[module.world.location(source).table];
                table
                    .signature
                    .iter()
                    .any(|&component| module.commands.fixed_membership(component))
            });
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

impl Relation {
    /// Whether the relation keeps the shared pair rows and hash indexes.
    pub fn graph(&self) -> bool {
        !self.direct && !self.column
    }

    /// The indexes of the shared runtime. A source of an exclusive relation has
    /// one pair at most, so a table by entity slot replaces its hash index.
    pub fn index_mask(&self) -> u64 {
        u64::from(if self.exclusive && self.indexes & SOURCE != 0 {
            self.indexes & !SOURCE | SLOTS
        } else {
            self.indexes
        })
    }
}

fn use_relation<'a>(used: &'a mut Plan, hir: &Hir, id: DeclId) -> &'a mut Relation {
    used.entry(id.index()).or_insert_with(|| {
        let info = &hir.declaration_info[id.index()];
        let DeclarationKind::Relation {
            exclusive,
            acyclic,
            unique,
        } = info.kind
        else {
            unreachable!("verified relation");
        };
        Relation {
            exclusive,
            unique,
            direct: false,
            column: false,
            driven: false,
            outgoing: false,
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
