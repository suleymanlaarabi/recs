use crate::ir::{SlotKind, Type};
use crate::native::ecs::Stage;
use crate::native::low::{Address, BlockId, Exit, Guard, Module, Op, PlaceId, Storage};
use crate::syntax::ast::DeclId;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, PartialEq, Eq)]
pub(in crate::native) struct Loop {
    pub(in crate::native) work: DeclId,
    pub(in crate::native) scan: usize,
    pub(in crate::native) body: Vec<BlockId>,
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
        if module.world.dynamic || !module.loans.checks.is_empty() {
            return result;
        }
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
        if module.world.dynamic {
            return "dynamic world";
        }
        if !module.loans.checks.is_empty() {
            return "runtime loan checks";
        }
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
        if query.tables.is_empty()
            || query.tables.len() > 4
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
        let entry = &module.blocks[function.blocks.start];
        let Exit::ScanStart { next, .. } = entry.exit else {
            return Err("function does work before traversal");
        };
        let iter = &module.blocks[next.0];
        let Exit::ScanNext { mut row, end, .. } = iter.exit else {
            return Err("query control flow is not a single scan");
        };
        if !entry.code.is_empty() || !iter.code.is_empty() {
            return Err("scan entry includes extra work");
        }

        let mut result = Self {
            work,
            scan,
            body: Vec::new(),
            steps: 0,
        };
        while row != next {
            let block = &module.blocks[row.0];
            let Exit::Jump(target) = block.exit else {
                return Err("row body has control flow");
            };
            result.steps += block.code.len();
            if result.steps > 32
                || result.body.contains(&row)
                || !module.steps[block.code.clone()]
                    .iter()
                    .all(|step| result.row_op(module, &step.op))
            {
                return Err("row body has unsupported effects or exceeds the instruction budget");
            }
            result.body.push(row);
            row = target;
        }
        let mut tail = end;
        for _ in function.blocks.clone() {
            let block = &module.blocks[tail.0];
            if !block.code.is_empty() {
                return Err("function does work after traversal");
            }
            match block.exit {
                Exit::Jump(target) => tail = target,
                Exit::Return(None) => return Ok(result),
                _ => return Err("loop exit has control flow"),
            }
        }
        Err("loop exit does not reach return")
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
                scalar(module.places[place.0].ty) && self.row_place(module, place)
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

impl Fusion {
    fn tables(
        module: &Module<'_>,
        first: &Loop,
        second: &Loop,
    ) -> Option<Vec<(usize, bool, bool)>> {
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
        if shared_rows < 64 || tables.len() > 4 || first.steps + second.steps > 48 {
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
