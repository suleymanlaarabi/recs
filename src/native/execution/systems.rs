//! Schedule publication-free stretches of the existing serial order. Each
//! region fits in one ready word, regardless of the entity count.
use super::fusion::Fusions;
use crate::ir::{AccessMode, BufferOp, Engine, Site, SlotKind, Type};
use crate::native::ecs::Stage;
use crate::native::low::{Address, Exit, Module, Op, PlaceId, Presence, Storage};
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
    pub render_changes: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::native) struct Task {
    pub work: DeclId,
    pub fused: Option<DeclId>,
    pub predecessors: u64,
    pub successors: u64,
    pub render_changes: bool,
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
pub(super) struct Effects {
    accesses: BTreeSet<Access>,
    rows: usize,
    pub(super) ranges: bool,
    render_changes: bool,
}

impl Effects {
    /// Different rows of `scan` can run at the same time.
    pub(super) fn row_local(&self, m: &Module<'_>, scan: usize) -> Result<(), &'static str> {
        let own = Domain::Scan(scan);
        for write in self.accesses.iter().filter(|a| a.write) {
            if write.domain != own {
                return Err("rows write shared state");
            }
            if self.accesses.iter().any(|other| {
                other.resource == write.resource
                    && other.domain != own
                    && write.conflicts(*other, m)
            }) {
                return Err("rows can read fields written by other rows");
            }
        }
        Ok(())
    }

    fn merge(&mut self, other: &Self) {
        self.accesses.extend(&other.accesses);
        self.rows = self.rows.saturating_add(other.rows);
        self.ranges |= other.ranges;
        self.render_changes |= other.render_changes;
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
                    if m.storage[local.index()] == Storage::Value {
                        return Some(());
                    }
                    if f.parameters.contains(&(local.index() as u32)) {
                        // A component-typed reference can mark renderer state
                        // in the callee even though its alias is summarized at
                        // the call site for data hazards.
                        if write
                            && m.engine_graphics
                            && matches!(m.local_types[local.index()], Type::Record(c) if
                                m.engine.is_some_and(|e| e.resources.contains_key(&c)
                                    || Some(c) == e.color || Some(c) == e.bloom))
                        {
                            return None;
                        }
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
                        })
                        .or_else(|| {
                            // A relation target may alias any row containing
                            // the component, regardless of the source query.
                            (!write && m.target_presences.contains(&local))
                                .then_some(Domain::Global)
                        })?;
                    if write && let Some(engine) = m.engine {
                        if engine.bindings.iter().any(|b| b.component == component)
                            || Some(component) == engine.color
                            || Some(component) == engine.bloom
                        {
                            return None;
                        }
                        if engine.resources.contains_key(&component) {
                            if Some(component) != engine.transform {
                                return None;
                            }
                            self.render_changes |= m.engine_graphics;
                        }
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

pub(super) fn checked(m: &Module<'_>, site: Site, local: Option<crate::ir::LocalId>) -> bool {
    !m.loans.checks.is_empty()
        && [AccessMode::Read, AccessMode::Write]
            .iter()
            .any(|&mode| m.loans.checks.contains_key(&(site, mode, local)))
}

pub(super) type Summaries = BTreeMap<usize, Result<Effects, &'static str>>;

fn summary<'a>(
    m: &Module<'_>,
    cache: &'a mut Summaries,
    id: usize,
) -> Result<&'a Effects, &'static str> {
    if !cache.contains_key(&id) {
        // A recursive call encounters the in-progress entry and fences the caller.
        cache.insert(id, Err("recursive call"));
        let result = analyze(m, cache, id);
        cache.insert(id, result);
    }
    cache[&id].as_ref().map_err(|reason| *reason)
}

fn analyze(m: &Module<'_>, cache: &mut Summaries, id: usize) -> Result<Effects, &'static str> {
    let f = m.functions[id].as_ref().ok_or("no native body")?;
    let h = &m.host;
    if h.timers.contains_key(&id) {
        return Err("system has an independent cadence");
    }
    if f.expression.is_some()
        || h.handlers.contains_key(&id)
        || h.work_activation.contains_key(&id)
        || h.reactions.contains_key(&id)
        || h.ready_slots.contains_key(&id)
    {
        return Err("guard, observer or engine entry point");
    }
    row_effects(m, cache, id)
}

/// The effects of a body whose caller evaluates its guard and activation.
pub(super) fn row_effects(
    m: &Module<'_>,
    cache: &mut Summaries,
    id: usize,
) -> Result<Effects, &'static str> {
    let f = m.functions[id].as_ref().ok_or("no native body")?;
    let h = &m.host;
    let work = DeclId::from_index(id);
    if f.blocks.is_empty()
        || h.change_queries.contains_key(&id)
        || m.engine.is_some_and(|e| {
            e.host_work.contains(&Some(work))
                || e.bindings.iter().any(|b| b.writer == work)
                || (e.functions.contains_key(&work) && e.math(work).is_none())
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
        return Err("guard, observer or engine entry point");
    }
    if m.engine.is_some_and(|e| e.math(work).is_some()) {
        return Ok(Effects::default());
    }
    let mut effects = Effects::default();
    for s in f.scans.clone() {
        let q = &m.scans[s];
        if q.pair_driver
            || q.pairs.iter().any(|p| p.filter == Filter::Changed)
            || (!m.loans.checks.is_empty()
                && q.bindings
                    .iter()
                    .any(|&(l, _)| checked(m, Site::Flow(q.next), Some(l))))
            || !q.projections.is_empty()
            || h.changed_pair_scans.contains(&s)
            || h.changed_scans.contains_key(&s)
            || h.scan_version_columns.contains_key(&s)
            || h.row_reaction_scans.contains_key(&s)
            || h.row_guards.contains_key(&s)
            || m.world_use.scans[s].virtual_sources
            || m.world_use.scans[s].cardinality.is_some()
        {
            return Err("scan requires change tracking, loans or special traversal");
        }
        for &t in q.tables.iter() {
            effects.rows = effects
                .rows
                .saturating_add(m.world.tables[t].entities.len());
        }
    }
    for block in f.blocks.clone() {
        if h.subscription_blocks.contains(&block) {
            return Err("subscription updates");
        }
        let b = &m.blocks[block];
        match b.exit {
            Exit::ParallelFor { loop_id, .. } => {
                let p = &m.parallel_loops[loop_id];
                if p.partition.is_some() || !p.claims.is_empty() {
                    return Err("partition or dynamic claims require their own dispatch");
                }
                effects.ranges = true;
            }
            Exit::Present {
                input: Presence::Dynamic(_),
                alias,
                ..
            } if m.target_presences.contains(&alias)
                && !checked(m, Site::Flow(b.origin), Some(alias))
                && !h.point_version_locals.contains(&alias.0)
                && !m.world_use.shared_slots.contains_key(&alias)
                && matches!(m.local_types[alias.index()], Type::Record(c) if
                        !m.projections.contains_key(&c.index())
                        && !h.point_version_components.contains(&c.index())) => {}
            Exit::Present { .. } => return Err("unsupported entity lookup"),
            Exit::StaticPresence { alias, .. }
                if m.world.dynamic || checked(m, Site::Flow(b.origin), Some(alias)) =>
            {
                return Err("tracked point access");
            }
            _ => {}
        }
        analyze_steps(m, cache, id, b.code.clone(), &mut effects)?;
    }
    // A transform write to a reference parameter cannot be deferred by
    // this function's caller. Keep the existing path for those helpers.
    let flags = m.engine_changes.get(id).copied().unwrap_or(0);
    let allowed = Engine::LOCAL | Engine::SURFACES_DIRTY | 2 | 4 | 8;
    if flags != 0 && (flags & !allowed != 0 || !effects.render_changes) {
        return Err("unsupported render mutation");
    }
    if effects.render_changes && (effects.ranges || !f.parameters.is_empty()) {
        return Err("render store in a nested range or helper");
    }
    Ok(effects)
}

fn analyze_steps(
    m: &Module<'_>,
    cache: &mut Summaries,
    id: usize,
    steps: std::ops::Range<usize>,
    effects: &mut Effects,
) -> Result<(), &'static str> {
    let h = &m.host;
    for i in steps {
        if h.dynamic_read_steps.contains(&i) || h.subscription_reads.contains(&i) {
            return Err("subscription read");
        }
        match m.steps[i].op {
            Op::Read { place, .. } | Op::Store(place, _) => {
                if checked(m, Site::Value(m.places[place.0].origin), None) {
                    return Err("runtime loan check");
                }
                effects
                    .access(m, id, place, matches!(m.steps[i].op, Op::Store(..)))
                    .ok_or("unproved store or alias")?;
            }
            Op::Borrow(out, place, site) => {
                if checked(m, Site::Value(site), None) {
                    return Err("runtime loan check");
                }
                effects
                    .access(m, id, place, m.references[out.0] == Storage::Exclusive)
                    .ok_or("unproved borrow")?;
            }
            Op::Call(_, callee, ref args, _) => {
                let target = m.functions[callee.index()]
                    .as_ref()
                    .ok_or("callee has no native body")?;
                for (param, arg) in target.parameters.clone().zip(&m.args[args.clone()]) {
                    if m.storage[param as usize] != m.references[arg.0] {
                        return Err("unsupported reference argument");
                    }
                }
                let nested = summary(m, cache, callee.index())?;
                if nested.render_changes {
                    return Err("callee writes render state");
                }
                effects.merge(nested);
            }
            Op::Buffer {
                base,
                op: BufferOp::Count | BufferOp::Capacity | BufferOp::CheckedEnd,
                ..
            } if matches!(m.places[base.0].address, Address::Global(_)) => {
                // Only the header is read. Structural mutations fence the region.
            }
            // A failed check ends the program. Concurrent work may report a
            // different failure than the serial order would have reached first.
            Op::BufferSubscript(base, _)
                if matches!(m.places[base.0].address, Address::Global(_)) => {}
            Op::Compute { .. }
            | Op::Literal(..)
            | Op::Prepared(..)
            | Op::TakeField(..)
            | Op::TakeIndex(..)
            | Op::Subscript(..)
            | Op::Array(..)
            | Op::Simd(..)
            | Op::Repeat(..)
            | Op::Record(..)
            | Op::Drop(..)
            | Op::EndLocal(..)
            | Op::Time(..)
            | Op::State(..)
            | Op::Bind(..) => {}
            // Includes aliases, side effects and nested step lists.
            Op::ShortCircuit {
                ref right,
                ref otherwise,
                ..
            } => {
                analyze_steps(m, cache, id, right.clone(), effects)?;
                if let Some((branch, _)) = otherwise {
                    analyze_steps(m, cache, id, branch.clone(), effects)?;
                }
            }
            _ => return Err("unsupported operation"),
        }
    }
    Ok(())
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
            render_changes: effects.render_changes,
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
                render_changes: r.tasks.iter().any(|task| task.render_changes),
                tasks: r.tasks,
                roots,
                participants,
                work_buffer,
            },
        );
    }
}

pub(super) fn plan(
    m: &Module<'_>,
    fusions: &Fusions,
    parallel: &BTreeMap<usize, super::fusion::Loop>,
    cache: &mut Summaries,
) -> (BTreeMap<u32, Graph>, BTreeMap<usize, &'static str>) {
    let mut graphs = BTreeMap::new();
    let mut rejected = BTreeMap::new();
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
                        let result = if m.host.for_work(&m.schedule, id) != &Default::default() {
                            Err("publishes ECS changes")
                        } else {
                            summary(m, cache, id.index())
                        };
                        match result {
                            Ok(accesses) => {
                                effects.merge(accesses);
                                // The same pool can help a system's row kernel.
                                effects.ranges |= m.world.dynamic
                                    && (fused.is_some() || parallel.contains_key(&id.index()));
                            }
                            Err(reason) => {
                                rejected.insert(id.index(), reason);
                                return None;
                            }
                        }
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
    let dispatched: BTreeSet<_> = graphs
        .values()
        .flat_map(|graph| {
            graph
                .tasks
                .iter()
                .flat_map(|task| [Some(task.work), task.fused].into_iter().flatten())
        })
        .map(|work| work.index())
        .collect();
    for work in m.schedule.work() {
        let index = work.index();
        if dispatched.contains(&index) {
            continue;
        }
        rejected.entry(index).or_insert_with(|| {
            if m.host.timers.contains_key(&index) {
                "system has an independent cadence"
            } else {
                "no profitable group of independent systems in this phase"
            }
        });
    }
    (graphs, rejected)
}
