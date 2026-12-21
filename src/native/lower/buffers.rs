//! Facts valid between structural publications. Temps are single assignment.
use crate::ir::{BufferOp, Constant, LocalId, Type};
use crate::native::{low::*, world::Binding};
use crate::syntax::ast::{Binary, DeclId};
use std::collections::HashMap;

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
    let mut sources = HashMap::new();
    for (&query, plan) in &m.dense_queries {
        for &(id, _) in &plan.columns {
            facts.columns.insert(id, query);
            if let Type::Buffer(shape) = m.globals[id.index()].as_ref().unwrap().ty
                && m.layouts.arrays[shape.index()].element == Type::Bool
            {
                facts.packed.insert(id);
            }
        }
    }
    for scan in &m.scans {
        for &(local, binding) in &scan.bindings {
            if matches!(binding, Binding::Source) {
                sources.insert(local, scan.query.index());
            }
        }
    }
    let mut constants = HashMap::new();
    let mut clipped = HashMap::new();
    let mut missing = std::collections::HashSet::new();
    let mut lookups = HashMap::new();
    let mut reads = HashMap::new();
    let mut rows = HashMap::new();
    let mut counts = HashMap::new();
    let mut guards = HashMap::new();
    let mut limits = HashMap::new();
    let mut invalidations = std::collections::BTreeSet::new();
    let mut borrowed = std::collections::HashSet::new();
    for step in &m.steps {
        match step.op {
            Op::Literal(out, Constant::Int(n)) => {
                if let Ok(n) = u32::try_from(n) {
                    if !m.parallel_loops.is_empty() {
                        constants.insert(out.0, n);
                    }
                    if n == u32::MAX {
                        missing.insert(out.0);
                    }
                }
            }
            Op::Prepared(out, id) => {
                if let Constant::Int(n) = hir.constants[id.index()]
                    && let Ok(n) = u32::try_from(n)
                {
                    if n == u32::MAX {
                        missing.insert(out.0);
                    }
                    if !m.parallel_loops.is_empty() {
                        constants.insert(out.0, n);
                    }
                }
            }
            Op::Compute {
                out,
                scalar: Scalar::Builtin(crate::ir::Builtin::Min, a, Some(b), None),
                ..
            } => {
                for (count, limit) in [(a, b), (b, a)] {
                    if let Some(&bound) = counts.get(&count.0)
                        && let Some(&n) = constants.get(&limit.0)
                    {
                        clipped.insert(out.0, (bound, n));
                    }
                }
            }
            Op::QueryIndex(out, q, ..) => {
                lookups.insert(out.0, q);
            }
            // Include nested expression steps. A saved end is usable only
            // in a function that cannot shorten the buffer.
            Op::Buffer {
                out,
                op: BufferOp::Truncate | BufferOp::Clear,
                ..
            }
            | Op::Observe(out, _)
            | Op::Derived(out, ..) => {
                invalidations.insert(out.0);
            }
            Op::Call(out, callee, ..) if !hir.declarations[callee.index()].constant_function => {
                invalidations.insert(out.0);
            }
            Op::Buffer {
                out,
                base,
                op: BufferOp::CheckedEnd,
                ..
            } => {
                if let Some(id) = global(m, base) {
                    counts.insert(out.0, Bound::Range(id));
                }
            }
            Op::Borrow(_, p, _) => match m.places[p.0].address {
                Address::Index(base, _) => {
                    if let Some(id) = global(m, base) {
                        facts.packed.remove(&id);
                    }
                }
                Address::Local(id) => {
                    borrowed.insert(id);
                }
                _ => {}
            },
            Op::Read { out, place, .. } => {
                if let Address::Local(id) = m.places[place.0].address {
                    reads.insert(out.0, id);
                }
            }
            Op::QueryRows {
                out,
                query,
                index: None,
                ..
            } => {
                counts.insert(out.0, Bound::Query(query.index()));
            }
            Op::Buffer {
                out,
                base,
                op: BufferOp::Count,
                ..
            } => {
                if let Some(id) = global(m, base) {
                    counts.insert(
                        out.0,
                        facts
                            .columns
                            .get(&id)
                            .map_or(Bound::Buffer(id), |&q| Bound::Query(q)),
                    );
                }
            }
            _ => {}
        }
    }
    for step in &m.steps {
        if let Op::Bind(id, value) = step.op
            && m.stable_locals[id.index()]
            && let Some(&bound) = counts.get(&value.0)
        {
            limits.insert(
                id,
                match bound {
                    Bound::Buffer(src) => Bound::Range(src),
                    other => other,
                },
            );
        }
    }
    // An immutable lookup result is either missing or a valid row of this
    // query until publication. Only the non-missing branch carries the proof.
    let mut candidates = HashMap::new();
    for step in &m.steps {
        if let Op::Bind(id, value) = step.op
            && m.stable_locals[id.index()]
            && let Some(&query) = lookups.get(&value.0)
        {
            candidates.insert(id, query);
        }
    }
    let mut inverted = std::collections::HashSet::new();
    for step in &m.steps {
        if let Op::Compute {
            out,
            scalar: Scalar::Binary(op @ (Binary::Equal | Binary::NotEqual), a, b),
            ..
        } = step.op
            && let Some(&local) = reads.get(&a.0)
            && missing.contains(&b.0)
            && let Some(&query) = candidates.get(&local)
        {
            guards.insert(out.0, (local, Bound::Query(query)));
            if op == Binary::Equal {
                inverted.insert(out.0);
            }
        }
        if let Op::Compute {
            out,
            scalar: Scalar::Binary(Binary::Less, a, b),
            ..
        } = step.op
            && let Some(&local) = reads.get(&a.0)
            && let Some(&bound) = counts
                .get(&b.0)
                .or_else(|| reads.get(&b.0).and_then(|l| limits.get(l)))
        {
            guards.insert(out.0, (local, bound));
        }
    }
    // For "row != missing && ..." and "row == missing || ...", the
    // short-circuit RHS and the continuing branch have the same valid row.
    for step in &m.steps {
        if let Op::ShortCircuit {
            out,
            left,
            on,
            ref right,
            otherwise: None,
            ..
        } = step.op
            && let Some(&(local, Bound::Query(query))) = guards.get(&left.0)
            && candidates.get(&local) == Some(&query)
            && on != inverted.contains(&left.0)
        {
            for rhs in &m.steps[right.clone()] {
                if let Op::Read { out, .. } = rhs.op
                    && reads.get(&out.0) == Some(&local)
                {
                    facts.valid.insert(out.0, query);
                }
            }
            guards.insert(out.0, (local, Bound::Query(query)));
            if !on {
                inverted.insert(out.0);
            }
        }
    }
    for step in &m.steps {
        if let Op::QueryIndex(out, q, entity, _) = step.op
            && reads.get(&entity.0).and_then(|id| sources.get(id)) == Some(&q)
        {
            facts.members.insert(out.0, q);
            facts.valid.insert(out.0, q);
        }
    }
    for step in &m.steps {
        if let Op::Bind(id, value) = step.op
            && m.stable_locals[id.index()]
            && let Some(&q) = facts
                .members
                .get(&value.0)
                .or_else(|| reads.get(&value.0).and_then(|l| rows.get(l)))
        {
            rows.insert(id, q);
        }
    }
    for (&temp, id) in &reads {
        if let Some(&q) = rows.get(id) {
            facts.valid.insert(temp, q);
        }
    }

    // Half-open bounds for direct induction-variable accesses. Only use
    // literal limits and a direct count clipped by a literal. The parallel
    // body cannot resize its inputs.
    // A partition freezes all three shapes. The runtime verifies that the
    // dispatched interval covers rows exactly, including on cached dispatches.
    let mut intervals = HashMap::new();
    let mut iteration_bounds = HashMap::new();
    let mut partitions = HashMap::new();
    for block in &m.blocks {
        if let Exit::ParallelFor {
            loop_id,
            start,
            end,
            ..
        } = block.exit
        {
            let ploop = &m.parallel_loops[loop_id];
            let lo = constants.get(&start.0).copied().unwrap_or(0);
            let hi = clipped
                .get(&end.0)
                .map(|x| x.1)
                .or_else(|| constants.get(&end.0).copied())
                .unwrap_or(u32::MAX);
            if lo != 0 || hi != u32::MAX {
                intervals.insert(ploop.index, (lo, hi));
            }
            if let Some(&bound) = counts
                .get(&end.0)
                .or_else(|| clipped.get(&end.0).map(|x| &x.0))
            {
                iteration_bounds.insert(ploop.index, bound);
            }
            if let Some(([rows, _, dst], _)) = ploop.partition {
                partitions.insert(ploop.index, (rows, dst));
            }
        }
    }
    for (&temp, local) in &reads {
        if let Some(&bounds) = intervals.get(local) {
            facts.intervals.insert(temp, bounds);
        }
        match iteration_bounds.get(local) {
            Some(Bound::Buffer(id) | Bound::Range(id)) => {
                facts.in_range.insert(temp, *id);
            }
            Some(Bound::Query(q)) => {
                facts.valid.insert(temp, *q);
            }
            None => {}
        }
    }
    let mut entries = HashMap::new();
    for step in &m.steps {
        if let Op::Read { out, place, .. } = step.op
            && let Address::Index(record, _) = m.places[place.0].address
            && let Address::Index(base, i) = m.places[record.0].address
            && let Some(&(rows, dst)) = reads.get(&i.0).and_then(|l| partitions.get(l))
            && global(m, base) == Some(rows)
        {
            entries.insert(out.0, dst);
        }
    }
    for step in &m.steps {
        if let Op::BufferSubscript(base, i) = step.op
            && let Some(buffer) = global(m, base)
        {
            // The interval may be bounded by a different buffer's count.
            // Apply the row-table proof only to reads of that table.
            if let Some(&(rows, _)) = reads.get(&i.0).and_then(|l| partitions.get(l))
                && rows == buffer
            {
                facts.in_range.insert(i.0, rows);
            }
            if entries.get(&i.0) == Some(&buffer) {
                facts.partition_entries.insert(i.0);
            }
        }
    }

    let mut pred = vec![Vec::new(); m.blocks.len()];
    for (i, block) in m.blocks.iter().enumerate() {
        for next in block.exit.targets().into_iter().flatten() {
            pred[next.0].push(i);
        }
    }
    let mut stable = vec![false; m.blocks.len()];
    for function in m.functions.iter().flatten() {
        pred[function.entry.0].push(usize::MAX);
        if invalidations.range(function.temps.clone()).next().is_none() {
            stable[function.blocks.clone()].fill(true);
        }
    }
    for (header, block) in m.blocks.iter().enumerate() {
        // The address is consumed in the same expression as its subscript.
        // Keep the second check when an intervening RHS may shrink storage,
        // even if the buffer was large enough when evaluating the LHS.
        for step in m.steps[block.code.clone()].iter().rev() {
            match step.op {
                Op::BufferSubscript(_, i) => {
                    facts.stable_shape.insert(i.0);
                }
                Op::ShortCircuit { .. }
                | Op::Call(..)
                | Op::Observe(..)
                | Op::Derived(..)
                | Op::Buffer {
                    op: BufferOp::Truncate | BufferOp::Clear,
                    ..
                } if !stable[header] => break,
                _ => {}
            }
        }
        let Exit::Branch(cond, yes, no) = block.exit else {
            continue;
        };
        let yes = if inverted.contains(&cond.0) { no } else { yes };
        let Some(&(id, bound)) = guards.get(&cond.0) else {
            continue;
        };
        if borrowed.contains(&id) {
            continue;
        }
        if let Bound::Buffer(src) = bound
            && pred[header].len() == 2
            && let Some(push) = reserved_push(hir, m, &pred, header, yes, id, src)
        {
            facts.reserved.insert(push.0);
        }
        if !matches!(bound, Bound::Query(_)) && !stable[header] {
            continue;
        }
        // At a join every predecessor must carry the same proof.
        let mut incoming = HashMap::new();
        let mut pending = vec![yes];
        while let Some(next) = pending.pop() {
            let left = incoming.entry(next.0).or_insert(pred[next.0].len());
            *left -= 1;
            if *left != 0 {
                continue;
            }
            let block = &m.blocks[next.0];
            let mut unchanged = true;
            for step in &m.steps[block.code.clone()] {
                if writes(m, &step.op, id) {
                    unchanged = false;
                    break;
                }
                if let Op::Read { out, .. } = step.op
                    && reads.get(&out.0) == Some(&id)
                {
                    match bound {
                        Bound::Query(q) => {
                            facts.valid.insert(out.0, q);
                        }
                        Bound::Buffer(src) | Bound::Range(src) => {
                            facts.in_range.insert(out.0, src);
                        }
                    }
                }
            }
            if unchanged {
                pending.extend(block.exit.targets().into_iter().flatten());
            }
        }
    }
    facts
}

#[derive(Clone, Copy)]
enum Bound {
    Range(DeclId),
    Query(usize),
    Buffer(DeclId),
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
                    argument: Some(v),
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
// The false arm always fails the ordinary bounds check. Two successful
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
    // Inspect the sentinel without rewriting the index. The checked addition,
    // map lookup and destination bounds check still execute in source order.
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
