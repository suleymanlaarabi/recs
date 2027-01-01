//! What a body reads and writes, and whether its rows can run in any order.
use crate::ir::{AccessMode, BufferOp, Engine, Known, Site, Type};
use crate::native::low::{Address, Exit, Module, Op, PlaceId, Presence, Storage};
use crate::native::publication::Signal;
use crate::native::world::Binding;
use crate::syntax::ast::{DeclId, Filter};
use std::collections::{BTreeMap, BTreeSet};

/// Past every element: the length of a buffer and the address of its elements.
const HEADER: u64 = u64::MAX - 2;

#[derive(Clone, Copy, Debug, PartialOrd, Ord, PartialEq, Eq)]
enum Domain {
    Global,
    Elements(u32, u32),
    Scan(usize),
    Entity { table: usize, row: u32 },
}

#[derive(Clone, Copy, Debug, PartialOrd, Ord, PartialEq, Eq)]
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
        let filters =
            |i: usize| &m.world_use.query_matches[m.world_use.scans[i].query_match].filters;
        let both: Vec<_> = filters(a).iter().chain(filters(b)).copied().collect();
        if m.commands.excluded(&both) {
            return false;
        }
        if !m.commands.creates_tables() {
            return m.scans[a]
                .tables
                .iter()
                .any(|t| m.scans[b].tables.contains(t));
        }
        // New archetypes may appear. Disjointness must hold for every table
        // that the commands of the program can ever build.
        let contradiction = filters(a).iter().any(|&(id, f)| {
            filters(b)
                .iter()
                .any(|&(key, g)| key == id && (f == Filter::Excluded) != (g == Filter::Excluded))
        });
        if contradiction {
            return false;
        }
        m.commands.can_match(&m.world, &both)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::native) struct Effects {
    accesses: BTreeSet<Access>,
    /// Buffers that the rows push to, joined after them in their order.
    pushes: BTreeSet<usize>,
    pub(super) ranges: bool,
    render_changes: bool,
}

impl Effects {
    /// Different rows of `scan` can run at the same time.
    pub(super) fn row_local(&self, m: &Module<'_>, scan: usize) -> Result<(), &'static str> {
        let own = Domain::Scan(scan);
        if self.accesses.iter().any(|a| self.pushes.contains(&a.resource)) {
            return Err("rows push to a buffer that they also read");
        }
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

    /// The first data that keeps two whole bodies in their order: one of
    /// them writes bytes of it that the other reads or writes.
    pub(in crate::native) fn conflict(&self, other: &Self, m: &Module<'_>) -> Option<DeclId> {
        self.accesses.iter().find_map(|a| {
            other
                .accesses
                .iter()
                .any(|&b| a.resource == b.resource && a.conflicts(b, m))
                .then(|| DeclId::from_index(a.resource))
        })
    }

    /// Whether the body writes components that the renderer follows.
    pub(in crate::native) fn render_changes(&self) -> bool {
        self.render_changes
    }

    fn merge(&mut self, other: &Self) {
        self.accesses.extend(&other.accesses);
        self.ranges |= other.ranges;
        self.pushes.extend(&other.pushes);
    }

    /// The length of a buffer that a resource holds, and where it is.
    fn header(&mut self, buffer: usize, write: bool) {
        self.accesses.insert(Access {
            resource: buffer,
            domain: Domain::Global,
            start: HEADER,
            end: HEADER + 1,
            write,
        });
    }

    fn access(
        &mut self,
        m: &Module<'_>,
        owner: usize,
        mut p: PlaceId,
        write: bool,
        stored: bool,
        system: bool,
    ) -> Option<()> {
        // A store that only marks its own row keeps the rows independent.
        let scanned = stored && write && m.host.scan_marks(p.0).is_some();
        // A whole system can also mark rows it does not scan: it owns the
        // column of marks for the time it runs.
        let versioned = system
            && write
            && m.host.writes.get(&p.0).is_some_and(|writes| {
                writes
                    .iter()
                    .all(|w| matches!(w.signal, Signal::Version(_)))
            });
        let marks = scanned || versioned;
        if write && !marks && m.host.writes.contains_key(&p.0) {
            return None;
        }
        // Saves record what changes in one shared list.
        if system && write && m.host.persist_writes.contains_key(&p.0) {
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
                        // The row of a visited entity is its own, like its components.
                        domain = match m.buffers.rows.get(&index.0) {
                            Some(&scan) if f.scans.contains(&scan) => Domain::Scan(scan),
                            _ => Domain::Elements(lo, hi),
                        };
                    } else {
                        // The elements of a buffer belong to the value that holds
                        // it: who reaches the header of another row, and only
                        // them, reaches its elements.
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
                                    || Some(c) == e.id(Known::Color) || Some(c) == e.id(Known::Bloom)))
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
                                Exit::Present {
                                    input: Presence::Scan { scan, .. },
                                    alias,
                                    ..
                                } if alias == local => Some(Domain::Scan(scan)),
                                Exit::StaticPresence {
                                    location: Some(at),
                                    alias,
                                    ..
                                } if alias == local && !true => Some(Domain::Entity {
                                    table: at.table,
                                    row: at.row,
                                }),
                                _ => None,
                            })
                        })
                        .or_else(|| {
                            // The entity looked up, by its handle or as the
                            // target of a relation, may be any row that has
                            // the component.
                            (!write
                                && (m.target_presences.contains(&local)
                                    || looked_up(m, f, local)))
                            .then_some(Domain::Global)
                        })
                        // A whole system may reach any row: it then waits for
                        // every other access to the component.
                        .or(system.then_some(Domain::Global))?;
                    if write && let Some(engine) = m.engine {
                        if engine.bindings.iter().any(|b| b.component == component)
                            || Some(component) == engine.id(Known::Color)
                            || Some(component) == engine.id(Known::Bloom)
                        {
                            return None;
                        }
                        if engine.resources.contains_key(&component) {
                            if Some(component) != engine.id(Known::Transform3d)
                                && Some(component) != engine.id(Known::Visible)
                            {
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
            && (!marks && m.host.versioned.contains(&resource.index())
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
        // Two systems that write different fields of a tracked component
        // still share its marks, kept past the last byte.
        if system && write && m.host.versioned.contains(&resource.index()) {
            self.accesses.insert(Access {
                resource: resource.index(),
                domain,
                start: u64::MAX - 1,
                end: u64::MAX,
                write,
            });
        }
        Some(())
    }
}

/// Whether the local is a component found by a handle in this function.
fn looked_up(m: &Module<'_>, f: &crate::native::low::Function, local: crate::ir::LocalId) -> bool {
    f.blocks.clone().any(|i| {
        matches!(m.blocks[i].exit, Exit::Present { input: Presence::Dynamic(_), alias, .. } if alias == local)
    })
}

pub(super) fn checked(m: &Module<'_>, site: Site, local: Option<crate::ir::LocalId>) -> bool {
    !m.loans.checks.is_empty()
        && [AccessMode::Read, AccessMode::Write]
            .iter()
            .any(|&mode| m.loans.checks.contains_key(&(site, mode, local)))
}

/// Effects of the callees met so far.
#[derive(Default)]
pub(super) struct Summaries {
    /// Summarize whole systems rather than the rows of one scan.
    system: bool,
    callees: BTreeMap<usize, Result<Effects, &'static str>>,
}

impl Summaries {
    pub fn systems() -> Self {
        Self {
            system: true,
            ..Self::default()
        }
    }
}

fn summary<'a>(
    m: &Module<'_>,
    cache: &'a mut Summaries,
    id: usize,
) -> Result<&'a Effects, &'static str> {
    if !cache.callees.contains_key(&id) {
        // A recursive call encounters the in-progress entry and fences the caller.
        cache.callees.insert(id, Err("recursive call"));
        // Opening a tracked column belongs to the thread that starts the scan.
        let tracked = !cache.system
            && m.functions[id]
                .as_ref()
                .is_some_and(|f| f.scans.clone().any(|s| m.host.scans[s].writes_versions()));
        let result = if tracked {
            Err("callee scan requires change tracking")
        } else {
            effects_of(m, cache, id)
        };
        cache.callees.insert(id, result);
    }
    cache.callees[&id].as_ref().map_err(|reason| *reason)
}

/// The effects of a body whose caller evaluates its guard and activation.
pub(super) fn row_effects(
    m: &Module<'_>,
    cache: &mut Summaries,
    id: usize,
) -> Result<Effects, &'static str> {
    effects_of(m, cache, id)
}

fn effects_of(
    m: &Module<'_>,
    cache: &mut Summaries,
    id: usize,
) -> Result<Effects, &'static str> {
    // A body frees the buffers it declares.
    let owned = |ty| m.layouts.get(ty).owned && !matches!(ty, Type::Buffer(_));
    let f = m.functions[id].as_ref().ok_or("no native body")?;
    let h = &m.host;
    let work = DeclId::from_index(id);
    if f.blocks.is_empty() {
        return Err("no native body");
    }
    if !h.works[id].change_queries.is_empty() {
        return Err("change tracking");
    }
    if m.engine.is_some_and(|e| {
        e.is_host_work(work)
            || e.bindings.iter().any(|b| b.writer == work)
            || (e.functions.contains_key(&work) && e.rotation(work).is_none())
    }) {
        return Err("engine function");
    }
    if !m.loans.parameters[id].is_empty() {
        return Err("parameters checked for aliases at run time");
    }
    // A temporary can also be a borrow.
    if (f.temps.clone()).any(|t| m.references[t] == Storage::Value && owned(m.temps[t]))
        || f.locals.iter().any(|l| {
            m.storage[l.index()] == Storage::Value && owned(m.local_types[l.index()])
        })
    {
        return Err("text made by the body");
    }
    if m.engine.is_some_and(|e| e.rotation(work).is_some()) {
        return Ok(Effects::default());
    }
    let system = cache.system;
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
            || h.scans[s].changed_pairs
            || h.scans[s].tracked()
            || h.scans[s].reaction.is_some()
            || h.scans[s].guard.is_some()
            || m.world_use.scans[s].virtual_sources
        {
            return Err("scan requires change tracking, loans or special traversal");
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
            } if !checked(m, Site::Flow(b.origin), Some(alias))
                && !h.point_version_locals.contains(&alias.0)
                // Only a lookup that writes marks the component it finds.
                && matches!(m.local_types[alias.index()], Type::Record(c) if
                        !m.projections.contains_key(&c.index())) => {}
            // An optional component of the visited row belongs to that row.
            Exit::Present {
                input: Presence::Scan { scan, .. },
                alias,
                ..
            } if !checked(m, Site::Flow(b.origin), Some(alias))
                && !h.scans[scan].tracked() => {}
            // Structural changes, which move rows, never run beside a system.
            Exit::Present {
                input: Presence::OptionalLocal { .. } | Presence::Pair { .. },
                ..
            }
            | Exit::StaticPresence { .. }
                if system => {}
            Exit::Present { .. } => return Err("unsupported entity lookup"),
            Exit::StaticPresence { .. } => {
                return Err("tracked point access");
            }
            _ => {}
        }
        analyze_steps(m, cache, id, b.code.clone(), &mut effects)?;
    }
    // A transform write to a reference parameter cannot be deferred by
    // this function's caller. Keep the existing path for those helpers.
    let flags = m.engine_changes.get(id).copied().unwrap_or(0);
    let allowed =
        Engine::LOCAL | Engine::VISIBLE_DIRTY | Engine::SURFACES_DIRTY | Engine::PAINT | 2 | 4 | 8;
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
                let stored = matches!(m.steps[i].op, Op::Store(..));
                effects
                    .access(m, id, place, stored, stored, cache.system)
                    .ok_or("unproved store or alias")?;
            }
            Op::Borrow(out, place, site) => {
                if checked(m, Site::Value(site), None) {
                    return Err("runtime loan check");
                }
                effects
                    .access(
                        m,
                        id,
                        place,
                        m.references[out.0] == Storage::Exclusive,
                        false,
                        cache.system,
                    )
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
                if !nested.pushes.is_empty() {
                    return Err("callee pushes to a shared buffer");
                }
                if nested.render_changes {
                    return Err("callee writes render state");
                }
                effects.merge(nested);
            }
            Op::Buffer { base, op, .. }
                if let Address::Global(id) = m.places[base.0].address =>
            {
                if !op.writes() {
                    effects.header(id.index(), false);
                } else if h.writes.contains_key(&base.0)
                    || h.persist_writes.contains_key(&base.0)
                    || m.buffers.versioned.contains(&id.index())
                    || m.buffers.columns.contains_key(&id)
                {
                    return Err("observed buffer changes its length");
                } else if cache.system {
                    // The whole buffer, which may move.
                    effects.header(id.index(), true);
                    effects.accesses.insert(Access {
                        resource: id.index(),
                        domain: Domain::Global,
                        start: 0,
                        end: HEADER,
                        write: true,
                    });
                } else if op == BufferOp::Push {
                    effects.pushes.insert(id.index());
                } else {
                    return Err("rows change the length of a shared buffer");
                }
            }
            // A buffer of a row or of a local: its header covers its elements.
            Op::Buffer { base, op, .. } if !matches!(m.places[base.0].address, Address::Global(_)) => {
                effects
                    .access(m, id, base, op.writes(), false, cache.system)
                    .ok_or("unproved buffer operation")?;
            }
            Op::BufferSubscript(base, _)
                if !matches!(m.places[base.0].address, Address::Global(_)) =>
            {
                effects
                    .access(m, id, base, false, false, cache.system)
                    .ok_or("unproved buffer read")?;
            }
            // A failed check ends the program. Concurrent work may report a
            // different failure than the serial order would have reached first.
            Op::BufferSubscript(base, _)
                if matches!(m.places[base.0].address, Address::Global(_)) => {}
            // Only a publication changes the members of a query and their rows.
            Op::QueryIndex(..) | Op::QueryRows { .. } => {}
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
            | Op::Current(..)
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
