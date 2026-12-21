//! Schedule publication-free stretches of the existing serial order. Each
//! region fits in one ready word, regardless of the entity count.
use super::fusion::Fusions;
use crate::ir::{AccessMode, BufferOp, Builtin, Site, SlotKind, Type};
use crate::native::ecs::Stage;
use crate::native::low::{Address, Exit, Guard, Module, Op, PlaceId, Scalar, Storage};
use crate::native::world::Binding;
use crate::syntax::ast::{DeclId, Filter};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, PartialEq, Eq)]
pub(in crate::native) struct Graph {
    pub end: u32,
    pub tasks: Vec<Task>,
    pub roots: u64,
    pub participants: u32,
    pub work_buffer: Option<usize>,
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::native) struct Task {
    pub work: DeclId,
    pub fused: Option<DeclId>,
    pub predecessors: u64,
    pub successors: u64,
}

#[derive(Clone, Copy, PartialOrd, Ord, PartialEq, Eq)]
enum Domain {
    Global,
    Elements(u32, u32),
    Scan(usize),
    Entity { table: usize, row: u32 },
}

#[derive(Clone, Copy, PartialOrd, Ord, PartialEq, Eq)]
struct Access {
    resource: usize,
    domain: Domain,
    start: u64,
    end: u64,
    write: bool,
}

impl Access {
    fn conflicts(self, other: Self, m: &Module<'_>) -> bool {
        if !(self.write || other.write) || self.start >= other.end || other.start >= self.end {
            return false;
        }
        let (a, b) = match (self.domain, other.domain) {
            (Domain::Elements(a, b), Domain::Elements(c, d)) => return a < d && c < b,
            (Domain::Scan(a), Domain::Scan(b)) => (a, b),
            (Domain::Entity { table, .. }, Domain::Scan(s))
            | (Domain::Scan(s), Domain::Entity { table, .. }) => {
                return m.scans[s].tables.contains(&table);
            }
            (Domain::Entity { .. }, Domain::Entity { .. }) => return self.domain == other.domain,
            _ => return true,
        };
        if !m.world.dynamic || !m.commands.creates_tables() {
            return m.scans[a]
                .tables
                .iter()
                .any(|t| m.scans[b].tables.contains(t));
        }
        // New archetypes may appear. Only contradictory membership requirements
        // prove disjointness for the lifetime of the program.
        let filters =
            |i: usize| &m.world_use.query_matches[m.world_use.scans[i].query_match].filters;
        !filters(a).iter().any(|&(id, f)| {
            filters(b)
                .iter()
                .any(|&(key, g)| key == id && (f == Filter::Excluded) != (g == Filter::Excluded))
        })
    }
}

#[derive(Clone, Default)]
struct Effects {
    accesses: BTreeSet<Access>,
    rows: usize,
    ranges: bool,
}

impl Effects {
    fn merge(&mut self, other: &Self) {
        self.accesses.extend(&other.accesses);
        self.rows = self.rows.saturating_add(other.rows);
        self.ranges |= other.ranges;
    }

    fn access(&mut self, m: &Module<'_>, owner: usize, mut p: PlaceId, write: bool) -> Option<()> {
        if write && m.host.writes.contains_key(&p.0) {
            return None;
        }
        let f = m.functions[owner].as_ref()?;
        let mut domain = Domain::Global;
        let mut start = 0;
        let mut size = m.layouts.get(m.places[p.0].ty).size;
        let (resource, domain) = loop {
            match m.places[p.0].address {
                Address::Field(base, field) => {
                    start += m.layouts.offsets[field.index()];
                    p = base;
                }
                Address::Index(base, index) => {
                    if let (Type::Buffer(_), Address::Global(g)) =
                        (m.places[base.0].ty, m.places[base.0].address)
                    {
                        // Partition stamps are shared even by disjoint writes.
                        if write && m.buffers.versioned.contains(&g.index()) {
                            return None;
                        }
                        let (lo, hi) = if m.buffers.packed.contains(&g) {
                            (0, u32::MAX)
                        } else {
                            m.buffers
                                .intervals
                                .get(&index.0)
                                .copied()
                                .unwrap_or((0, u32::MAX))
                        };
                        domain = Domain::Elements(lo, hi);
                    } else {
                        start = 0;
                        size = m.layouts.get(m.places[base.0].ty).size;
                    }
                    p = base;
                }
                Address::Global(id) => break (id, domain),
                Address::Local(local) => {
                    // Reference parameters are covered by the caller's borrow of
                    // the entire argument, including any reborrows.
                    if m.storage[local.index()] == Storage::Value
                        || f.parameters.contains(&(local.index() as u32))
                    {
                        return Some(());
                    }
                    let Type::Record(component) = m.local_types[local.index()] else {
                        return None;
                    };
                    if m.projections.contains_key(&component.index()) {
                        return None;
                    }
                    let domain = f
                        .scans
                        .clone()
                        .find_map(|s| {
                            m.scans[s]
                                .bindings
                                .iter()
                                .any(|&(l, b)| l == local && b == Binding::Column(component))
                                .then_some(Domain::Scan(s))
                        })
                        .or_else(|| {
                            f.blocks.clone().find_map(|i| match m.blocks[i].exit {
                                Exit::StaticPresence {
                                    location: Some(at),
                                    alias,
                                    ..
                                } if alias == local && !m.world.dynamic => Some(Domain::Entity {
                                    table: at.table,
                                    row: at.row,
                                }),
                                _ => None,
                            })
                        })?;
                    if write
                        && m.engine.is_some_and(|e| {
                            e.resources.contains_key(&component)
                                || e.bindings.iter().any(|b| b.component == component)
                                || Some(component) == e.color
                                || Some(component) == e.bloom
                        })
                    {
                        return None;
                    }
                    break (component, domain);
                }
            }
        };
        if write
            && (m.host.versioned.contains(&resource.index())
                || m.host.row_address_resources.contains(&resource.index())
                || m.host.row_observed_resources.contains(&resource.index()))
        {
            return None;
        }
        self.accesses.insert(Access {
            resource: resource.index(),
            domain,
            start,
            end: start + size,
            write,
        });
        Some(())
    }
}

fn checked(m: &Module<'_>, site: Site, local: Option<crate::ir::LocalId>) -> bool {
    !m.loans.checks.is_empty()
        && [AccessMode::Read, AccessMode::Write]
            .iter()
            .any(|&mode| m.loans.checks.contains_key(&(site, mode, local)))
}

type Summaries = BTreeMap<usize, Option<Effects>>;

fn summary<'a>(m: &Module<'_>, cache: &'a mut Summaries, id: usize) -> Option<&'a Effects> {
    if !cache.contains_key(&id) {
        // A recursive call encounters the in-progress entry and fences the caller.
        cache.insert(id, None);
        let result = analyze(m, cache, id);
        cache.insert(id, result);
    }
    cache[&id].as_ref()
}

fn analyze(m: &Module<'_>, cache: &mut Summaries, id: usize) -> Option<Effects> {
    let f = m.functions[id].as_ref()?;
    let h = &m.host;
    let work = DeclId::from_index(id);
    if f.expression.is_some()
        || f.blocks.is_empty()
        || m.engine_changes.get(id).is_some_and(|&x| x != 0)
        || h.change_queries.contains_key(&id)
        || h.handlers.contains_key(&id)
        || h.work_activation.contains_key(&id)
        || h.reactions.contains_key(&id)
        || h.ready_slots.contains_key(&id)
        || h.timers.contains_key(&id)
        || m.engine.is_some_and(|e| {
            e.host_work.contains(&Some(work))
                || e.bindings.iter().any(|b| b.writer == work)
                || e.functions.contains_key(&work)
                || e.tweens
                    .iter()
                    .any(|t| (t.start.index()..t.start.index() + 5).contains(&id))
        })
        || !m.loans.parameters[id].is_empty()
        || f.temps.clone().any(|t| m.layouts.get(m.temps[t]).owned)
        || f.locals.iter().any(|l| {
            m.storage[l.index()] == Storage::Value && m.layouts.get(m.local_types[l.index()]).owned
        })
    {
        return None;
    }
    let mut effects = Effects::default();
    for s in f.scans.clone() {
        let q = &m.scans[s];
        if q.pair_driver
            || !q.pairs.is_empty()
            || (!m.loans.checks.is_empty()
                && q.bindings
                    .iter()
                    .any(|&(l, _)| checked(m, Site::Flow(q.next), Some(l))))
            || !q.projections.is_empty()
            || h.changed_scans.contains_key(&s)
            || h.scan_version_columns.contains_key(&s)
            || h.row_reaction_scans.contains_key(&s)
            || h.row_guards.contains_key(&s)
            || m.world_use.scans[s].virtual_sources
            || m.world_use.scans[s].cardinality.is_some()
        {
            return None;
        }
        for &t in q.tables.iter() {
            effects.rows = effects
                .rows
                .saturating_add(m.world.tables[t].entities.len());
        }
    }
    for block in f.blocks.clone() {
        if h.subscription_blocks.contains(&block) {
            return None;
        }
        let b = &m.blocks[block];
        match b.exit {
            Exit::ParallelFor { loop_id, .. } => {
                let p = &m.parallel_loops[loop_id];
                if p.partition.is_some() || !p.claims.is_empty() {
                    return None;
                }
                effects.ranges = true;
            }
            Exit::Present { .. } => return None,
            Exit::StaticPresence { alias, .. }
                if m.world.dynamic || checked(m, Site::Flow(b.origin), Some(alias)) =>
            {
                return None;
            }
            _ => {}
        }
        for i in b.code.clone() {
            if h.dynamic_read_steps.contains(&i) || h.subscription_reads.contains(&i) {
                return None;
            }
            match m.steps[i].op {
                Op::Read { place, .. } | Op::Store(place, _) => {
                    if checked(m, Site::Value(m.places[place.0].origin), None) {
                        return None;
                    }
                    effects.access(m, id, place, matches!(m.steps[i].op, Op::Store(..)))?;
                }
                Op::Borrow(out, place, site) => {
                    if checked(m, Site::Value(site), None) {
                        return None;
                    }
                    effects.access(m, id, place, m.references[out.0] == Storage::Exclusive)?;
                }
                Op::Call(_, callee, ref args, _) => {
                    let target = m.functions[callee.index()].as_ref()?;
                    for (param, arg) in target.parameters.clone().zip(&m.args[args.clone()]) {
                        if m.storage[param as usize] != m.references[arg.0] {
                            return None;
                        }
                    }
                    effects.merge(summary(m, cache, callee.index())?);
                }
                Op::Buffer {
                    base,
                    op: BufferOp::Count | BufferOp::Capacity,
                    ..
                } if matches!(m.places[base.0].address, Address::Global(_)) => {
                    // Only the header is read. Structural mutations fence the region.
                }
                Op::BufferSubscript(base, index)
                    if matches!(m.places[base.0].address,
                    Address::Global(g) if m.buffers.proves_index(g, index)) => {}
                // Signed abs emits an overflow check inside the intrinsic.
                Op::Compute {
                    scalar: Scalar::Builtin(Builtin::Abs, ..),
                    out,
                    ..
                } if matches!(m.ty(out), Type::Int { signed: true, .. }) => return None,
                Op::Compute {
                    guard: Guard::None | Guard::Proven(_) | Guard::InfallibleCast,
                    ..
                }
                | Op::Literal(..)
                | Op::Prepared(..)
                | Op::TakeField(..)
                | Op::TakeIndex(..)
                | Op::Subscript(_, None)
                | Op::Array(..)
                | Op::Simd(..)
                | Op::Repeat(..)
                | Op::Record(..)
                | Op::Drop(..)
                | Op::EndLocal(..)
                | Op::Time(..)
                | Op::State(..)
                | Op::Bind(..) => {}
                // Includes fallible operations, aliases, side effects and nested step lists.
                _ => return None,
            }
        }
    }
    Some(effects)
}

#[derive(Default)]
struct Region {
    tasks: Vec<Task>,
    owners: BTreeMap<usize, usize>,
    users: BTreeMap<usize, Vec<(usize, Access)>>,
    ancestors: Vec<u64>,
    rows: usize,
    ranges: bool,
}

impl Region {
    fn push(
        &mut self,
        m: &Module<'_>,
        orders: &BTreeMap<usize, Vec<DeclId>>,
        work: DeclId,
        fused: Option<DeclId>,
        effects: Effects,
    ) {
        let i = self.tasks.len();
        let mut deps = 0u64;
        for id in [Some(work), fused].into_iter().flatten() {
            for before in orders.get(&id.index()).into_iter().flatten() {
                if let Some(&j) = self.owners.get(&before.index()) {
                    deps |= 1 << j
                }
            }
        }
        for a in &effects.accesses {
            for &(j, b) in self.users.get(&a.resource).into_iter().flatten() {
                if deps & (1 << j) == 0 && a.conflicts(b, m) {
                    deps |= 1 << j
                }
            }
        }
        self.owners.insert(work.index(), i);
        if let Some(second) = fused {
            self.owners.insert(second.index(), i);
        }
        for a in effects.accesses {
            self.users.entry(a.resource).or_default().push((i, a));
        }
        let mut ancestors = deps;
        for j in (0..i).rev() {
            if deps & (1 << j) != 0 {
                deps &= !self.ancestors[j];
                ancestors |= self.ancestors[j];
                self.tasks[j].successors |= 1 << i;
            }
        }
        self.ancestors.push(ancestors);
        self.tasks.push(Task {
            work,
            fused,
            predecessors: deps,
            successors: 0,
        });
        self.rows = self.rows.saturating_add(effects.rows);
        self.ranges |= effects.ranges;
    }

    fn finish(&mut self, start: u32, end: u32, graphs: &mut BTreeMap<u32, Graph>) {
        let r = std::mem::take(self);
        if r.tasks.len() < 2 || (!r.ranges && r.rows < 512) {
            return;
        }
        let mut roots = 0;
        let mut width = 1;
        for (i, t) in r.tasks.iter().enumerate() {
            if t.predecessors == 0 {
                roots |= 1u64 << i
            }
            width = width.max(i as u32 + 1 - r.ancestors[i].count_ones());
        }
        if width == 1 {
            return;
        }
        // Explicit ranges have runtime bounds. Fixed scans can use at most
        // one additional participant per full row grain.
        let participants = if r.ranges {
            u32::MAX
        } else {
            width.saturating_add(u32::try_from(r.rows / super::ROW_GRAIN).unwrap_or(u32::MAX))
        };
        // A single shared buffer is a cheap size hint for a group of
        // range kernels. Empty and tiny batches stay on the calling thread.
        let mut buffers = r.users.iter().filter_map(|(&id, accesses)| {
            accesses
                .iter()
                .any(|(_, a)| matches!(a.domain, Domain::Elements(..)))
                .then_some(id)
        });
        let work_buffer = buffers
            .next()
            .filter(|_| r.ranges && r.rows == 0 && buffers.next().is_none());
        graphs.insert(
            start,
            Graph {
                end,
                tasks: r.tasks,
                roots,
                participants,
                work_buffer,
            },
        );
    }
}

pub(super) fn plan(m: &Module<'_>, fusions: &Fusions) -> BTreeMap<u32, Graph> {
    let mut graphs = BTreeMap::new();
    let mut cache = Summaries::new();
    let mut orders = BTreeMap::<_, Vec<_>>::new();
    for e in &m.schedule.facts.orders {
        orders.entry(e.after.index()).or_default().push(e.before);
    }
    for stage in [Stage::Startup, Stage::Tick, Stage::Shutdown] {
        for slots in m.schedule.stage_slots(stage) {
            let mut r = Region::default();
            let mut first = slots.start;
            let mut rank = first;
            while rank < slots.end {
                let fused = fusions.groups.get(&rank).map(|g| g.second.work);
                let next = rank + 1 + u32::from(fused.is_some());
                let candidate = (|| {
                    let SlotKind::Work(work) = m.schedule.facts.slots[rank as usize].kind else {
                        return None;
                    };
                    let mut effects = Effects::default();
                    for id in [Some(work), fused].into_iter().flatten() {
                        if m.host.for_work(&m.schedule, id) != &Default::default() {
                            return None;
                        }
                        effects.merge(summary(m, &mut cache, id.index())?);
                    }
                    Some((work, effects))
                })();
                if let Some((work, effects)) = candidate {
                    r.push(m, &orders, work, fused, effects);
                    if r.tasks.len() == 64 {
                        r.finish(first, next, &mut graphs);
                        first = next;
                    }
                } else {
                    r.finish(first, rank, &mut graphs);
                    first = next;
                }
                rank = next;
            }
            r.finish(first, slots.end, &mut graphs);
        }
    }
    graphs
}
