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
    if m.dense_queries.is_empty()
        && !m.steps.iter().any(|s| {
            matches!(
                s.op,
                Op::Buffer {
                    op: BufferOp::Reserve | BufferOp::Count | BufferOp::CheckedEnd,
                    ..
                }
            )
        })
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
    let mut reads = HashMap::new();
    let mut rows = HashMap::new();
    let mut counts = HashMap::new();
    let mut guards = HashMap::new();
    let mut limits = HashMap::new();
    let mut invalidations = std::collections::BTreeSet::new();
    let mut borrowed = std::collections::HashSet::new();
    for step in &m.steps {
        match step.op {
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
    for step in &m.steps {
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
        let Exit::Branch(cond, yes, _) = block.exit else {
            continue;
        };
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
