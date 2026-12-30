//! Facts valid between structural publications. Temps are single assignment.
use crate::ir::{BufferOp, Constant, LocalId, Type};
use crate::native::{low::*, world::Binding};
use crate::syntax::ast::{Binary, DeclId};
use std::collections::{BTreeSet, HashMap, HashSet};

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
    flow.bind_limits(m);
    flow.bind_lookups(m);
    flow.comparisons(m);
    flow.short_circuits(m, &mut facts);
    flow.member_rows(m, &mut facts);
    let partitions = flow.parallel_bounds(m, &mut facts);
    flow.partition_entries(m, &mut facts, &partitions);
    flow.branches(hir, m, &mut facts);
    flow.loop_indices(m, &mut facts);
    facts
}

/// A buffer in a local or in a field: its root and the fields to it.
type Path = (Result<LocalId, DeclId>, Vec<crate::ir::FieldId>);

fn path(m: &Module<'_>, mut p: PlaceId) -> Option<Path> {
    let mut fields = Vec::new();
    loop {
        match m.places[p.0].address {
            Address::Field(base, field) => {
                fields.push(field);
                p = base;
            }
            Address::Local(id) => return Some((Ok(id), fields)),
            Address::Global(id) => return Some((Err(id), fields)),
            Address::Index(..) => return None,
        }
    }
}

/// The rows and destination buffers of each partitioned loop index.
type Partitions = HashMap<LocalId, (DeclId, DeclId)>;

/// What the single-assignment temps and stable locals hold.
#[derive(Default)]
struct Flow {
    /// Query whose source entity a local holds.
    sources: HashMap<LocalId, usize>,
    constants: HashMap<usize, u32>,
    /// Temps holding `min(count, constant)`.
    clipped: HashMap<usize, (Bound, u32)>,
    /// Temps holding the missing row, `u32::MAX`.
    missing: HashSet<usize>,
    lookups: HashMap<usize, usize>,
    /// Local read by a temp.
    reads: HashMap<usize, LocalId>,
    counts: HashMap<usize, Bound>,
    /// Buffers that are not plain globals, for `Bound::Path`.
    paths: Vec<Path>,
    /// Temps of steps that replace a value holding buffers.
    replaced: BTreeSet<usize>,
    /// Temps proven within one of `paths`.
    within: HashMap<usize, usize>,
    limits: HashMap<LocalId, Bound>,
    /// Temps of steps that can shorten a buffer.
    invalidations: BTreeSet<usize>,
    borrowed: HashSet<LocalId>,
    /// Locals holding a lookup result: a row of the query or missing.
    candidates: HashMap<LocalId, usize>,
    /// Conditions that prove a local within a bound.
    guards: HashMap<usize, (LocalId, Bound)>,
    /// Guards that prove it when false.
    inverted: HashSet<usize>,
}

impl Flow {
    fn collect(&mut self, hir: &crate::ir::Hir, m: &Module<'_>, facts: &mut BufferFacts) {
        for scan in &m.scans {
            for &(local, binding) in &scan.bindings {
                if matches!(binding, Binding::Source) {
                    self.sources.insert(local, scan.query.index());
                }
            }
        }
        for step in &m.steps {
            match step.op {
                Op::Literal(out, Constant::Int(n)) => {
                    if let Ok(n) = u32::try_from(n) {
                        if !m.parallel_loops.is_empty() {
                            self.constants.insert(out.0, n);
                        }
                        if n == u32::MAX {
                            self.missing.insert(out.0);
                        }
                    }
                }
                Op::Prepared(out, id) => {
                    if let Constant::Int(n) = hir.constants[id.index()]
                        && let Ok(n) = u32::try_from(n)
                    {
                        if n == u32::MAX {
                            self.missing.insert(out.0);
                        }
                        if !m.parallel_loops.is_empty() {
                            self.constants.insert(out.0, n);
                        }
                    }
                }
                Op::Compute {
                    out,
                    scalar: Scalar::Builtin(crate::ir::Builtin::Min, a, Some(b), None),
                    ..
                } => {
                    for (count, limit) in [(a, b), (b, a)] {
                        if let Some(&bound) = self.counts.get(&count.0)
                            && let Some(&n) = self.constants.get(&limit.0)
                        {
                            self.clipped.insert(out.0, (bound, n));
                        }
                    }
                }
                Op::Store(place, value) if m.layouts.get(m.places[place.0].ty).owned => {
                    self.replaced.insert(value.0);
                }
                Op::QueryIndex(out, q, ..) => {
                    self.lookups.insert(out.0, q);
                }
                // Include nested expression steps. A saved end is usable only
                // in a function that cannot shorten the buffer.
                Op::Buffer { out, op, .. } if op.shrinks() => {
                    self.invalidations.insert(out.0);
                }
                Op::Observe(out, _) | Op::Derived(out, ..) => {
                    self.invalidations.insert(out.0);
                }
                Op::Call(out, callee, ..)
                    if !hir.declarations[callee.index()].constant_function =>
                {
                    self.invalidations.insert(out.0);
                }
                Op::Buffer {
                    out,
                    base,
                    op: BufferOp::CheckedEnd,
                    ..
                } => {
                    if let Some(id) = global(m, base) {
                        self.counts.insert(out.0, Bound::Range(id));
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
                Op::QueryRows {
                    out,
                    query,
                    index: None,
                    ..
                } => {
                    self.counts.insert(out.0, Bound::Query(query.index()));
                }
                Op::Buffer {
                    out,
                    base,
                    op: BufferOp::Count,
                    ..
                } => {
                    if let Some(id) = global(m, base) {
                        self.counts.insert(
                            out.0,
                            facts
                                .columns
                                .get(&id)
                                .map_or(Bound::Buffer(id), |&q| Bound::Query(q)),
                        );
                    } else if let Some(path) = path(m, base) {
                        self.counts.insert(out.0, Bound::Path(self.paths.len()));
                        self.paths.push(path);
                    }
                }
                _ => {}
            }
        }
    }

    fn bind_limits(&mut self, m: &Module<'_>) {
        for step in &m.steps {
            if let Op::Bind(id, value) = step.op
                && m.stable_locals[id.index()]
                && let Some(&bound) = self.counts.get(&value.0)
            {
                self.limits.insert(
                    id,
                    match bound {
                        Bound::Buffer(src) => Bound::Range(src),
                        other => other,
                    },
                );
            }
        }
    }

    // An immutable lookup result is either missing or a valid row of this
    // query until publication. Only the non-missing branch carries the proof.
    fn bind_lookups(&mut self, m: &Module<'_>) {
        for step in &m.steps {
            if let Op::Bind(id, value) = step.op
                && m.stable_locals[id.index()]
                && let Some(&query) = self.lookups.get(&value.0)
            {
                self.candidates.insert(id, query);
            }
        }
    }

    fn comparisons(&mut self, m: &Module<'_>) {
        for step in &m.steps {
            if let Op::Compute {
                out,
                scalar: Scalar::Binary(op @ (Binary::Equal | Binary::NotEqual), a, b),
                ..
            } = step.op
                && let Some(&local) = self.reads.get(&a.0)
                && self.missing.contains(&b.0)
                && let Some(&query) = self.candidates.get(&local)
            {
                self.guards.insert(out.0, (local, Bound::Query(query)));
                if op == Binary::Equal {
                    self.inverted.insert(out.0);
                }
            }
            if let Op::Compute {
                out,
                scalar: Scalar::Binary(Binary::Less, a, b),
                ..
            } = step.op
                && let Some(&local) = self.reads.get(&a.0)
                && let Some(&bound) = self
                    .counts
                    .get(&b.0)
                    .or_else(|| self.reads.get(&b.0).and_then(|l| self.limits.get(l)))
            {
                self.guards.insert(out.0, (local, bound));
            }
        }
    }

    fn short_circuits(&mut self, m: &Module<'_>, facts: &mut BufferFacts) {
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
                && let Some(&(local, Bound::Query(query))) = self.guards.get(&left.0)
                && self.candidates.get(&local) == Some(&query)
                && on != self.inverted.contains(&left.0)
            {
                for rhs in &m.steps[right.clone()] {
                    if let Op::Read { out, .. } = rhs.op
                        && self.reads.get(&out.0) == Some(&local)
                    {
                        facts.valid.insert(out.0, query);
                    }
                }
                self.guards.insert(out.0, (local, Bound::Query(query)));
                if !on {
                    self.inverted.insert(out.0);
                }
            }
        }
    }

    /// Lookups of a query's own source entity always find a row.
    fn member_rows(&self, m: &Module<'_>, facts: &mut BufferFacts) {
        let mut rows = HashMap::new();
        for step in &m.steps {
            if let Op::QueryIndex(out, q, entity, _) = step.op
                && self
                    .reads
                    .get(&entity.0)
                    .and_then(|id| self.sources.get(id))
                    == Some(&q)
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
                    .or_else(|| self.reads.get(&value.0).and_then(|l| rows.get(l)))
            {
                rows.insert(id, q);
            }
        }
        for (&temp, id) in &self.reads {
            if let Some(&q) = rows.get(id) {
                facts.valid.insert(temp, q);
            }
        }
    }

    fn parallel_bounds(&self, m: &Module<'_>, facts: &mut BufferFacts) -> Partitions {
        // Half-open bounds for direct induction-variable accesses. Only use
        // literal limits and a direct count clipped by a literal. The parallel
        // body cannot resize its inputs.
        // A partition freezes all three shapes. The runtime verifies that the
        // dispatched interval covers rows exactly, including on cached dispatches.
        let mut intervals = HashMap::new();
        let mut iteration_bounds = HashMap::new();
        let mut partitions = Partitions::new();
        for block in &m.blocks {
            if let Exit::ParallelFor {
                loop_id,
                start,
                end,
                ..
            } = block.exit
            {
                let ploop = &m.parallel_loops[loop_id];
                let lo = self.constants.get(&start.0).copied().unwrap_or(0);
                let hi = self
                    .clipped
                    .get(&end.0)
                    .map(|x| x.1)
                    .or_else(|| self.constants.get(&end.0).copied())
                    .unwrap_or(u32::MAX);
                if lo != 0 || hi != u32::MAX {
                    intervals.insert(ploop.index, (lo, hi));
                }
                if let Some(&bound) = self
                    .counts
                    .get(&end.0)
                    .or_else(|| self.clipped.get(&end.0).map(|x| &x.0))
                {
                    iteration_bounds.insert(ploop.index, bound);
                }
                if let Some(([rows, _, dst], _)) = ploop.partition {
                    partitions.insert(ploop.index, (rows, dst));
                }
            }
        }
        for (&temp, local) in &self.reads {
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
                Some(Bound::Path(_)) | None => {}
            }
        }
        partitions
    }

    fn partition_entries(&self, m: &Module<'_>, facts: &mut BufferFacts, partitions: &Partitions) {
        let mut entries = HashMap::new();
        for step in &m.steps {
            if let Op::Read { out, place, .. } = step.op
                && let Address::Index(record, _) = m.places[place.0].address
                && let Address::Index(base, i) = m.places[record.0].address
                && let Some(&(rows, dst)) = self.reads.get(&i.0).and_then(|l| partitions.get(l))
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
                if let Some(&(rows, _)) = self.reads.get(&i.0).and_then(|l| partitions.get(l))
                    && rows == buffer
                {
                    facts.in_range.insert(i.0, rows);
                }
                if entries.get(&i.0) == Some(&buffer) {
                    facts.partition_entries.insert(i.0);
                }
            }
        }
    }

    fn branches(&mut self, hir: &crate::ir::Hir, m: &Module<'_>, facts: &mut BufferFacts) {
        let mut pred = vec![Vec::new(); m.blocks.len()];
        for (i, block) in m.blocks.iter().enumerate() {
            for next in block.exit.targets().into_iter().flatten() {
                pred[next.0].push(i);
            }
        }
        let mut stable = vec![false; m.blocks.len()];
        // No step replaces a record with its buffers either.
        let mut whole = stable.clone();
        for function in m.functions.iter().flatten() {
            // A `derive` is an expression without blocks: its entry is the next
            // function's, or past the end.
            if !function.blocks.is_empty() {
                pred[function.entry.0].push(usize::MAX);
            }
            if self
                .invalidations
                .range(function.temps.clone())
                .next()
                .is_none()
            {
                stable[function.blocks.clone()].fill(true);
            }
            if self.replaced.range(function.temps.clone()).next().is_none() {
                whole[function.blocks.clone()].fill(true);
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
                    Op::ShortCircuit { .. } | Op::Call(..) | Op::Observe(..) | Op::Derived(..)
                        if !stable[header] =>
                    {
                        break;
                    }
                    Op::Buffer { op, .. } if op.shrinks() && !stable[header] => break,
                    _ => {}
                }
            }
            let Exit::Branch(cond, yes, no) = block.exit else {
                continue;
            };
            let yes = if self.inverted.contains(&cond.0) {
                no
            } else {
                yes
            };
            let Some(&(id, bound)) = self.guards.get(&cond.0) else {
                continue;
            };
            if self.borrowed.contains(&id) {
                continue;
            }
            if let Bound::Buffer(src) = bound
                && pred[header].len() == 2
                && let Some(push) = reserved_push(hir, m, &pred, header, yes, id, src)
            {
                facts.reserved.insert(push.0);
            }
            if !matches!(bound, Bound::Query(_)) && !stable[header]
                || matches!(bound, Bound::Path(_)) && !whole[header]
            {
                continue;
            }
            let mut within = std::mem::take(&mut self.within);
            self.prove_from(m, facts, &mut within, &pred, yes, id, bound);
            self.within = within;
        }
    }

    /// The index of a `for` loop is a copy of its cursor. What the guard proves
    /// for the cursor holds for the copy.
    fn loop_indices(&self, m: &Module<'_>, facts: &mut BufferFacts) {
        #[derive(Clone, Copy)]
        enum Proof {
            Global(DeclId),
            Path(usize),
        }
        let mut copies: HashMap<LocalId, Proof> = HashMap::new();
        for step in &m.steps {
            if let Op::Bind(id, value) = step.op
                && m.stable_locals[id.index()]
                && !self.borrowed.contains(&id)
            {
                let proof = if let Some(&source) = facts.in_range.get(&value.0) {
                    Some(Proof::Global(source))
                } else if let Some(&path) = self.within.get(&value.0) {
                    Some(Proof::Path(path))
                } else {
                    self.reads
                        .get(&value.0)
                        .and_then(|from| copies.get(from))
                        .copied()
                };
                if let Some(proof) = proof {
                    copies.insert(id, proof);
                }
            }
        }
        let mut within = self.within.clone();
        for (&temp, local) in &self.reads {
            match copies.get(local) {
                Some(&Proof::Global(source)) => {
                    facts.in_range.insert(temp, source);
                }
                Some(&Proof::Path(path)) => {
                    within.insert(temp, path);
                }
                None => {}
            }
        }
        for step in &m.steps {
            if let Op::BufferSubscript(base, index) = step.op
                && let Some(&proven) = within.get(&index.0)
                && path(m, base).as_ref() == Some(&self.paths[proven])
            {
                facts.within.insert(index.0);
            }
        }
    }

    /// Mark the reads of `id` that `bound` covers from block `yes` onwards.
    fn prove_from(
        &self,
        m: &Module<'_>,
        facts: &mut BufferFacts,
        within: &mut HashMap<usize, usize>,
        pred: &[Vec<usize>],
        yes: BlockId,
        id: LocalId,
        bound: Bound,
    ) {
        let root = match bound {
            Bound::Path(path) => self.paths[path].0.ok(),
            _ => None,
        };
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
                if writes(m, &step.op, id) || root.is_some_and(|root| writes(m, &step.op, root)) {
                    unchanged = false;
                    break;
                }
                if let Op::Read { out, .. } = step.op
                    && self.reads.get(&out.0) == Some(&id)
                {
                    match bound {
                        Bound::Query(q) => {
                            facts.valid.insert(out.0, q);
                        }
                        Bound::Buffer(src) | Bound::Range(src) => {
                            facts.in_range.insert(out.0, src);
                        }
                        Bound::Path(path) => {
                            within.insert(out.0, path);
                        }
                    }
                }
            }
            if unchanged {
                pending.extend(block.exit.targets().into_iter().flatten());
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Bound {
    Range(DeclId),
    Query(usize),
    Buffer(DeclId),
    Path(usize),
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
