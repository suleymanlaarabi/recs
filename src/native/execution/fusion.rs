use super::systems::checked;
use crate::ir::{Builtin, FieldId, Site, SlotKind, Type};
use crate::native::ecs::Stage;
use crate::native::low::{
    Address, BlockId, Exit, Guard, Module, Op, PlaceId, Presence, Scalar, Storage,
};
use crate::syntax::ast::DeclId;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, PartialEq, Eq)]
pub(in crate::native) struct Loop {
    pub(in crate::native) work: DeclId,
    pub(in crate::native) scan: usize,
    /// Effect-free setup, evaluated again by each range of rows.
    pub(in crate::native) prelude: Vec<BlockId>,
    pub(in crate::native) body: Vec<BlockId>,
    /// The scan control block. Every path through the body returns here.
    pub(in crate::native) latch: BlockId,
    /// Smallest range worth a worker, from the estimated cost of one row.
    pub(in crate::native) grain: usize,
    steps: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::native) struct Fusion {
    pub(in crate::native) first: Loop,
    pub(in crate::native) second: Loop,
    pub(in crate::native) tables: Vec<(usize, bool, bool)>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::native) struct Fusions {
    pub(in crate::native) groups: BTreeMap<u32, Fusion>,
    members: BTreeSet<usize>,
}

impl Fusions {
    pub fn plan(module: &Module<'_>) -> Self {
        let mut result = Self::default();
        let facts = module.schedule.facts;
        for stage in [Stage::Startup, Stage::Tick, Stage::Shutdown] {
            for slots in module.schedule.stage_slots(stage) {
                let mut pending = None;
                for rank in slots {
                    let SlotKind::Work(work) = facts.slots[rank as usize].kind else {
                        pending = None;
                        continue;
                    };
                    let Ok(current) = Loop::plan(module, work) else {
                        pending = None;
                        continue;
                    };
                    if let Some(first) = pending.take()
                        && let Some(tables) = Fusion::tables(module, &first, &current)
                    {
                        result
                            .members
                            .extend([first.work.index(), current.work.index()]);
                        result.groups.insert(
                            rank - 1,
                            Fusion {
                                first,
                                second: current,
                                tables,
                            },
                        );
                    } else {
                        pending = Some(current);
                    }
                }
            }
        }
        result
    }

    pub fn unfused_reason(module: &Module<'_>, work: DeclId) -> &'static str {
        match Loop::plan(module, work) {
            Ok(_) => "no adjacent eligible partner within fusion bounds",
            Err(reason) => reason,
        }
    }

    pub fn contains(&self, work: usize) -> bool {
        self.members.contains(&work)
    }
}

impl Loop {
    pub(in crate::native) fn plan(module: &Module<'_>, work: DeclId) -> Result<Self, &'static str> {
        let index = work.index();
        let function = module.functions[index]
            .as_ref()
            .ok_or("no native function")?;
        if function.expression.is_some()
            || module
                .engine_changes
                .get(index)
                .is_some_and(|&flags| flags != 0)
            || module
                .engine
                .is_some_and(|engine| engine.host_work.contains(&Some(work)))
            || function.scans.len() != 1
            || function.blocks.len() > 12
            || module.host.ready_slots.contains_key(&index)
            || module.host.work_activation.contains_key(&index)
            || module.host.handlers.contains_key(&index)
            || module.host.for_work(&module.schedule, work) != &Default::default()
        {
            return Err(
                "work has guards, engine effects, publications or an unsupported loop shape",
            );
        }
        let scan = function.scans.start;
        let query = &module.scans[scan];
        let plan = &module.world_use.scans[scan];
        if (!module.commands.creates_tables() && query.tables.is_empty())
            || (!module.world.dynamic && query.tables.len() > 4)
            || !query.pairs.is_empty()
            || !query.projections.is_empty()
            || plan.virtual_sources
            || plan.cardinality.is_some()
            || plan.small.is_some()
            || module.host.changed_scans.contains_key(&scan)
            || module.host.scan_version_columns.contains_key(&scan)
            || module.host.row_reaction_scans.contains_key(&scan)
        {
            return Err("query requires unsupported traversal or exceeds fusion table bounds");
        }
        if !module.loans.parameters[index].is_empty()
            || (!module.loans.checks.is_empty()
                && query
                    .bindings
                    .iter()
                    .any(|&(local, _)| checked(module, Site::Flow(query.next), Some(local))))
        {
            return Err("runtime loan checks");
        }
        let result = Self::shape(module, work, function)?;
        if !result.prelude.iter().all(|b| module.blocks[b.0].code.is_empty()) {
            return Err("function does work before traversal");
        }
        if result.steps > 32
            || !result.body.iter().all(|b| {
                !matches!(module.blocks[b.0].exit, Exit::Present { .. })
                    && module.steps[module.blocks[b.0].code.clone()]
                        .iter()
                        .all(|step| result.row_op(module, &step.op))
            })
        {
            return Err("row body has unsupported effects or exceeds the instruction budget");
        }
        Ok(result)
    }

    /// Match `prelude; for rows { body }`. The body can branch and loop, but
    /// can neither leave the scan nor do work after it.
    fn shape(
        module: &Module<'_>,
        work: DeclId,
        function: &crate::native::low::Function,
    ) -> Result<Self, &'static str> {
        let mut prelude = Vec::new();
        let mut at = function.entry;
        let (scan, latch) = loop {
            if prelude.len() > 4 {
                return Err("function does too much work before traversal");
            }
            prelude.push(at);
            match module.blocks[at.0].exit {
                Exit::Jump(next) if !prelude.contains(&next) => at = next,
                Exit::ScanStart { scan, next } => break (scan, next),
                _ => return Err("function has control flow before traversal"),
            }
        };
        let iter = &module.blocks[latch.0];
        let Exit::ScanNext { row, end, .. } = iter.exit else {
            return Err("query control flow is not a single scan");
        };
        if !iter.code.is_empty() {
            return Err("scan entry includes extra work");
        }
        let mut body = Vec::new();
        let mut pending = vec![row];
        while let Some(block) = pending.pop() {
            if block == latch || body.contains(&block) {
                continue;
            }
            if block == end {
                return Err("scan can stop early");
            }
            body.push(block);
            match module.blocks[block.0].exit {
                Exit::Jump(next) => pending.push(next),
                Exit::Branch(_, yes, no)
                | Exit::Present {
                    input: Presence::Dynamic(_) | Presence::OptionalLocal { .. },
                    yes,
                    no,
                    ..
                } => pending.extend([no, yes]),
                _ => return Err("row body has unsupported control flow"),
            }
        }
        body.retain(|&b| b != row);
        body.sort_unstable_by_key(|b| b.0);
        body.insert(0, row);
        let mut tail = end;
        for _ in function.blocks.clone() {
            let block = &module.blocks[tail.0];
            // Callers reject owned values, so these only end scopes.
            if module.steps[block.code.clone()]
                .iter()
                .any(|step| !matches!(step.op, Op::EndLocal(_) | Op::Drop(_)))
            {
                return Err("function does work after traversal");
            }
            match block.exit {
                Exit::Jump(target) => tail = target,
                Exit::Return(None) => {
                    let steps = body.iter().map(|b| module.blocks[b.0].code.len()).sum();
                    let mut cost = body
                        .iter()
                        .map(|b| cost(module, module.blocks[b.0].code.clone(), 0))
                        .fold(0usize, usize::saturating_add);
                    // A back edge inside the body repeats an unknown number of times.
                    if body.iter().any(|b| {
                        module.blocks[b.0].exit.targets().into_iter().flatten()
                            .any(|to| to != latch && to.0 <= b.0)
                    }) {
                        cost = cost.saturating_mul(8);
                    }
                    // A dozen simple steps keep the full grain. Costlier rows
                    // are divided in proportion to the work they represent.
                    let grain = (super::ROW_GRAIN * 16 / cost.max(16)).max(64);
                    return Ok(Self { work, scan, prelude, body, latch, grain, steps });
                }
                _ => return Err("loop exit has control flow"),
            }
        }
        Err("loop exit does not reach return")
    }

    /// Prove that ranges of rows can run on different workers. Every write
    /// must stay in the row being visited, and no row can read another one's
    /// written fields. Activation and publication surround the whole call.
    pub(super) fn parallel(
        module: &Module<'_>,
        summaries: &mut super::systems::Summaries,
        work: DeclId,
    ) -> Result<Self, &'static str> {
        let index = work.index();
        let function = module.functions[index]
            .as_ref()
            .ok_or("no native function")?;
        let host = &module.host;
        if function.scans.len() != 1
            || !function.parameters.is_empty()
            || function.result != Type::Unit
            || host.handlers.contains_key(&index)
            || host.row_reactions.contains_key(&index)
            || host.row_guards.contains_key(&function.scans.start)
            || module.world_use.lookups.contains_key(&index)
        {
            return Err("function does not contain one unobserved scan");
        }
        let scan = function.scans.start;
        let plan = &module.world_use.scans[scan];
        if (!module.commands.creates_tables() && module.scans[scan].tables.is_empty())
            || !module.scans[scan].pairs.is_empty()
            || plan.small.is_some()
        {
            return Err("query has no large table to divide");
        }
        let result = Self::shape(module, work, function)?;
        let effects = super::systems::row_effects(module, summaries, index)?;
        if effects.ranges {
            return Err("row body contains a parallel loop");
        }
        let mut outer = BTreeSet::new();
        for block in &result.prelude {
            for step in &module.steps[module.blocks[block.0].code.clone()] {
                if let Op::Bind(local, _) = step.op {
                    outer.insert(local.index());
                }
            }
        }
        for block in &result.body {
            if writes_outer(module, module.blocks[block.0].code.clone(), &outer) {
                return Err("rows accumulate into a local");
            }
        }
        effects.row_local(module, scan)?;
        Ok(result)
    }

    /// Fields of the visited row that only some paths store. Exclusive access
    /// lets a cheap body keep them in registers and store them back on every
    /// path, so that LLVM can turn its branches into vector selects.
    pub(in crate::native) fn conditional_fields(&self, module: &Module<'_>) -> Vec<PlaceId> {
        if self.body.len() < 2
            || self.body.iter().any(|b| {
                let block = &module.blocks[b.0];
                !matches!(block.exit, Exit::Jump(_) | Exit::Branch(..))
                    || block.exit.targets().into_iter().flatten()
                        .any(|to| to != self.latch && to.0 <= b.0)
                    || module.steps[block.code.clone()].iter().any(|step| {
                        matches!(step.op, Op::Call(..) | Op::ShortCircuit { .. } | Op::Borrow(..))
                    })
            })
            || self.steps > 64
        {
            return Vec::new();
        }
        let mut uses = Vec::new();
        for (i, block) in self.body.iter().enumerate() {
            for step in &module.steps[module.blocks[block.0].code.clone()] {
                let (place, stored) = match step.op {
                    Op::Read { place, .. } => (place, false),
                    Op::Store(place, _) => (place, true),
                    _ => continue,
                };
                uses.push((field_path(module, place), place, i != 0 && stored));
            }
        }
        let bound = |local| {
            module.scans[self.scan].bindings.iter().any(|&(l, binding)| {
                l == local && matches!(binding, crate::native::world::Binding::Column(_))
            })
        };
        let mut result: Vec<(crate::ir::LocalId, Vec<FieldId>, PlaceId)> = Vec::new();
        for (path, place, conditional) in &uses {
            let Some((local, fields)) = path.as_ref().filter(|(local, _)| *conditional && bound(*local))
            else {
                continue;
            };
            let numeric = matches!(
                module.places[place.0].ty,
                Type::Bool | Type::Int { .. } | Type::Float { .. } | Type::Simd { .. }
            );
            // Another access to an enclosing value would miss the register.
            let whole = uses.iter().any(|(other, id, _)| match other {
                Some((l, f)) => l == local && f != fields
                    && (f.starts_with(fields) || fields.starts_with(f)),
                None => root(module, *id) == Some(*local),
            });
            if numeric && !whole && !result.iter().any(|(l, f, _)| l == local && f == fields) {
                result.push((*local, fields.clone(), *place));
            }
        }
        result.into_iter().map(|(.., place)| place).collect()
    }

    fn row_op(&self, module: &Module<'_>, op: &Op) -> bool {
        let scalar = |ty| !matches!(ty, Type::Record(_) | Type::String);
        match *op {
            Op::Literal(out, _) | Op::Prepared(out, _) => scalar(module.ty(out)),
            Op::Compute {
                guard: Guard::None | Guard::Proven(_) | Guard::InfallibleCast,
                out,
                ..
            } => scalar(module.ty(out)),
            Op::Read { place, .. } | Op::Store(place, _) => {
                scalar(module.places[place.0].ty)
                    && !checked(module, Site::Value(module.places[place.0].origin), None)
                    && self.row_place(module, place)
            }
            Op::EndLocal(local) => {
                module.storage[local.index()] != Storage::Value
                    || scalar(module.local_types[local.index()])
            }
            _ => false,
        }
    }

    fn row_place(&self, module: &Module<'_>, mut place: PlaceId) -> bool {
        loop {
            match module.places[place.0].address {
                Address::Field(base, _) | Address::Index(base, _) => place = base,
                Address::Local(local) => {
                    return module.scans[self.scan]
                        .bindings
                        .iter()
                        .any(|&(binding, _)| binding == local);
                }
                Address::Global(_) => return false,
            }
        }
    }
}

fn writes_outer(module: &Module<'_>, code: std::ops::Range<usize>, outer: &BTreeSet<usize>) -> bool {
    module.steps[code].iter().any(|step| match step.op {
        Op::Store(mut place, _) | Op::Borrow(_, mut place, _) => {
            if matches!(step.op, Op::Borrow(out, ..) if module.references[out.0] != Storage::Exclusive) {
                return false;
            }
            loop {
                match module.places[place.0].address {
                    Address::Field(base, _) | Address::Index(base, _) => place = base,
                    Address::Local(local) => return outer.contains(&local.index()),
                    Address::Global(_) => return false,
                }
            }
        }
        Op::ShortCircuit { ref right, ref otherwise, .. } => {
            writes_outer(module, right.clone(), outer)
                || otherwise
                    .as_ref()
                    .is_some_and(|(code, _)| writes_outer(module, code.clone(), outer))
        }
        _ => false,
    })
}

pub(in crate::native) fn root(module: &Module<'_>, mut place: PlaceId) -> Option<crate::ir::LocalId> {
    loop {
        match module.places[place.0].address {
            Address::Field(base, _) | Address::Index(base, _) => place = base,
            Address::Local(local) => return Some(local),
            Address::Global(_) => return None,
        }
    }
}

/// The local and nested fields of a place without array elements.
pub(in crate::native) fn field_path(
    module: &Module<'_>,
    mut place: PlaceId,
) -> Option<(crate::ir::LocalId, Vec<FieldId>)> {
    let mut fields = Vec::new();
    loop {
        match module.places[place.0].address {
            Address::Field(base, field) => {
                fields.push(field);
                place = base;
            }
            Address::Local(local) => {
                fields.reverse();
                return Some((local, fields));
            }
            _ => return None,
        }
    }
}

/// Relative cost of a step list. One unit is about one arithmetic operation.
fn cost(module: &Module<'_>, code: std::ops::Range<usize>, depth: usize) -> usize {
    module.steps[code]
        .iter()
        .map(|step| match step.op {
            Op::Compute { scalar: Scalar::Builtin(op, ..), .. } => match op {
                Builtin::Sin | Builtin::Cos | Builtin::Atan2 => 24,
                Builtin::Sqrt => 8,
                _ => 2,
            },
            Op::Call(_, callee, ..) if depth < 8 => {
                module.functions[callee.index()].as_ref().map_or(16, |f| {
                    f.blocks
                        .clone()
                        .map(|b| cost(module, module.blocks[b].code.clone(), depth + 1))
                        .fold(4usize, usize::saturating_add)
                })
            }
            Op::ShortCircuit { .. } | Op::Compute { .. } | Op::Read { .. } | Op::Store(..) => 1,
            _ => 0,
        })
        .fold(0usize, usize::saturating_add)
}

impl Fusion {
    fn tables(
        module: &Module<'_>,
        first: &Loop,
        second: &Loop,
    ) -> Option<Vec<(usize, bool, bool)>> {
        if module.world.dynamic
            && module.world_use.scans[first.scan].query_match != module.world_use.scans[second.scan].query_match
        {
            // A match registered after startup must belong to both scans.
            return None;
        }
        let mut tables = BTreeMap::new();
        for &table in module.scans[first.scan].tables.iter() {
            tables.insert(table, (true, false));
        }
        let mut shared_rows = 0;
        for &table in module.scans[second.scan].tables.iter() {
            let membership = tables.entry(table).or_default();
            if membership.0 {
                shared_rows += module.world.tables[table].entities.len();
            }
            membership.1 = true;
        }
        // Emit at most four loop copies and require a shared working set large
        // enough to amortize the extra C and machine code.
        if (!module.commands.creates_tables() && shared_rows < 64)
            || tables.len() > 4
            || first.steps + second.steps > 48
        {
            return None;
        }
        Some(
            tables
                .into_iter()
                .map(|(table, (first, second))| (table, first, second))
                .collect(),
        )
    }
}
