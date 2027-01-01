//! Facts valid between structural publications. Temps are single assignment.
use crate::ir::{BufferOp, Constant, LocalId, Type};
use crate::native::{low::*, world::Binding};
use crate::syntax::ast::{Binary, DeclId};
use std::collections::{HashMap, HashSet};

fn global(m: &Module<'_>, p: PlaceId) -> Option<DeclId> {
    match m.places[p.0].address {
        Address::Global(id) => Some(id),
        _ => None,
    }
}

pub(in crate::native) fn plan(hir: &crate::ir::Hir, m: &Module<'_>) -> BufferFacts {
    let mut facts = BufferFacts::default();
    for ploop in &m.parallel_loops {
        if let Some(([rows, ends, _], _)) = ploop.partition {
            facts.versioned.extend([rows.index(), ends.index()]);
        }
    }
    if !m.steps.iter().any(|s| {
        matches!(
            s.op,
            Op::BufferSubscript(..) | Op::QueryIndex(..) | Op::Buffer { .. }
        )
    }) && m.dense_queries.is_empty()
    {
        return facts;
    }
    for (&query, plan) in &m.dense_queries {
        for &(id, _) in &plan.columns {
            facts.columns.insert(id, query);
            if let Type::Buffer(shape) = m.globals[id.index()].as_ref().unwrap().ty
                && m.layouts.arrays[shape.index()].element == Type::Bool
                // Neighbouring rows share a byte. Workers would lose bits.
                && !m.parallel_loops.iter().any(|ploop| ploop.writes.contains(&id))
            {
                facts.packed.insert(id);
            }
        }
    }
    let mut flow = Flow::default();
    flow.collect(hir, m, &mut facts);
    flow.member_rows(m, &mut facts);
    flow.intervals(m, &mut facts);
    flow.reserved_pushes(hir, m, &mut facts);
    facts
}

/// What the single-assignment temps and stable locals hold.
#[derive(Default)]
struct Flow {
    /// Query whose source entity a local holds.
    sources: HashMap<LocalId, (usize, usize)>,
    constants: HashMap<usize, u32>,
    /// The least constant that a `min` takes.
    clipped: HashMap<usize, u32>,
    /// Local read by a temp.
    reads: HashMap<usize, LocalId>,
    /// Global buffer whose length a temp holds.
    counts: HashMap<usize, DeclId>,
    borrowed: HashSet<LocalId>,
    /// Conditions `local < buffer.count`.
    guards: HashMap<usize, (LocalId, DeclId)>,
}

impl Flow {
    fn collect(&mut self, hir: &crate::ir::Hir, m: &Module<'_>, facts: &mut BufferFacts) {
        for (at, scan) in m.scans.iter().enumerate() {
            for &(local, binding) in &scan.bindings {
                if matches!(binding, Binding::Source) {
                    self.sources.insert(local, (scan.query.index(), at));
                }
            }
        }
        for step in &m.steps {
            match step.op {
                Op::Literal(out, Constant::Int(n)) => self.constant(out, n),
                Op::Prepared(out, id) => {
                    if let Constant::Int(n) = hir.constants[id.index()] {
                        self.constant(out, n);
                    }
                }
                Op::Compute {
                    out,
                    scalar: Scalar::Builtin(crate::ir::Builtin::Min, a, Some(b), None),
                    ..
                } => {
                    let limits = [a, b].map(|t| self.constants.get(&t.0).copied());
                    if let Some(limit) = limits.into_iter().flatten().min() {
                        self.clipped.insert(out.0, limit);
                    }
                }
                Op::Compute {
                    out,
                    scalar: Scalar::Binary(Binary::Less, a, b),
                    ..
                } => {
                    if let Some(&local) = self.reads.get(&a.0)
                        && let Some(&buffer) = self.counts.get(&b.0)
                    {
                        self.guards.insert(out.0, (local, buffer));
                    }
                }
                Op::Borrow(_, p, _) => match m.places[p.0].address {
                    Address::Index(base, _) => {
                        if let Some(id) = global(m, base) {
                            facts.packed.remove(&id);
                        }
                    }
                    Address::Local(id) => {
                        self.borrowed.insert(id);
                    }
                    _ => {}
                },
                Op::Read { out, place, .. } => {
                    if let Address::Local(id) = m.places[place.0].address {
                        self.reads.insert(out.0, id);
                    }
                }
                Op::Buffer {
                    out,
                    base,
                    op: BufferOp::Count,
                    ..
                } => {
                    if let Some(id) = global(m, base)
                        && !facts.columns.contains_key(&id)
                    {
                        self.counts.insert(out.0, id);
                    }
                }
                _ => {}
            }
        }
    }

    fn constant(&mut self, out: Temp, value: i128) {
        if let Ok(value) = u32::try_from(value) {
            self.constants.insert(out.0, value);
        }
    }

    /// Lookups of a query's own source entity always find a row.
    fn member_rows(&self, m: &Module<'_>, facts: &mut BufferFacts) {
        for step in &m.steps {
            if let Op::QueryIndex(out, q, entity, _) = step.op
                && let Some(&(query, scan)) = self
                    .reads
                    .get(&entity.0)
                    .and_then(|id| self.sources.get(id))
            {
                if query == q {
                    facts.members.insert(out.0, q);
                }
                facts.rows.insert(out.0, scan);
            }
        }
        // Locals that hold such a row, also copied from one to another.
        loop {
            let mut holds: HashMap<LocalId, Option<usize>> = HashMap::new();
            for step in &m.steps {
                match step.op {
                    Op::Bind(local, value) => {
                        let row = facts.rows.get(&value.0).copied();
                        let same = holds.get(&local).is_none_or(|held| *held == row);
                        holds.insert(local, row.filter(|_| same));
                    }
                    Op::Store(place, _) => {
                        if let Address::Local(local) = m.places[place.0].address {
                            holds.insert(local, None);
                        }
                    }
                    _ => {}
                }
            }
            let known = facts.rows.len();
            for (&temp, local) in &self.reads {
                if let Some(&Some(scan)) = holds.get(local)
                    && !self.borrowed.contains(local)
                {
                    facts.rows.insert(temp, scan);
                }
            }
            if facts.rows.len() == known {
                break;
            }
        }
        // Workers visit different rows, and neighbours would share a byte.
        for step in &m.steps {
            if let Op::Store(place, _) = step.op
                && let Address::Index(base, index) = m.places[place.0].address
                && facts.rows.contains_key(&index.0)
                && let Some(id) = global(m, base)
            {
                facts.packed.remove(&id);
            }
        }
    }

    /// Half-open bounds of the index of a parallel loop with constant limits.
    fn intervals(&self, m: &Module<'_>, facts: &mut BufferFacts) {
        let mut intervals = HashMap::new();
        for block in &m.blocks {
            if let Exit::ParallelFor {
                loop_id,
                start,
                end,
                ..
            } = block.exit
            {
                let lo = self.constants.get(&start.0).copied().unwrap_or(0);
                let hi = [&self.clipped, &self.constants]
                    .iter()
                    .find_map(|limits| limits.get(&end.0).copied())
                    .unwrap_or(u32::MAX);
                if lo != 0 || hi != u32::MAX {
                    intervals.insert(m.parallel_loops[loop_id].index, (lo, hi));
                }
            }
        }
        for (&temp, local) in &self.reads {
            if let Some(&bounds) = intervals.get(local) {
                facts.intervals.insert(temp, bounds);
            }
        }
    }

    /// Pushes into a buffer that its loop reserved beforehand.
    fn reserved_pushes(&self, hir: &crate::ir::Hir, m: &Module<'_>, facts: &mut BufferFacts) {
        if self.guards.is_empty() {
            return;
        }
        let mut pred = vec![Vec::new(); m.blocks.len()];
        for (i, block) in m.blocks.iter().enumerate() {
            for next in block.exit.targets().into_iter().flatten() {
                pred[next.0].push(i);
            }
        }
        for function in m.functions.iter().flatten() {
            // A `derive` is an expression without blocks: its entry is the next
            // function's, or past the end.
            if !function.blocks.is_empty() {
                pred[function.entry.0].push(usize::MAX);
            }
        }
        for (header, block) in m.blocks.iter().enumerate() {
            if let Exit::Branch(cond, yes, _) = block.exit
                && let Some(&(id, src)) = self.guards.get(&cond.0)
                && !self.borrowed.contains(&id)
                && pred[header].len() == 2
                && let Some(push) = reserved_push(hir, m, &pred, header, yes, id, src)
            {
                facts.reserved.insert(push.0);
            }
        }
    }
}

fn writes(m: &Module<'_>, op: &Op, id: LocalId) -> bool {
    match *op {
        Op::Store(p, _) => matches!(m.places[p.0].address,Address::Local(l) if l==id),
        Op::Bind(l, _) | Op::EndLocal(l) => l == id,
        _ => false,
    }
}

// Starting at a loop entry, visit only blocks whose incoming edges are
// accounted for. A cycle or an external predecessor leaves a pending edge.
fn reserved_push(
    hir: &crate::ir::Hir,
    m: &Module<'_>,
    pred: &[Vec<usize>],
    header: usize,
    yes: BlockId,
    id: LocalId,
    src: DeclId,
) -> Option<Temp> {
    let mut pending = vec![yes.0];
    let mut incoming = HashMap::new();
    let mut back = None;
    let mut increment = None;
    let mut push = None;
    let mut mutated = Vec::new();
    while let Some(i) = pending.pop() {
        let edges = incoming.entry(i).or_insert(pred[i].len());
        *edges -= 1;
        if *edges != 0 {
            continue;
        }
        let block = &m.blocks[i];
        let mut old = None;
        let mut one = None;
        let mut sum = None;
        for step in &m.steps[block.code.clone()] {
            match &step.op {
                Op::Read { out, place, .. } if matches!(m.places[place.0].address,Address::Local(l) if l==id) => {
                    old = Some(*out)
                }
                Op::Literal(out, Constant::Int(1)) => one = Some(*out),
                Op::Compute {
                    out,
                    scalar: Scalar::Binary(Binary::Add, a, b),
                    ..
                } if Some(*a) == old && Some(*b) == one => sum = Some(*out),
                Op::Store(_, v)
                    if writes(m, &step.op, id) && Some(*v) == sum && increment.is_none() =>
                {
                    increment = Some(i)
                }
                Op::Buffer {
                    op: BufferOp::Count | BufferOp::Capacity,
                    ..
                } => {}
                Op::Buffer { out, base, op, .. } => {
                    let dst = global(m, *base)?;
                    if dst == src {
                        return None;
                    }
                    mutated.push(dst);
                    if *op == BufferOp::Push && push.is_none() {
                        push = Some((dst, *out));
                    }
                }
                Op::ShortCircuit {
                    right, otherwise, ..
                } => {
                    for range in std::iter::once(right).chain(otherwise.iter().map(|(r, _)| r)) {
                        if !m.steps[range.clone()].iter().all(|s| {
                            matches!(
                                s.op,
                                Op::Read { .. }
                                    | Op::Literal(..)
                                    | Op::Compute { .. }
                                    | Op::TakeField(..)
                            )
                        }) {
                            return None;
                        }
                    }
                }
                Op::Call(_, callee, ..) if hir.declarations[callee.index()].constant_function => {}
                Op::Call(..) | Op::Emit(..) | Op::Observe(..) | Op::Derived(..) => return None,
                op if writes(m, op, id) => return None,
                _ => {}
            }
        }
        if !matches!(block.exit, Exit::Jump(_) | Exit::Branch(..)) {
            return None;
        }
        for target in block.exit.targets().into_iter().flatten() {
            if target.0 == header {
                if back.replace(i).is_some() {
                    return None;
                }
            } else {
                pending.push(target.0);
            }
        }
    }
    let back = back?;
    let (dst, out) = push?;
    if incoming.values().any(|&left| left != 0)
        || mutated.iter().filter(|&&d| d == dst).count() != 1
    {
        return None;
    }
    // The increment must run on every path returning to the guard.
    let mut cursor = back;
    while cursor != increment? {
        let [prev] = pred[cursor][..] else {
            return None;
        };
        cursor = prev;
    }
    let mut before = *pred[header].iter().find(|&&i| i != back)?;
    let mut zero = false;
    let mut reserve = false;
    let mut clear = false;
    loop {
        let block = m.blocks.get(before)?;
        if !matches!(block.exit, Exit::Jump(_)) {
            return None;
        }
        let mut literal = None;
        let mut length = None;
        for step in &m.steps[block.code.clone()] {
            match step.op {
                Op::Literal(t, Constant::Int(0)) => literal = Some(t),
                Op::Bind(_, v) | Op::Store(_, v)
                    if writes(m, &step.op, id) && Some(v) == literal && !zero =>
                {
                    zero = true
                }
                Op::Buffer {
                    op: BufferOp::Count,
                    base,
                    out,
                    ..
                } if global(m, base) == Some(src) => length = Some(out),
                Op::Buffer {
                    op: BufferOp::Reserve,
                    base,
                    arguments: [Some(v), _],
                    ..
                } if global(m, base) == Some(dst) && Some(v) == length => reserve = true,
                Op::Buffer {
                    op: BufferOp::Clear,
                    base,
                    ..
                } if global(m, base) == Some(dst) => clear = true,
                Op::Drop(_) => {}
                _ => return None,
            }
        }
        if zero && reserve && clear {
            return Some(out);
        }
        let [prev] = pred[before][..] else {
            return None;
        };
        before = prev;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum OwnerKey {
    Dense(LocalId),
    Ranked {
        offsets: DeclId,
        masks: DeclId,
        lower: LocalId,
        start: LocalId,
    },
}

// buf[if owners[base + row] == iter { row } else { u32::MAX }]
// The program promises valid indices, so the false arm never runs. Two
// accesses to the same row therefore have the same iteration number.
pub(super) fn checked_owner(
    hir: &crate::ir::Hir,
    idx: crate::ir::ValueId,
    iter: LocalId,
) -> Option<(DeclId, OwnerKey)> {
    use crate::ir::{Operation::*, ValueId};
    let op = |v: ValueId| &hir.values[v.index()].operation;
    let ShortCircuit {
        left,
        right,
        evaluate_right_on: true,
        otherwise: Some(other),
    } = *op(idx)
    else {
        return None;
    };
    let Binary(crate::syntax::ast::Binary::Equal, lookup, owner) = *op(left) else {
        return None;
    };
    let Index { base, index, .. } = *op(lookup) else {
        return None;
    };
    let Global(map) = *op(base) else { return None };
    let Binary(crate::syntax::ast::Binary::Add, offset, key) = *op(index) else {
        return None;
    };
    let Local(row) = *op(right) else { return None };
    let lookup = match (op(offset), op(key), op(owner)) {
        (Local(start), Local(r), Local(i)) if *r == row && *i == iter => OwnerKey::Dense(*start),
        // A compressed reverse map uses a row's prefix and the rank of the
        // selected bit. Equal rows must compute identical addresses. Checked
        // subtraction of a captured start is injective on successful iterations.
        (
            Index { .. },
            Builtin(crate::ir::Builtin::CountOnes, args),
            Binary(crate::syntax::ast::Binary::Subtract, i, start),
        ) => {
            let at_row = |v| {
                let Index { base, index, .. } = *op(v) else {
                    return None;
                };
                let Global(id) = *op(base) else { return None };
                matches!(*op(index), Local(r) if r == row).then_some(id)
            };
            let mask = hir.operands[args.start as usize];
            let Binary(crate::syntax::ast::Binary::BitAnd, masks, lower) = *op(mask) else {
                return None;
            };
            let (Local(i), Local(start), Local(lower)) = (op(*i), op(*start), op(lower)) else {
                return None;
            };
            if *i != iter {
                return None;
            }
            OwnerKey::Ranked {
                offsets: at_row(offset)?,
                masks: at_row(masks)?,
                lower: *lower,
                start: *start,
            }
        }
        _ => return None,
    };
    // Inspect the sentinel without rewriting the index. The checked addition
    // and the map lookup still execute in source order.
    let sentinel = match op(other) {
        Literal(value) => value,
        Global(id)
            if matches!(
                hir.declaration_info[id.index()].kind,
                crate::ir::DeclarationKind::Global { mutable: false }
            ) =>
        {
            &hir.constants[hir.declarations[id.index()].initial_value?.index()]
        }
        _ => return None,
    };
    matches!(sentinel, Constant::Int(4294967295)).then_some((map, lookup))
}
