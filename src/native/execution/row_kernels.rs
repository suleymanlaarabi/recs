//! Finds the loops over rows whose iterations are independent.
use crate::ir::{FieldId, Type};
use crate::native::low::{
    Address, BlockId, Exit, Guard, Module, Op, PlaceId, Presence, Scalar, Storage,
};
use crate::syntax::ast::{Binary, DeclId, Filter};
use std::collections::BTreeSet;

// Rows per participant for the cheapest bodies. Costlier rows use a smaller
// grain, see `Loop::grain`.
const ROW_GRAIN: usize = 4096;
// The guess for a loop, which repeats an unknown number of times.
const REPEATS: usize = 8;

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

impl Loop {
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
                    input:
                        Presence::Dynamic(_) | Presence::OptionalLocal { .. } | Presence::Scan { .. },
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
                    if repeats(module, body.iter().map(|b| b.0), Some(latch)) {
                        cost = cost.saturating_mul(REPEATS);
                    }
                    // A dozen simple steps keep the full grain. Costlier rows
                    // are divided in proportion to the work they represent.
                    let grain = (ROW_GRAIN * 16 / cost.max(16)).max(1);
                    return Ok(Self {
                        work,
                        scan,
                        prelude,
                        body,
                        latch,
                        grain,
                        steps,
                    });
                }
                _ => return Err("loop exit has control flow"),
            }
        }
        Err("loop exit does not reach return")
    }

    /// Prove that ranges of rows can run on different workers. Every write
    /// must stay in the row being visited, and no row can read another one's
    /// written fields. Activation and publication surround the whole call.
    pub(super) fn plan(
        module: &Module<'_>,
        summaries: &mut super::effects::Summaries,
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
            || host.works[index].handler.is_some()
            || host.works[index].rows.is_some()
            || host.scans[function.scans.start].guard.is_some()
        {
            return Err("function does not contain one unobserved scan");
        }
        let scan = function.scans.start;
        let query = &module.scans[scan];
        if query.pair_driver || (!module.commands.creates_tables() && query.tables.is_empty()) {
            return Err("query has no large table to divide");
        }
        // Each row then follows at most one link of every relation.
        if query.pairs.iter().any(|term| {
            term.target.is_none()
                && term.filter != Filter::Excluded
                && !module.relations[&term.relation.index()].exclusive
        }) {
            return Err("a row can visit several pairs");
        }
        let result = Self::shape(module, work, function)?;
        let effects = super::effects::row_effects(module, summaries, index)?;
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
        if outer.iter().any(|&local| {
            module.storage[local] == Storage::Value
                && module.layouts.get(module.local_types[local]).owned
        }) {
            return Err("a buffer made before the traversal");
        }
        for block in &result.body {
            if writes_outer(module, module.blocks[block.0].code.clone(), &outer) {
                return Err("rows accumulate into a local");
            }
        }
        effects.row_local(module, scan)?;
        Ok(result)
    }

    /// The buffers that the rows push to.
    pub(in crate::native) fn pushes(&self, module: &Module<'_>) -> Vec<DeclId> {
        let steps = (self.body.iter()).flat_map(|b| &module.steps[module.blocks[b.0].code.clone()]);
        let pushed: std::collections::BTreeMap<_, _> = steps
            .filter_map(|step| match step.op {
                Op::Buffer {
                    base,
                    op: crate::ir::BufferOp::Push,
                    ..
                } => match module.places[base.0].address {
                    Address::Global(id) => Some((id.index(), id)),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        pushed.into_values().collect()
    }

    /// The number of overflow checks in a body where they are the only
    /// possible failure and no wrapped value can reach an address, a division
    /// or a persistent field. The loop can then test them once, at its end.
    pub(in crate::native) fn deferred_overflows(&self, module: &Module<'_>) -> usize {
        let mut count = 0;
        for block in &self.body {
            let control = &module.blocks[block.0];
            if !matches!(control.exit, Exit::Jump(_) | Exit::Branch(..))
                || control
                    .exit
                    .targets()
                    .into_iter()
                    .flatten()
                    .any(|to| to != self.latch && to.0 <= block.0)
                || !deferrable(module, control.code.clone(), &mut count)
            {
                return 0;
            }
        }
        // Each check keeps a running minimum in a register.
        if count > 8 { 0 } else { count }
    }

    /// Fields of the visited row that only some paths store. Exclusive access
    /// lets a cheap body keep them in registers and store them back on every
    /// path, so that LLVM can turn its branches into vector selects.
    pub(in crate::native) fn conditional_fields(&self, module: &Module<'_>) -> Vec<PlaceId> {
        if self.body.len() < 2
            || self.body.iter().any(|b| {
                let block = &module.blocks[b.0];
                !matches!(block.exit, Exit::Jump(_) | Exit::Branch(..))
                    || block
                        .exit
                        .targets()
                        .into_iter()
                        .flatten()
                        .any(|to| to != self.latch && to.0 <= b.0)
                    || module.steps[block.code.clone()].iter().any(|step| {
                        matches!(
                            step.op,
                            Op::Call(..) | Op::ShortCircuit { .. } | Op::Borrow(..)
                        )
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
            module.scans[self.scan]
                .bindings
                .iter()
                .any(|&(l, binding)| {
                    l == local && matches!(binding, crate::native::world::Binding::Column(_))
                })
        };
        let mut result: Vec<(crate::ir::LocalId, Vec<FieldId>, PlaceId)> = Vec::new();
        for (path, place, conditional) in &uses {
            let Some((local, fields)) = path
                .as_ref()
                .filter(|(local, _)| *conditional && bound(*local))
            else {
                continue;
            };
            let numeric = matches!(
                module.places[place.0].ty,
                Type::Bool | Type::Int { .. } | Type::Float { .. } | Type::Simd { .. }
            );
            // Another access to an enclosing value would miss the register.
            let whole = uses.iter().any(|(other, id, _)| match other {
                Some((l, f)) => {
                    l == local && f != fields && (f.starts_with(fields) || fields.starts_with(f))
                }
                None => root(module, *id) == Some(*local),
            });
            if numeric && !whole && !result.iter().any(|(l, f, _)| l == local && f == fields) {
                result.push((*local, fields.clone(), *place));
            }
        }
        result.into_iter().map(|(.., place)| place).collect()
    }
}

fn deferrable(module: &Module<'_>, code: std::ops::Range<usize>, count: &mut usize) -> bool {
    module.steps[code].iter().all(|step| match step.op {
        Op::Compute {
            out, scalar, guard, ..
        } => {
            let integer = |ty| matches!(ty, Type::Int { .. } | Type::Duration);
            match (scalar, guard) {
                (Scalar::Builtin(_, arg, ..), Guard::None) => !integer(module.ty(arg)),
                (Scalar::Binary(Binary::Divide | Binary::Remainder, ..), _)
                    if integer(module.ty(out)) =>
                {
                    false
                }
                // Wide products have no cheap vector check.
                (Scalar::Binary(Binary::Multiply, ..), Guard::Overflow)
                    if !matches!(module.ty(out), Type::Int { bits: ..=32, .. }) =>
                {
                    false
                }
                (_, Guard::Overflow) => {
                    *count += 1;
                    true
                }
                (_, guard) => matches!(guard, Guard::None | Guard::InfallibleCast),
            }
        }
        Op::Read { place, .. } => field_path(module, place).is_some(),
        Op::Store(place, _) => {
            field_path(module, place).is_some()
                && !module.host.persist_writes.contains_key(&place.0)
        }
        Op::ShortCircuit {
            ref right,
            ref otherwise,
            ..
        } => {
            deferrable(module, right.clone(), count)
                && otherwise
                    .as_ref()
                    .is_none_or(|(code, _)| deferrable(module, code.clone(), count))
        }
        Op::Literal(..)
        | Op::Prepared(..)
        | Op::TakeField(..)
        | Op::Record(..)
        | Op::Simd(..)
        | Op::Bind(..)
        | Op::Drop(_)
        | Op::EndLocal(_) => true,
        _ => false,
    })
}

fn writes_outer(
    module: &Module<'_>,
    code: std::ops::Range<usize>,
    outer: &BTreeSet<usize>,
) -> bool {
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

pub(in crate::native) fn root(
    module: &Module<'_>,
    mut place: PlaceId,
) -> Option<crate::ir::LocalId> {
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

/// Whether one of these blocks goes back to an earlier one, other than `latch`.
fn repeats(
    module: &Module<'_>,
    mut blocks: impl Iterator<Item = usize>,
    latch: Option<BlockId>,
) -> bool {
    blocks.any(|b| {
        let targets = module.blocks[b].exit.targets();
        (targets.into_iter().flatten()).any(|to| Some(to) != latch && to.0 <= b)
    })
}

/// Relative cost of a step list. One unit is about one arithmetic operation.
pub(super) fn cost(module: &Module<'_>, code: std::ops::Range<usize>, depth: usize) -> usize {
    module.steps[code]
        .iter()
        .map(|step| match step.op {
            Op::Compute {
                scalar: Scalar::Builtin(op, ..),
                ..
            } => op.row().cost,
            Op::Call(_, callee, ..) if depth < 8 => {
                module.functions[callee.index()].as_ref().map_or(16, |f| {
                    let once = f
                        .blocks
                        .clone()
                        .map(|b| cost(module, module.blocks[b].code.clone(), depth + 1))
                        .fold(4usize, usize::saturating_add);
                    if repeats(module, f.blocks.clone(), None) {
                        once.saturating_mul(REPEATS)
                    } else {
                        once
                    }
                })
            }
            Op::ShortCircuit { .. } | Op::Compute { .. } | Op::Read { .. } | Op::Store(..) => 1,
            _ => 0,
        })
        .fold(0usize, usize::saturating_add)
}
