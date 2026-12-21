mod sequence;
use sequence::{Event, Sequence};

use super::{ecs, low::*, world};
mod storage;
use crate::ir::{Builtin, Constant, Flow, LocalId, Operation, Site, Type};
use crate::syntax::ast::{Binary, DeclId, Unary};
use std::ops::Range;

type Result<T = ()> = std::result::Result<T, String>;

#[derive(Clone, Copy)]
pub(super) struct Verified<'a>(&'a Module<'a>, &'a crate::ir::Hir);

impl<'a> Verified<'a> {
    pub fn module(self) -> &'a Module<'a> {
        self.0
    }

    pub fn hir(self) -> &'a crate::ir::Hir {
        self.1
    }
}

pub(super) fn verify<'a>(ecs: &ecs::Module<'a>, module: &'a Module<'a>) -> Result<Verified<'a>> {
    let hir = ecs.hir;
    require(
        module.views.len() == module.temps.len() && module.references.len() == module.temps.len(),
        "temporary metadata sizes",
    )?;
    storage::verify(ecs, module)?;
    require(
        super::lower::change_modes(ecs, module) == module.changes,
        "change column routes",
    )?;
    verify_schedule(ecs, module)?;
    storage::commands(ecs, module)?;
    require(
        super::relations::plan(ecs, module) == module.relations,
        "relation plan",
    )?;

    for id in ecs.schedule.work().chain(ecs.schedule.hooks()) {
        if !ecs.engine_work_enabled(id) {
            continue;
        }
        if let Some(crate::ir::Trigger::Event(event, _)) = hir.declarations[id.index()].trigger
            && !module.host.events.contains_key(&event.index())
        {
            continue;
        }
        require(
            get(&module.functions, id.index())?.is_some(),
            "missing scheduled function",
        )?;
    }
    for (index, place) in module.places.iter().enumerate() {
        let source = get(&hir.values, place.origin.index())?;
        let (ty, aligned) = match place.address {
            Address::Local(id) => {
                require(
                    matches!(source.operation, Operation::Local(local) if local == id),
                    "local address origin",
                )?;
                (*get(&module.local_types, id.index())?, true)
            }
            Address::Global(id) => {
                require(
                    matches!(source.operation, Operation::Global(global) if global == id),
                    "global address origin",
                )?;
                (global(module, id)?.ty, true)
            }
            Address::Field(base, field) => {
                require(base.0 < index, "cyclic field address")?;
                let base = module.places[base.0];
                require(
                    matches!(source.operation, Operation::Field(receiver, member)
                    if receiver == base.origin && member == field),
                    "field address origin",
                )?;
                let ty = field_type(module, base.ty, field)?;
                let align = module.layouts.get(ty).align;
                let offset = *get(&module.layouts.offsets, field.index())?;
                require(
                    offset
                        .checked_add(module.layouts.get(ty).size)
                        .is_some_and(|end| end <= module.layouts.get(base.ty).size),
                    "field outside record",
                )?;
                (ty, base.align >= align && offset % align == 0)
            }
            Address::Index(base, temp) => {
                require(base.0 < index, "cyclic index address")?;
                let base = module.places[base.0];
                require(
                    matches!(source.operation, Operation::Index { base: receiver, .. } if receiver == base.origin),
                    "index address origin",
                )?;
                let key = *get(&module.temps, temp.0)?;
                match base.ty {
                    Type::Simd { .. } => {
                        require(matches!(key, Type::Int { .. }), "SIMD lane index type")?;
                        (Type::Float { bits: 32 }, base.align >= 4)
                    }
                    Type::Array(id) | Type::Buffer(id) => {
                        let array = *get(&module.layouts.arrays, id.index())?;
                        require(
                            match array.index {
                                _ if matches!(base.ty, Type::Buffer(_)) => key == crate::ir::U32,
                                Some(owner) => key == Type::Enum(owner),
                                None => matches!(key, Type::Int { .. }),
                            },
                            "index type",
                        )?;
                        (
                            array.element,
                            matches!(base.ty, Type::Buffer(_))
                                || base.align >= module.layouts.get(array.element).align,
                        )
                    }
                    _ => return Err("index receiver type".into()),
                }
            }
        };
        require(
            place.ty == source.ty
                && place.ty == ty
                && aligned
                && place.align == module.layouts.get(ty).align,
            "place type or alignment",
        )?;
    }
    let spans = crate::ir::scope_intervals(&hir.locals);
    let mut bindings = vec![None; hir.locals.len()];
    for node in &hir.flows {
        if let Flow::Bind(local, value, _) = node.kind {
            bindings[local.index()] = Some(value);
        }
    }
    let noops = if module
        .steps
        .iter()
        .any(|step| matches!(step.op, Op::NoopCommand { .. }))
    {
        let sites: Vec<_> = ecs.command_sites().collect();
        super::commands::noops(hir, &sites, &bindings)
    } else {
        Default::default()
    };
    let mut verifier = Verifier {
        bindings,
        noops,
        ecs,
        module,
        scopes: &spans,
        temp_state: vec![TempState::Unused; module.temps.len()],
        block_scopes: vec![None; module.blocks.len()],
        step_used: vec![false; module.steps.len()],
        region: 0,
        live: 0,
        live_views: 0,
        scope: None,
        sequence: Sequence::default(),
        temps: 0..0,
    };
    for (index, func) in module.functions.iter().enumerate() {
        if let Some(func) = func {
            require(
                func.inline == hir.declarations[index].inline_function,
                "inline policy",
            )?;
            verifier
                .function(DeclId::from_index(index), func)
                .map_err(|error| format!("declaration {index}: {error}"))?;
        }
    }
    for (&index, projection) in &module.projections {
        let decl = get(&hir.declarations, index)?;
        require(
            world::projection(hir, DeclId::from_index(index))
                && projection.fields.len() == decl.fields.len(),
            "projection declaration",
        )?;
        let scope = decl
            .row_locals
            .clone()
            .next_back()
            .map(|row| hir.local_lists[row as usize]);
        for ((field, expr), expected) in projection.fields.iter().zip(decl.fields.clone()) {
            let info = get(&hir.fields, expected as usize)?;
            require(
                field.index() == expected as usize && info.projection_value == Some(expr.origin),
                "projection field expression",
            )?;
            verifier.expression(expr, scope, info.ty)?;
        }
    }
    require(
        verifier.step_used.iter().all(|&used| used),
        "unverified instructions",
    )?;
    require(
        super::loans::Plan::bind(hir, module) == module.loans,
        "loan comparison plan",
    )?;
    require(
        super::lower::buffers::plan(hir, module) == module.buffers,
        "buffer layout and bounds proofs",
    )?;
    storage::plans(hir, module)?;
    require(
        super::publication::Plan::bind(ecs, module) == module.host,
        "publication plan",
    )?;
    require(
        super::commands::Mutations::bind(ecs, module, &verifier.bindings) == module.mutations,
        "mutation routes or publication source proof",
    )?;
    require(
        super::execution::Plan::bind(module) == module.execution,
        "execution routes, scan fusion or state dispatch",
    )?;
    Ok(Verified(module, hir))
}

fn verify_schedule(ecs: &ecs::Module<'_>, module: &Module<'_>) -> Result {
    use ecs::{Consumer, PublicationId};
    let schedule = &module.schedule;
    let facts = &ecs.hir.analysis;
    require(
        std::rc::Rc::ptr_eq(&ecs.schedule.points, &schedule.points)
            && std::rc::Rc::ptr_eq(&ecs.schedule.routes, &schedule.routes)
            && std::ptr::eq(facts, schedule.facts),
        "execution schedule differs from verified schedule",
    )?;
    for (rank, (slot, producer)) in schedule.scheduled_work().enumerate() {
        let point = get(&schedule.points, rank)?;
        require(
            point.producer == ecs::WorkId(producer) && point.slot == Some(slot),
            "scheduled work escaped its slot",
        )?;
    }
    let mut next = 0;
    for (rank, point) in schedule.points.iter().enumerate() {
        let id = point.producer.0;
        let body = &facts.bodies[id.index()];
        if module
            .host
            .stages
            .get(rank)
            .is_some_and(|stage| stage.structure)
        {
            // The host drains only after the invocation returns. The block
            // verifier checks that every return closes its locals and temporaries.
            let function = get(&module.functions, id.index())?
                .as_ref()
                .ok_or("missing structural publication owner")?;
            require(
                function.parameters.is_empty() && function.result == Type::Unit,
                "structural publication with live invocation arguments or result",
            )?;
        }
        require(
            point.rank == rank
                && schedule.publication(point.producer) == Some(PublicationId(rank))
                && point.slot == facts.work_slots[id.index()]
                && Some(point.kind) == body.boundary
                && point.routes.start == next,
            "publication owner, slot or rank",
        )?;
        let routes = schedule
            .routes
            .get(point.routes.clone())
            .ok_or("effect route range")?;
        let mut effects = body.effects.clone();
        let mut effect = None;
        for route in routes {
            if effect != Some(route.effect) {
                require(
                    effects.any(|index| facts.effect_lists[index as usize] == route.effect),
                    "publication route belongs to a different producer",
                )?;
                effect = Some(route.effect);
            }
            if let Consumer::Work(target) = route.consumer {
                get(&schedule.points, target.0)?;
            }
        }
        next = point.routes.end;
    }
    require(next == schedule.routes.len(), "unowned effect routes")
}

#[derive(Clone, Copy)]
enum TempState {
    Unused,
    Live(usize),
    Consumed,
}

struct Verifier<'a, 'h> {
    ecs: &'a ecs::Module<'h>,
    module: &'a Module<'h>,
    scopes: &'a [Range<u32>],
    bindings: Vec<Option<crate::ir::ValueId>>,
    noops: std::collections::HashSet<Site>,
    temp_state: Vec<TempState>,
    block_scopes: Vec<Option<Option<LocalId>>>,
    step_used: Vec<bool>,
    region: usize,
    live: usize,
    live_views: usize,
    scope: Option<LocalId>,
    sequence: Sequence,
    temps: Range<usize>,
}

impl<'a> Verifier<'a, '_> {
    fn expression(&mut self, expr: &Expression, scope: Option<LocalId>, expected: Type) -> Result {
        self.temps = expr.temps.clone();
        self.scope = scope;
        self.region = self.module.blocks.len();
        self.live = 0;
        self.live_views = 0;
        self.sequence.prepare_expression(self.ecs.hir, expr.origin);
        self.steps(expr.code.clone(), true, &mut std::iter::empty())?;
        require(
            self.take(expr.result)? == expected,
            "scheduled expression type",
        )?;
        require(
            self.live == 0 && self.scope == scope,
            "scheduled expression cleanup",
        )?;
        self.sequence.finish()
    }

    fn function(&mut self, owner: DeclId, function: &Function) -> Result {
        let hir = self.ecs.hir;
        let decl = get(&hir.declarations, owner.index())?;
        require(
            function.parameters == decl.parameters
                && function.result == decl.result.unwrap_or(Type::Unit),
            "function signature",
        )?;
        require(
            function.blocks.start == function.entry.0,
            "entry does not start function",
        )?;
        let derived = matches!(
            hir.declaration_info[owner.index()].kind,
            crate::ir::DeclarationKind::Derive
        );
        let expected = if derived { decl.value } else { decl.condition };
        require(
            function.expression.as_ref().map(|expr| expr.origin) == expected,
            "scheduled expression origin",
        )?;
        let event_local = match decl.trigger {
            Some(crate::ir::Trigger::Event(_, local)) => Some(local),
            _ => None,
        };
        if let Some(root) = decl.root {
            let entry = get(&self.module.blocks, function.entry.0)?;
            require(entry.origin == root, "entry origin")?;
            let parameter =
                event_local.or_else(|| function.parameters.clone().next_back().map(LocalId));
            self.edge(function, function.entry, parameter)?;
        } else {
            require(
                derived && function.blocks.is_empty(),
                "missing function body",
            )?;
        }

        let mut locals = function.locals.iter().copied();
        for parameter in function.parameters.clone() {
            require(locals.next() == Some(LocalId(parameter)), "parameter order")?;
        }
        if let Some(local) = event_local {
            require(locals.next() == Some(local), "event binding order")?;
        }
        let mut body_temps = function.temps.clone();
        if let Some(expr) = &function.expression {
            require(
                expr.temps.start == body_temps.start
                    && expr.temps.start < expr.temps.end
                    && expr.temps.end <= body_temps.end,
                "scheduled expression temporary range",
            )?;
            body_temps.start = expr.temps.end;
            require(
                function.parameters.is_empty(),
                "scheduled expression parameters",
            )?;
            let scope = decl
                .row_locals
                .clone()
                .next_back()
                .map(|row| hir.local_lists[row as usize]);
            self.expression(
                expr,
                scope,
                if derived { function.result } else { Type::Bool },
            )?;
        }
        self.temps = body_temps;
        for index in function.blocks.clone() {
            let block = get(&self.module.blocks, index)?;
            require(block.owner == owner, "block belongs to another function")?;
            self.scope = self.block_scopes[index].ok_or("unreachable or out-of-order block")?;
            if self.module.world.dynamic {
                let loans = &hir.analysis.live_loans;
                let start = loans.partition_point(|loan| loan.flow.index() < block.origin.index());
                for loan in loans[start..]
                    .iter()
                    .take_while(|loan| loan.flow == block.origin)
                {
                    self.local_scope(loan.alias)?;
                }
            }
            self.region = index;
            self.live = 0;
            for step in get(hir.flows.as_slice(), block.origin.index())?
                .kind
                .successors()
                .into_iter()
                .flatten()
            {
                get(&hir.flows, step.index())?;
            }
            self.sequence.prepare(hir, block.origin);
            self.steps(block.code.clone(), true, &mut locals)?;
            let outer = self.scope;
            let mut expected_edges = hir.reachable_successors(block.origin);
            let (edges, inner) = match block.exit {
                Exit::Jump(target) => ([Some(target), None], outer),
                Exit::Branch(condition, yes, no) => {
                    require(self.take(condition)? == Type::Bool, "branch condition type")?;
                    ([Some(yes), Some(no)], outer)
                }
                Exit::StaticPresence {
                    entity,
                    location,
                    origin,
                    alias,
                    next,
                } => {
                    let Flow::Present {
                        value,
                        alias: expected,
                        ..
                    } = hir.flows[block.origin.index()].kind
                    else {
                        return Err("static presence flow origin".into());
                    };
                    require(
                        origin == value && alias == expected,
                        "static presence binding origin",
                    )?;
                    let value = get(&hir.values, origin.index())?;
                    let Operation::Access(input, crate::ir::Key::Component(component)) =
                        value.operation
                    else {
                        return Err("static presence input".into());
                    };
                    require(
                        world::entity_source(hir, &self.bindings, input)
                            == world::EntitySource::Static(entity),
                        "unproved static entity",
                    )?;
                    let at = self.module.world.location(entity);
                    let found = self.module.world.tables[at.table]
                        .column(component)
                        .is_some();
                    require(
                        location == found.then_some(at) && !self.module.commands.erases(at.table),
                        "static presence or location",
                    )?;
                    self.sequence.see(Event::Presence(origin))?;
                    if found {
                        self.bind_scope(alias, value.ty, &mut locals)?;
                    }
                    expected_edges = [expected_edges[usize::from(!found)], None];
                    ([Some(next), None], self.scope)
                }
                Exit::Present {
                    input,
                    origin,
                    alias,
                    yes,
                    no,
                } => {
                    let Flow::Present {
                        value,
                        alias: expected,
                        ..
                    } = hir.flows[block.origin.index()].kind
                    else {
                        return Err("presence flow origin".into());
                    };
                    require(
                        origin == value && alias == expected,
                        "presence binding origin",
                    )?;
                    let value = get(&hir.values, origin.index())?;
                    require(
                        matches!(value.place, crate::ir::Place::Optional { .. }),
                        "presence input type",
                    )?;
                    match (input, value.operation.clone()) {
                        (Presence::Scan { scan, source }, Operation::Local(expected)) => {
                            require(source == expected, "wrong optional local")?;
                            self.scan_scope(function, scan, source)?;
                        }
                        (
                            Presence::Scan { scan, source },
                            Operation::Access(input, crate::ir::Key::Component(_)),
                        ) => {
                            require(
                                world::entity_source(hir, &self.bindings, input)
                                    == world::EntitySource::Row(source),
                                "unproved row entity",
                            )?;
                            self.scan_scope(function, scan, source)?;
                        }
                        (
                            Presence::Dynamic(entity),
                            Operation::Access(_, crate::ir::Key::Component(_)),
                        ) => {
                            require(self.take(entity)? == Type::Entity, "presence entity type")?;
                        }
                        (
                            Presence::Pair {
                                relation,
                                source,
                                target,
                            },
                            Operation::Access(
                                _,
                                crate::ir::Key::Pair {
                                    relation: expected, ..
                                },
                            ),
                        ) => {
                            require(relation == expected, "pair relation identity")?;
                            require(
                                self.take(source)? == Type::Entity
                                    && self.take(target)? == Type::Entity,
                                "pair endpoint types",
                            )?;
                        }
                        (Presence::OptionalLocal { scan, source }, Operation::Local(expected)) => {
                            require(source == expected, "wrong optional pair binding")?;
                            self.scan_scope(function, scan, source)?;
                            let plan = self.scan(function, scan)?;
                            require(
                                plan.bindings.iter().any(|&(local, binding)| {
                                    local == source
                                        && match binding {
                                            world::Binding::PairData { .. }
                                            | world::Binding::PairTarget(_) => true,
                                            world::Binding::Column(component) => {
                                                world::projection(hir, component)
                                            }
                                            world::Binding::Source => false,
                                        }
                                }),
                                "optional pair binding origin",
                            )?;
                        }
                        _ => return Err("presence route differs from HIR".into()),
                    }
                    self.sequence.see(Event::Presence(origin))?;
                    self.bind_scope(alias, value.ty, &mut locals)?;
                    ([Some(yes), Some(no)], self.scope)
                }
                Exit::ScanStart { scan, next } => {
                    let plan = self.scan(function, scan)?;
                    require(
                        matches!(hir.flows[block.origin.index()].kind, Flow::QueryStart { query, next }
                        if plan.query == query && plan.next == next),
                        "scan start origin",
                    )?;
                    require(
                        matches!(get(&self.module.blocks, next.0)?.exit, Exit::ScanNext { scan: target, .. }
                        | Exit::EmptyScan { scan: target, .. } if scan == target),
                        "scan starts a different iterator",
                    )?;
                    ([Some(next), None], outer)
                }
                Exit::EmptyScan { scan, end } => {
                    let plan = self.scan(function, scan)?;
                    require(
                        plan.next == block.origin
                            && plan.tables.is_empty()
                            && !self.module.commands.creates_tables(),
                        "unproved empty scan",
                    )?;
                    expected_edges = [expected_edges[1], None];
                    ([Some(end), None], outer)
                }
                Exit::ScanNext { scan, row, end } => {
                    let plan = self.scan(function, scan)?;
                    require(
                        plan.next == block.origin
                            && (!plan.tables.is_empty() || self.module.commands.creates_tables()),
                        "scan iterator origin",
                    )?;
                    for &(local, _) in &plan.bindings {
                        self.bind_scope(local, hir.locals[local.index()].ty, &mut locals)?;
                    }
                    ([Some(row), Some(end)], self.scope)
                }
                Exit::ParallelFor {
                    loop_id,
                    start,
                    end,
                    body,
                    next,
                } => {
                    let ploop = get(&self.module.parallel_loops, loop_id)?;
                    require(
                        self.take(start)? == crate::ir::U32
                            && self.take(end)? == crate::ir::U32
                            && matches!(
                                hir.flows[block.origin.index()].kind,
                                Flow::ParallelFor { index, partition, .. } if index == ploop.index && partition.and_then(|args| hir.partition_shape(args)) == ploop.partition
                            ),
                        "parallel for origin",
                    )?;
                    self.bind_scope(ploop.index, crate::ir::U32, &mut locals)?;
                    ([Some(body), Some(next)], self.scope)
                }
                Exit::ParallelEnd => {
                    require(
                        matches!(hir.flows[block.origin.index()].kind, Flow::ParallelEnd),
                        "parallel end origin",
                    )?;
                    ([None, None], self.scope)
                }
                Exit::Return(result) => {
                    let ty = result
                        .map(|temp| self.take(temp))
                        .transpose()?
                        .unwrap_or(Type::Unit);
                    require(
                        ty == function.result && self.scope.is_none(),
                        "return type or missing cleanup",
                    )?;
                    ([None, None], self.scope)
                }
            };
            self.sequence.finish()?;
            for ((edge, expected), scope) in
                edges.into_iter().zip(expected_edges).zip([inner, outer])
            {
                match (edge, expected) {
                    (Some(edge), Some(expected)) => {
                        self.edge(function, edge, scope)?;
                        require(
                            self.module.blocks[edge.0].origin == expected,
                            "incorrect control-flow target",
                        )?;
                    }
                    (None, None) => {}
                    _ => return Err("control-flow shape".into()),
                }
            }
            require(self.live == 0, "temporary escapes a block")?;
        }
        require(locals.next().is_none(), "unused local declaration")?;
        Ok(())
    }

    fn scan(&self, function: &Function, scan: usize) -> Result<&'a Scan> {
        require(function.scans.contains(&scan), "scan outside function")?;
        get(&self.module.scans, scan)
    }

    fn scan_scope(&self, function: &Function, scan: usize, local: LocalId) -> Result {
        self.local_scope(local)?;
        require(
            self.scan(function, scan)?
                .bindings
                .iter()
                .any(|&(bound, _)| bound == local),
            "operand bound by a different scan",
        )
    }

    fn bind_scope(
        &mut self,
        local: LocalId,
        ty: Type,
        locals: &mut impl Iterator<Item = LocalId>,
    ) -> Result {
        let info = get(&self.ecs.hir.locals, local.index())?;
        require(
            locals.next() == Some(local) && self.scope == info.previous && ty == info.ty,
            "local binding scope or type",
        )?;
        self.scope = Some(local);
        Ok(())
    }

    fn edge(&mut self, function: &Function, target: BlockId, scope: Option<LocalId>) -> Result {
        require(
            function.blocks.contains(&target.0),
            "target outside function",
        )?;
        let slot = self
            .block_scopes
            .get_mut(target.0)
            .ok_or("invalid target")?;
        let expected = slot.get_or_insert(scope);
        require(*expected == scope, "inconsistent scope on edge")
    }

    fn steps(
        &mut self,
        range: Range<usize>,
        top: bool,
        locals: &mut impl Iterator<Item = LocalId>,
    ) -> Result {
        // Inner ranges are stored before their parent. This also rules out recursive regions.
        for index in range {
            let step = get(&self.module.steps, index)?;
            let used = &mut self.step_used[index];
            require(
                !std::mem::replace(used, true),
                "overlapping instruction ranges",
            )?;
            match &step.op {
                Op::State(out, machine, variant, id) => {
                    let value = get(&self.ecs.hir.values, id.index())?;
                    require(
                        self.define(*out)? == Type::Bool
                            && value.span == step.span
                            && matches!(value.operation, Operation::Variant { state, index } if (state, index) == (*machine, *variant)),
                        "state predicate origin",
                    )?;
                    self.sequence.see(Event::HostValue(*id))?;
                }
                Op::Time(out, elapsed, since, id) => {
                    let value = get(&self.ecs.hir.values, id.index())?;
                    require(
                        self.define(*out)? == Type::Duration
                            && value.span == step.span
                            && matches!(value.operation, Operation::Time { elapsed: e, since: s } if e == *elapsed && s == *since),
                        "time origin",
                    )?;
                    self.sequence.see(Event::HostValue(*id))?;
                }
                Op::Observe(out, id) => {
                    let value = get(&self.ecs.hir.values, id.index())?;
                    require(
                        self.define(*out)? == Type::Bool
                            && value.span == step.span
                            && matches!(value.operation, Operation::Changed(_)),
                        "reaction predicate origin",
                    )?;
                    self.sequence.see(Event::HostValue(*id))?;
                }
                Op::Derived(out, decl, id) => {
                    let value = get(&self.ecs.hir.values, id.index())?;
                    require(
                        self.define(*out)? == value.ty
                            && value.span == step.span
                            && matches!(value.operation, Operation::Global(global) if global == *decl)
                            && self
                                .module
                                .functions
                                .get(decl.index())
                                .and_then(Option::as_ref)
                                .is_some_and(|f| f.result == value.ty && f.blocks.is_empty()),
                        "derived load origin",
                    )?;
                    self.sequence.see(Event::HostValue(*id))?;
                }
                Op::NoopCommand { site, out, target } => {
                    self.sequence.see(Event::Command(*site))?;
                    require(
                        self.noops.contains(site)
                            && !self.module.commands.sites.contains_key(site)
                            && step.span == super::loans::span(self.ecs.hir, *site)
                            && self.take(*target)? == Type::Entity
                            && self.define(*out)? == Type::Unit,
                        "unproved no-op command",
                    )?;
                }
                Op::Command {
                    site,
                    command,
                    out,
                    target,
                    payload,
                } => {
                    self.sequence.see(Event::Command(*site))?;
                    require(
                        self.module.commands.sites.get(site) == Some(command)
                            && step.span == super::loans::span(self.ecs.hir, *site),
                        "command origin",
                    )?;
                    let plan = get(&self.module.commands.commands, command.0)?;
                    use super::commands::Action;
                    let spawn = matches!(plan.action, Action::Spawn { .. });
                    require(spawn == target.is_none(), "command receiver presence")?;
                    if let Some(target) = target {
                        require(self.take(*target)? == Type::Entity, "command receiver type")?;
                    }
                    match out {
                        Some(temp) => {
                            require(
                                !matches!(plan.action, Action::Despawn { .. })
                                    && self.define(*temp)?
                                        == if spawn { Type::Entity } else { Type::Unit },
                                "command result type",
                            )?;
                        }
                        None => require(
                            matches!(plan.action, Action::Despawn { .. }),
                            "missing command result",
                        )?,
                    }
                    let args = self
                        .module
                        .payloads
                        .get(payload.clone())
                        .ok_or("payload references")?;
                    require(args.len() == plan.fields.len(), "payload field count")?;
                    let mut fields = Vec::with_capacity(args.len());
                    for &(key, temp) in args {
                        require(self.take(temp)? == key.ty(), "typed payload transfer")?;
                        fields.push(key);
                    }
                    fields.sort_unstable();
                    require(
                        fields
                            .into_iter()
                            .eq(plan.fields.iter().map(|field| field.key)),
                        "payload fields differ from command plan",
                    )?;
                }
                Op::Emit(event, args) => {
                    let record = get(&self.module.records, event.index())?;
                    let args = self.module.args.get(args.clone()).ok_or("event operands")?;
                    require(top && args.len() == record.len(), "event operand count")?;
                    for (&temp, field) in args.iter().zip(record.clone()) {
                        require(
                            self.take(temp)? == self.module.field_types[field as usize],
                            "event field type",
                        )?;
                    }
                    self.sequence.see(Event::Emit(*event, step.span))?;
                }
                Op::Stop => self.sequence.see(Event::Stop(step.span))?,
                Op::Transition(machine, variant) => self
                    .sequence
                    .see(Event::Transition(*machine, *variant, step.span))?,
                Op::Literal(out, constant) => {
                    let ty = self.define(*out)?;
                    require(constant_matches(constant, ty), "literal type")?;
                }
                Op::Prepared(out, id) => {
                    let ty = self.define(*out)?;
                    require(
                        constant_matches(get(self.module.constants, id.index())?, ty),
                        "prepared type",
                    )?;
                }
                Op::Read { out, place, old } => {
                    if *old {
                        self.sequence
                            .see(Event::ReadOld(get(&self.module.places, place.0)?.origin))?;
                    }
                    let ty = self.place(*place, false)?;
                    let view = *get(&self.module.views, out.0)?;
                    require(
                        !view || (self.module.stable(*place) && super::lower::viewable(ty)),
                        "invalid borrowed load",
                    )?;
                    require(
                        *get(&self.module.references, out.0)? == Storage::Value
                            && self.define_read(*out, view)? == ty,
                        "load type",
                    )?;
                }
                Op::Borrow(out, place, site) => {
                    self.sequence.see(Event::Borrow(*site))?;
                    let value = get(&self.ecs.hir.values, site.index())?;
                    let Operation::Unary(op @ (Unary::Borrow | Unary::BorrowMut), input) =
                        value.operation
                    else {
                        return Err("borrow origin".into());
                    };
                    let write = op == Unary::BorrowMut;
                    let mode = if write {
                        Storage::Exclusive
                    } else {
                        Storage::Shared
                    };
                    require(
                        get(&self.module.places, place.0)?.origin == input,
                        "borrow target origin",
                    )?;
                    let ty = self.place(*place, write)?;
                    require(
                        *get(&self.module.references, out.0)? == mode
                            && self.define_read(*out, false)? == ty
                            && ty == value.ty,
                        "borrow type or mode",
                    )?;
                }
                Op::TakeField(out, from, field) => {
                    let ty = field_type(self.module, self.take(*from)?, *field)?;
                    require(self.define(*out)? == ty, "field move type")?;
                }
                Op::QueryRows {
                    out,
                    query,
                    index,
                    site,
                } => {
                    self.sequence.see(Event::QueryRows(*site))?;
                    let value = get(&self.ecs.hir.values, site.index())?;
                    require(
                        matches!(value.operation, Operation::QueryRows { query: expected, index: arg }
                        if expected == *query && arg.is_some() == index.is_some()),
                        "query operation differs from HIR",
                    )?;
                    if let Some(index) = index {
                        require(self.take(*index)? == crate::ir::U32, "query index type")?;
                    }
                    require(self.define(*out)? == value.ty, "query result type")?;
                }
                Op::Subscript(index, _) => {
                    let ty = self.take(*index)?;
                    require(matches!(ty, Type::Int { .. } | Type::Enum(_)), "index type")?;
                }
                Op::QueryIndex(out, query, entity, site) => {
                    self.sequence.see(Event::QueryIndex(*site))?;
                    require(
                        self.module.dense_queries.contains_key(query)
                            && self.take(*entity)? == Type::Entity
                            && self.define(*out)? == crate::ir::U32,
                        "query index types",
                    )?;
                }
                Op::BufferSubscript(base, index) => {
                    let place = get(&self.module.places, base.0)?;
                    require(
                        matches!(place.address, Address::Global(_))
                            && matches!(place.ty, Type::Buffer(_)),
                        "buffer index receiver",
                    )?;
                    require(self.take(*index)? == crate::ir::U32, "buffer index type")?;
                }
                Op::ParallelClaim {
                    global: id,
                    index,
                    iter,
                    ..
                } => {
                    let entry = global(self.module, *id)?;
                    require(
                        entry.mutable
                            && matches!(entry.ty, Type::Buffer(_))
                            && self.module.ty(*index) == crate::ir::U32
                            && self.module.local_types[iter.index()] == crate::ir::U32,
                        "parallel claim types",
                    )?;
                }
                Op::Buffer {
                    out,
                    base,
                    op,
                    argument,
                    site,
                } => {
                    use crate::ir::{BufferOp, U32};
                    self.sequence.see(Event::Buffer(*site))?;
                    if *op == BufferOp::CheckedEnd {
                        self.sequence
                            .see(Event::Check(crate::ir::Site::Value(*site), step.span))?;
                    }
                    let value = get(&self.ecs.hir.values, site.index())?;
                    let place = get(&self.module.places, base.0)?;
                    let (Type::Buffer(id), Address::Global(global)) = (place.ty, place.address)
                    else {
                        return Err("buffer receiver type".into());
                    };
                    let shape = get(&self.module.layouts.arrays, id.index())?;
                    let layout = self.module.layouts.get(shape.element);
                    require(
                        layout.size > 0
                            && layout.align <= 32
                            && !layout.owned
                            && self.module.globals[global.index()]
                                .as_ref()
                                .is_some_and(|global| global.mutable),
                        "buffer element layout or ownership",
                    )?;
                    let expected = match op {
                        BufferOp::Push => Some(shape.element),
                        BufferOp::CheckedEnd | BufferOp::Reserve | BufferOp::Truncate => Some(U32),
                        _ => None,
                    };
                    let actual = argument.map(|arg| self.take(arg)).transpose()?;
                    require(
                        actual == expected
                            && self.define(*out)? == value.ty
                            && matches!(value.operation, Operation::Buffer { base, op: expected, .. }
                            if base == place.origin && expected == *op),
                        "buffer operation differs from HIR",
                    )?;
                }
                Op::TakeIndex(out, from, index) => {
                    match self.take(*from)? {
                        Type::Array(id) => {
                            let array = *get(&self.module.layouts.arrays, id.index())?;
                            require(
                                array.index.map_or(
                                    matches!(self.module.ty(*index), Type::Int { .. }),
                                    |owner| self.module.ty(*index) == Type::Enum(owner),
                                ) && self.define(*out)? == array.element,
                                "element move type",
                            )?;
                        }
                        Type::Simd { .. } => {
                            require(
                                matches!(self.module.ty(*index), Type::Int { .. })
                                    && self.define(*out)? == Type::Float { bits: 32 },
                                "SIMD lane move type",
                            )?;
                        }
                        _ => return Err("indexed value type".into()),
                    }
                }
                Op::Array(out, range) => {
                    let Type::Array(id) = self.define(*out)? else {
                        return Err("array result type".into());
                    };
                    let array = *get(&self.module.layouts.arrays, id.index())?;
                    let items = self
                        .module
                        .args
                        .get(range.clone())
                        .ok_or("array operands")?;
                    require(items.len() == array.length as usize, "array length")?;
                    for &item in items {
                        require(self.take(item)? == array.element, "array item type")?;
                    }
                }
                Op::Simd(out, range) => {
                    let Type::Simd { lanes } = self.define(*out)? else {
                        return Err("SIMD result type".into());
                    };
                    let items = self
                        .module
                        .args
                        .get(range.clone())
                        .ok_or("SIMD operands")?;
                    require(
                        items.len() == 1 || items.len() == usize::from(lanes),
                        "SIMD operand count",
                    )?;
                    for &item in items {
                        require(
                            self.take(item)? == Type::Float { bits: 32 },
                            "SIMD lane type",
                        )?;
                    }
                }
                Op::Repeat(out, item) => {
                    let Type::Array(id) = self.define(*out)? else {
                        return Err("array result type".into());
                    };
                    let element = get(&self.module.layouts.arrays, id.index())?.element;
                    require(self.take(*item)? == element, "array item type")?;
                }
                Op::Compute {
                    out,
                    scalar,
                    guard,
                    site,
                } => {
                    let ty = *get(&self.module.temps, out.0)?;
                    self.scalar(*scalar, ty, *guard, *site)?;
                    self.define(*out)?;
                    if *guard != Guard::None {
                        self.sequence.see(Event::Check(*site, step.span))?;
                    }
                }
                Op::ShortCircuit {
                    site,
                    out,
                    left,
                    right,
                    result,
                    on,
                    otherwise,
                } => {
                    require(self.take(*left)? == Type::Bool, "short-circuit input type")?;
                    let ty = self.module.ty(*out);
                    let branches = std::iter::once((right, result, *on)).chain(
                        otherwise
                            .iter()
                            .map(|(range, result)| (range, result, !*on)),
                    );
                    let parent = self.region;
                    let live = self.live;
                    for (range, result, flag) in branches {
                        self.sequence.see(Event::ShortEnter(*site, flag))?;
                        require(
                            range.end <= index && range.start < range.end,
                            "invalid conditional region",
                        )?;
                        self.region = self.module.blocks.len() + range.end;
                        self.steps(range.clone(), false, locals)?;
                        require(
                            self.take(*result)? == ty && self.live == live,
                            "conditional result or cleanup",
                        )?;
                        self.sequence.see(Event::ShortLeave(*site))?;
                    }
                    self.region = parent;
                    require(self.define(*out)? == ty, "conditional output type")?;
                }
                Op::Call(out, callee, range, site) => {
                    self.sequence.see(Event::Call(*site))?;
                    require(
                        matches!(get(&self.ecs.hir.values, site.index())?.operation,
                        Operation::Call(target, _) if target == *callee),
                        "call target differs from HIR",
                    )?;
                    require(
                        self.module
                            .schedule
                            .publication(ecs::WorkId(*callee))
                            .is_none(),
                        "publication owner called from inside an invocation",
                    )?;
                    let function = get(&self.module.functions, callee.index())?
                        .as_ref()
                        .ok_or("missing callee")?;
                    let args = self
                        .module
                        .args
                        .get(range.clone())
                        .ok_or("call arguments")?;
                    require(args.len() == function.parameters.len(), "call arity")?;
                    for (&temp, param) in args.iter().zip(function.parameters.clone()) {
                        require(
                            *get(&self.module.references, temp.0)?
                                == self.module.storage[param as usize]
                                && self.consume(temp)? == self.module.local_types[param as usize],
                            "call argument type",
                        )?;
                    }
                    require(self.define(*out)? == function.result, "call result type")?;
                }
                Op::Print {
                    out,
                    parts,
                    site,
                    newline,
                    interpolation,
                } => {
                    self.sequence.see(Event::Print(*site))?;
                    let hir = self.ecs.hir;
                    let source = get(&hir.values, site.index())?;
                    let Operation::Print {
                        input,
                        newline: expected,
                    } = source.operation
                    else {
                        return Err("output site is not a print call".into());
                    };
                    require(
                        expected == *newline && source.span == step.span,
                        "output site",
                    )?;
                    let arg = get(&hir.values, input.index())?;
                    let args = self
                        .module
                        .args
                        .get(parts.clone())
                        .ok_or("output operands")?;
                    if let Some(span) = interpolation {
                        let Operation::String(range) = &arg.operation else {
                            return Err("output fragments require interpolation".into());
                        };
                        require(
                            *span == arg.span && args.len() == range.len(),
                            "output fragments",
                        )?;
                        for (&temp, index) in args.iter().zip(range.clone()) {
                            let value = &hir.values[hir.operands[index as usize].index()];
                            require(self.observe(temp)? == value.ty, "output fragment type")?;
                        }
                    } else {
                        require(
                            args.len() == 1 && self.observe(args[0])? == arg.ty,
                            "output argument type",
                        )?;
                    }
                    require(self.define(*out)? == Type::Unit, "output result type")?;
                }
                Op::Interpolate(out, range) => {
                    let args = self
                        .module
                        .args
                        .get(range.clone())
                        .ok_or("interpolation operands")?;
                    for &temp in args {
                        let ty = self.observe(temp)?;
                        require(
                            ty.is_numeric() || matches!(ty, Type::Bool | Type::String),
                            "interpolation operand type",
                        )?;
                    }
                    require(
                        self.define(*out)? == Type::String,
                        "interpolation result type",
                    )?;
                }
                Op::Record(out, range) => {
                    let ty = self.define(*out)?;
                    let Type::Record(record) = ty else {
                        return Err("record result type".into());
                    };
                    let expected = &self.module.records[record.index()];
                    let fields = self
                        .module
                        .fields
                        .get(range.clone())
                        .ok_or("record operands")?;
                    require(fields.len() == expected.len(), "record field count")?;
                    let mut seen = vec![false; fields.len()];
                    for &(field, temp) in fields {
                        let member = field_type(self.module, ty, field)?;
                        require(
                            !std::mem::replace(
                                &mut seen[field.index() - expected.start as usize],
                                true,
                            ) && self.take(temp)? == member,
                            "duplicate field or field operand type",
                        )?;
                    }
                }
                Op::Bind(local, temp) => {
                    self.sequence.see(Event::Bind(*local))?;
                    require(top, "binding in nested expression")?;
                    let ty = self.take(*temp)?;
                    self.bind_scope(*local, ty, locals)?;
                }
                Op::Store(place, temp) => {
                    self.sequence
                        .see(Event::Store(get(&self.module.places, place.0)?.origin))?;
                    require(
                        top && self.live_views == 0
                            && self.place(*place, true)? == self.take(*temp)?,
                        "store type",
                    )?;
                }
                Op::Drop(temp) => {
                    self.take(*temp)?;
                }
                Op::EndLocal(local) => {
                    require(
                        top && self.live_views == 0 && self.scope == Some(*local),
                        "cleanup order",
                    )?;
                    self.scope = self.ecs.hir.locals[local.index()].previous;
                }
            }
        }
        Ok(())
    }

    fn define(&mut self, temp: Temp) -> Result<Type> {
        require(
            *get(&self.module.references, temp.0)? == Storage::Value,
            "only borrows can produce references",
        )?;
        self.define_read(temp, false)
    }

    fn define_read(&mut self, temp: Temp, view: bool) -> Result<Type> {
        require(
            *get(&self.module.views, temp.0)? == view,
            "only loads can produce views",
        )?;
        require(self.temps.contains(&temp.0), "temporary outside function")?;
        let state = self.temp_state.get_mut(temp.0).ok_or("temporary ID")?;
        require(
            matches!(state, TempState::Unused),
            "temporary defined twice",
        )?;
        *state = TempState::Live(self.region);
        self.live += 1;
        self.live_views += usize::from(view);
        Ok(self.module.ty(temp))
    }

    fn take(&mut self, temp: Temp) -> Result<Type> {
        require(
            *get(&self.module.references, temp.0)? == Storage::Value,
            "reference escapes argument",
        )?;
        self.consume(temp)
    }

    fn consume(&mut self, temp: Temp) -> Result<Type> {
        require(
            !*get(&self.module.views, temp.0)?,
            "borrowed value escapes observation",
        )?;
        self.use_temp(temp)
    }

    fn observe(&mut self, temp: Temp) -> Result<Type> {
        require(
            *get(&self.module.references, temp.0)? == Storage::Value,
            "reference observed as a value",
        )?;
        self.use_temp(temp)
    }

    fn use_temp(&mut self, temp: Temp) -> Result<Type> {
        let state = self.temp_state.get_mut(temp.0).ok_or("temporary ID")?;
        require(
            matches!(*state, TempState::Live(region) if region == self.region),
            "uninitialized, consumed or out-of-scope temporary",
        )?;
        *state = TempState::Consumed;
        self.live -= 1;
        self.live_views -= usize::from(self.module.views[temp.0]);
        Ok(self.module.ty(temp))
    }

    fn local_scope(&self, id: LocalId) -> Result {
        require(
            self.scope.is_some_and(|top| {
                self.scopes[id.index()].contains(&self.scopes[top.index()].start)
            }),
            "local outside active scope",
        )
    }

    fn place(&self, id: PlaceId, write: bool) -> Result<Type> {
        let ty = get(&self.module.places, id.0)?.ty;
        let mut address = id;
        loop {
            match self.module.places[address.0].address {
                Address::Field(base, _) | Address::Index(base, _) => address = base,
                Address::Global(id) => {
                    require(
                        !write || global(self.module, id)?.mutable,
                        "write to immutable global",
                    )?;
                    return Ok(ty);
                }
                Address::Local(id) => {
                    self.local_scope(id)?;
                    require(
                        !write
                            || matches!(
                                self.ecs.hir.locals[id.index()].place,
                                crate::ir::Place::Addressable { mutable: true, .. }
                            ),
                        "write to immutable local",
                    )?;
                    return Ok(ty);
                }
            }
        }
    }

    fn scalar(&mut self, scalar: Scalar, out: Type, guard: Guard, site: Site) -> Result {
        let hir = self.ecs.hir;
        match site {
            Site::Flow(id) => {
                let flow = &get(&hir.flows, id.index())?.kind;
                let Flow::Assign { op, target, .. } = *flow else {
                    return Err("invalid assignment proof site".into());
                };
                require(
                    matches!(scalar, Scalar::Binary(bin, ..) if Some(bin) == super::lower::assignment(op)),
                    "compound operation origin",
                )?;
                require(out == hir.values[target.index()].ty, "compound result type")?;
            }
            Site::Value(id) => {
                let value = get(&hir.values, id.index())?;
                require(value.ty == out, "scalar result differs from HIR")?;
                let matches = match (&value.operation, scalar) {
                    (Operation::Unary(expected, _), Scalar::Unary(actual, _)) => {
                        *expected == actual
                    }
                    (Operation::Binary(expected, ..), Scalar::Binary(actual, ..)) => {
                        *expected == actual
                    }
                    (Operation::Cast(input), Scalar::Cast(actual)) => {
                        *get(&self.module.temps, actual.0)? == hir.values[input.index()].ty
                    }
                    (Operation::Builtin(expected, _), Scalar::Builtin(actual, ..)) => {
                        std::mem::discriminant(expected) == std::mem::discriminant(&actual)
                    }
                    _ => false,
                };
                require(matches, "scalar operation differs from HIR")?;
            }
            _ => return Err("invalid scalar origin".into()),
        }
        require(
            guard == super::guards::for_site(hir, site),
            "missing guard or invalid proof",
        )?;
        let valid = match scalar {
            Scalar::Unary(Unary::Not, arg) => self.take(arg)? == Type::Bool && out == Type::Bool,
            Scalar::Unary(Unary::Negate, arg) => {
                self.take(arg)? == out && (out.is_numeric() || out.is_simd())
            }
            Scalar::Unary(Unary::BitNot, arg) => self.take(arg)? == out && out.is_integer(),
            Scalar::Unary(..) => false,
            Scalar::Binary(op, a, b) => {
                let (a, b) = if matches!(op, Binary::Equal | Binary::NotEqual) {
                    (self.observe(a)?, self.observe(b)?)
                } else {
                    (self.take(a)?, self.take(b)?)
                };
                a == b
                    && match op {
                        Binary::Equal | Binary::NotEqual => out == Type::Bool,
                        Binary::Less
                        | Binary::LessEqual
                        | Binary::Greater
                        | Binary::GreaterEqual => a.is_numeric() && out == Type::Bool,
                        Binary::BitAnd
                        | Binary::BitOr
                        | Binary::BitXor
                        | Binary::Shl
                        | Binary::Shr => a.is_integer() && out == a,
                        Binary::Add | Binary::Subtract | Binary::Multiply | Binary::Divide => {
                            (a.is_numeric() || a.is_simd()) && out == a
                        }
                        Binary::And | Binary::Or => false,
                        _ => a.is_numeric() && out == a,
                    }
            }
            Scalar::Cast(arg) => self.take(arg)?.converts_to(out),
            Scalar::Builtin(op, arg, extra, third) => {
                let a = self.take(arg)?;
                let b = extra.map(|temp| self.take(temp)).transpose()?;
                let c = third.map(|temp| self.take(temp)).transpose()?;
                require(
                    c.is_some() == matches!(op, Builtin::Clamp | Builtin::Fma | Builtin::Select),
                    "builtin arity",
                )?;
                match op {
                    Builtin::Clamp => {
                        a == out && (a.is_numeric() || a.is_simd()) && b == Some(a) && c == Some(a)
                    }
                    Builtin::Fma | Builtin::Select => {
                        a == out && a.is_float_like() && b == Some(a) && c == Some(a)
                    }
                    Builtin::Hash => {
                        (a == crate::ir::U32 || a == Type::Entity)
                            && out == crate::ir::U32
                            && b.is_none()
                    }
                    Builtin::TrailingZeros | Builtin::LeadingZeros | Builtin::CountOnes => {
                        a.is_integer() && out == crate::ir::U32 && b.is_none()
                    }
                    Builtin::Rand01 => {
                        a == crate::ir::U32 && out == (Type::Float { bits: 32 }) && b.is_none()
                    }
                    Builtin::Abs => a == out && (a.is_numeric() || a.is_simd()) && b.is_none(),
                    Builtin::Atan2 => a == out && matches!(a, Type::Float { .. }) && b == Some(a),
                    Builtin::Min | Builtin::Max => {
                        a == out && (a.is_numeric() || a.is_simd()) && b == Some(a)
                    }
                    Builtin::Sqrt | Builtin::Floor | Builtin::Fract => {
                        a == out && a.is_float_like() && b.is_none()
                    }
                    Builtin::Sin | Builtin::Cos => {
                        a == out && matches!(a, Type::Float { .. }) && b.is_none()
                    }
                    Builtin::Seconds => {
                        a == Type::Duration && out == (Type::Float { bits: 64 }) && b.is_none()
                    }
                    Builtin::Copy => false,
                }
            }
        };
        require(valid, "scalar operand types")
    }
}

fn global<'a>(module: &'a Module<'_>, id: DeclId) -> Result<&'a Global> {
    get(&module.globals, id.index())?
        .as_ref()
        .ok_or_else(|| "missing global".into())
}

fn field_type(module: &Module<'_>, ty: Type, field: crate::ir::FieldId) -> Result<Type> {
    let Type::Record(owner) = ty else {
        return Err("field receiver type".into());
    };
    let range = get(&module.records, owner.index())?;
    require(
        range.contains(&(field.index() as u32)),
        "field belongs to another record",
    )?;
    Ok(*get(&module.field_types, field.index())?)
}

fn constant_matches(value: &Constant, ty: Type) -> bool {
    match (value, ty) {
        (Constant::EmptyBuffer, Type::Buffer(_))
        | (Constant::Unit, Type::Unit)
        | (Constant::Bool(_), Type::Bool)
        | (Constant::String(_), Type::String)
        | (Constant::F32(_), Type::Float { bits: 32 })
        | (Constant::F64(_), Type::Float { bits: 64 })
        | (Constant::Simd4(_), Type::Simd { lanes: 4 })
        | (Constant::Simd8(_), Type::Simd { lanes: 8 })
        | (Constant::Duration(_), Type::Duration)
        | (Constant::Entity(_), Type::Entity) => true,
        (Constant::Int(value), Type::Int { signed, bits }) => {
            let (min, max) = crate::ir::integer_bounds(signed, bits);
            (min..=max).contains(value)
        }
        (Constant::Record { owner, .. }, Type::Record(id)) => *owner == id,
        (Constant::Array { ty, .. }, Type::Array(id)) => *ty == id,
        // The HIR verifier checks the variant count.
        (Constant::Int(value), Type::Enum(_)) => (0..=255).contains(value),
        _ => false,
    }
}

fn get<T>(table: &[T], index: usize) -> Result<&T> {
    table
        .get(index)
        .ok_or_else(|| format!("invalid ID {index}"))
}

trait Message {
    fn message(self) -> String;
}
impl Message for &str {
    fn message(self) -> String {
        self.into()
    }
}
impl<F: FnOnce() -> String> Message for F {
    fn message(self) -> String {
        self()
    }
}
fn require(valid: bool, error: impl Message) -> Result {
    if valid { Ok(()) } else { Err(error.message()) }
}
