pub(super) mod buffers;
use super::commands::Payload;
use super::{
    ecs, guards,
    layout::Layouts,
    low::*,
    world::{self, EntitySource},
};
use crate::ir::{
    Builtin, Constant, DeclarationKind, Flow, FlowId, Hir, LocalId, Operation, Origin, Site, Type,
    ValueId,
};
use crate::source::Span;
use crate::syntax::ast::{Assign, Binary, DeclId, Filter, PassMode, Unary};
use std::collections::{HashMap, HashSet};

pub(super) fn lower<'a>(ecs: &ecs::Module<'a>) -> Result<Module<'a>, super::layout::Error> {
    let mut command_sites: Vec<_> = ecs.command_sites().collect();
    command_sites.sort_unstable_by_key(super::commands::site_order);
    command_sites.dedup();
    let hir = ecs.hir;
    let mut bindings = vec![None; hir.locals.len()];
    for node in &hir.flows {
        if let Flow::Bind(local, value, _) = node.kind {
            bindings[local.index()] = Some(value);
        }
    }
    let noops = super::commands::noops(hir, &command_sites, &bindings);
    command_sites.retain(|site| !noops.contains(site));
    let mut module = lower_bodies(ecs, &command_sites, &bindings, &noops)?;
    let reachable = module
        .steps
        .iter()
        .filter_map(|step| match step.op {
            Op::Command { site, .. } => Some(site),
            _ => None,
        })
        .collect::<HashSet<_>>();
    let count = command_sites.len();
    command_sites.retain(|site| reachable.contains(site));
    if command_sites.len() != count {
        module = lower_bodies(ecs, &command_sites, &bindings, &noops)?;
    }
    module.host = super::publication::Plan::bind(ecs, &module);
    bind_views(&mut module);
    module.loans = super::loans::Plan::bind(hir, &module);
    module.world_use = world::WorldUse::plan(hir, &module);
    if let Some(color) = module.engine.and_then(|e| e.color) {
        module.visual_color = visual_color(ecs, &module, color);
    }
    module.mutations = super::commands::Mutations::bind(ecs, &module, &bindings);
    module.relations = super::relations::plan(ecs, &module);
    module.changes = change_modes(ecs, &module);
    module.execution = super::execution::Plan::bind(&module);
    for (&id, relation) in &module.relations {
        let count = relation.initial.len() as u64;
        let id = DeclId::from_index(id);
        let layout = module.layouts.get(Type::Record(id));
        if count > (1u64 << 31)
            || (count != 0
                && relation.data
                && layout.size > i64::MAX as u64 / count.next_power_of_two().max(16))
        {
            return Err(super::layout::Error::WorldTooLarge(id));
        }
    }
    Ok(module)
}

// A scene with only point writes can refresh those poses directly. Unknown
// query sources fall back to a single typed scan before propagation.
fn pose_sources(ecs: &ecs::Module<'_>) -> Option<Vec<DeclId>> {
    use crate::ir::{AccessMode, AccessRoot, EffectKind, EntityIdentity};
    let engine = ecs
        .hir
        .engine
        .as_ref()
        .filter(|e| ecs.engine_graphics && e.hierarchy())?;
    let mut sources = Vec::new();
    for (index, body) in ecs.hir.analysis.bodies.iter().enumerate() {
        if body.boundary.is_none() {
            continue;
        }
        for effect in ecs.effects(DeclId::from_index(index)) {
            if let EffectKind::Access(path, AccessMode::Write) = effect
                && let AccessRoot::Data { data, source, .. } =
                    ecs.hir.analysis.accesses[path.index()].root
                && Some(data) == engine.transform
            {
                if let Some(targets) = engine.tween_targets.get(&DeclId::from_index(index)) {
                    sources.extend_from_slice(targets);
                    continue;
                }
                let EntityIdentity::Static(entity) = source else {
                    return None;
                };
                sources.push(entity);
            }
        }
    }
    sources.sort_unstable_by_key(|id| id.index());
    sources.dedup();
    (!sources.is_empty()).then_some(sources)
}

// Skip unrelated columns during renderer synchronization. The initial
// table set is valid until the first structural publication.
fn pose_tables(ecs: &ecs::Module<'_>, module: &Module<'_>) -> Option<(usize, Vec<bool>)> {
    use crate::ir::Engine;
    let engine = module
        .engine
        .filter(|e| module.engine_graphics && e.hierarchy())?;
    let work = engine.host_work[Engine::TRANSFORMS]?;
    let scan = module.functions[work.index()]
        .as_ref()?
        .scans
        .clone()
        .next()?;
    Some((scan, written_tables(ecs, module, engine.transform?)?))
}

// A dynamic table may inherit an already published version or lose a
// pending write on deletion. Preserve both the history and cancellation.
pub(super) fn change_modes(
    ecs: &ecs::Module<'_>,
    module: &Module<'_>,
) -> std::collections::BTreeMap<(usize, usize), ChangeMode> {
    let mut modes = std::collections::BTreeMap::new();
    use super::commands::{Action, MutationEffect};
    let mut mutable = vec![module.commands.creates_tables(); module.world.tables.len()];
    for command in &module.commands.commands {
        match &command.action {
            Action::Spawn { table, .. } => mutable[*table] = true,
            Action::Despawn => mutable.fill(true),
            _ => {}
        }
    }
    for mutation in module.mutations.0.iter().flatten() {
        for route in &mutation.routes {
            match route.effect {
                MutationEffect::Migrate { target, .. } => {
                    mutable[route.source] = true;
                    mutable[target] = true;
                }
                MutationEffect::Replace { .. } => mutable[route.source] = true,
                MutationEffect::Unchanged { .. } => {}
            }
        }
    }
    // Engine window maintenance can create new signatures, but it can only
    // change window keys on a window or an existing snapshot. Include every
    // possible destination, even the table left after the last key is removed.
    if module.commands.creates_tables()
        && let Some(engine) = &ecs.hir.engine
        && module.commands.sites.keys().all(|site| {
            matches!(site,
            Site::Value(value) if Some(ecs.hir.values[value.index()].span) == engine.anchor)
        })
    {
        let keys = [engine.window, engine.window_input, engine.window_size];
        let signature = |table: &world::Table| {
            table
                .signature
                .iter()
                .copied()
                .filter(|&key| !keys.contains(&Some(key)))
                .collect::<Vec<_>>()
        };
        let families: HashSet<_> = module
            .world
            .tables
            .iter()
            .filter(|table| keys.iter().flatten().any(|&key| table.contains(key)))
            .map(signature)
            .collect();
        for (index, table) in module.world.tables.iter().enumerate() {
            mutable[index] = families.contains(&signature(table));
        }
    }
    for &resource in &module.host.versioned {
        let component = DeclId::from_index(resource);
        let writers = if mutable.iter().all(|&v| v) {
            None
        } else {
            written_tables(ecs, module, component)
        };
        for (table, storage) in module.world.tables.iter().enumerate() {
            if !storage.contains(component) {
                continue;
            }
            let mode = if mutable[table] {
                ChangeMode::Rows
            } else if writers.as_ref().is_some_and(|tables| !tables[table]) {
                ChangeMode::Initial
            } else {
                ChangeMode::Rows
            };
            modes.insert((table, resource), mode);
        }
    }
    modes
}

// A tween tick writes through a stored handle. Use only source
// filters whose membership cannot change between capture and playback.
fn tween_tables(hir: &Hir, module: &Module<'_>, tick: DeclId, tables: &mut [bool]) -> bool {
    let Some(track) = module
        .engine
        .and_then(|e| e.tweens.iter().find(|t| t.tick == tick))
    else {
        return false;
    };
    tween_arguments(hir, module, track.start, 0, true, tables)
}

fn tween_arguments(
    hir: &Hir,
    module: &Module<'_>,
    function: DeclId,
    argument: u32,
    follow: bool,
    tables: &mut [bool],
) -> bool {
    let mut found = false;
    for value in &hir.values {
        let Operation::Call(id, args) = &value.operation else {
            continue;
        };
        if *id != function {
            continue;
        }
        if argument >= args.end - args.start {
            return false;
        }
        let target = hir.operands[(args.start + argument) as usize];
        let Operation::Local(slot) = hir.values[target.index()].operation else {
            return false;
        };
        let local = &hir.locals[slot.index()];
        // Follow a single immutable by-value helper argument. Every call site
        // must independently prove a fixed source, including unused branches.
        if follow
            && matches!(local.origin, Origin::Parameter(PassMode::Value))
            && matches!(
                local.place,
                crate::ir::Place::Addressable { mutable: false, .. }
            )
        {
            let Some((owner, decl)) = hir
                .declarations
                .iter()
                .enumerate()
                .find(|(_, d)| d.parameters.contains(&slot.0))
            else {
                return false;
            };
            if !tween_arguments(
                hir,
                module,
                DeclId::from_index(owner),
                slot.0 - decl.parameters.start,
                false,
                tables,
            ) {
                return false;
            }
            found = true;
            continue;
        }
        let Origin::Query(query, binding) = local.origin else {
            return false;
        };
        if !matches!(world::Binding::of(hir, binding), world::Binding::Source)
            || !matches!(
                local.place,
                crate::ir::Place::Addressable { mutable: false, .. }
            )
        {
            return false;
        }
        let terms = hir.queries[query.index()].terms.clone();
        for term in &hir.terms[terms.start as usize..terms.end as usize] {
            if let crate::ir::Match::Component(id) = term.selector
                && !module.commands.fixed_membership(id)
            {
                return false;
            }
        }
        for table in module.world.matches(hir, query) {
            tables[table] = true;
        }
        found = true;
    }
    found
}

// Intermediate colors may stay on the GPU only when no simulation
// consumer observes them, and all other writers target disjoint tables.
fn visual_color(ecs: &ecs::Module<'_>, module: &Module<'_>, color: DeclId) -> Option<DeclId> {
    use crate::ir::{AccessMode, AccessRoot, EffectKind, Engine};
    let engine = module.engine?;
    let mut tracks = engine.tweens.iter().filter(|t| t.component == color);
    let track = tracks.next()?;
    let hir = ecs.hir;
    let mut targets = vec![false; module.world.tables.len()];
    if !module.fixed_meshes
        || track.custom
        || track.kind != "Color"
        || tracks.next().is_some()
        || !tween_tables(hir, module, track.tick, &mut targets)
        || module
            .projections
            .values()
            .any(|p| p.components.iter().any(|(id, _)| *id == color))
        || !module.commands.fixed_membership(color)
        || engine.host_work[Engine::RESTYLE].is_none()
        || !matches!(
            module.world_use.routes.get(color.index()),
            Some(Some((_, true)))
        )
    {
        return None;
    }
    for body in &hir.analysis.projection_bodies {
        for effect in hir.effects(body.effects.clone()) {
            if let EffectKind::Access(path, _)
            | EffectKind::Acquire(path, _, _)
            | EffectKind::Observe(path) = effect.kind
                && hir.analysis.accesses[path.index()].root.resource() == Some(color)
            {
                return None;
            }
        }
    }
    for (index, body) in hir.analysis.bodies.iter().enumerate() {
        let id = DeclId::from_index(index);
        if body.boundary.is_none()
            || id == track.tick
            || [
                engine.host_work[Engine::MESHES],
                engine.host_work[Engine::RESTYLE],
            ]
            .contains(&Some(id))
        {
            continue;
        }
        for effect in ecs.effects(id) {
            let path = match effect {
                EffectKind::Access(path, mode) | EffectKind::Acquire(path, mode, _)
                    if mode != AccessMode::Presence =>
                {
                    path
                }
                EffectKind::Observe(path) => path,
                EffectKind::ChangedQuery(q) => {
                    let terms = hir.queries[q.index()].terms.clone();
                    if hir.terms[terms.start as usize..terms.end as usize]
                        .iter()
                        .any(|t| matches!(t.selector,crate::ir::Match::Component(c) if c==color))
                    {
                        return None;
                    }
                    continue;
                }
                _ => continue,
            };
            if let AccessRoot::Data { data, query, .. } = hir.analysis.accesses[path.index()].root
                && data == color
                && (!matches!(
                    hir.analysis.accesses[path.index()].root,
                    AccessRoot::Data {
                        source: crate::ir::EntityIdentity::Row(_)
                            | crate::ir::EntityIdentity::AnyRow,
                        ..
                    }
                ) || module
                    .world
                    .matches(hir, query?)
                    .into_iter()
                    .any(|t| targets[t]))
            {
                return None;
            }
        }
    }
    Some(track.start)
}

fn written_tables(
    ecs: &ecs::Module<'_>,
    module: &Module<'_>,
    component: DeclId,
) -> Option<Vec<bool>> {
    use crate::ir::{AccessMode, AccessRoot, EffectKind, EntityIdentity};
    let mut tables = vec![false; module.world.tables.len()];
    let mut queries = HashSet::new();
    for (index, body) in ecs.hir.analysis.bodies.iter().enumerate() {
        if body.boundary.is_none() {
            continue;
        }
        for effect in ecs.effects(DeclId::from_index(index)) {
            if let EffectKind::Access(path, AccessMode::Write) = effect
                && let AccessRoot::Data {
                    data,
                    source,
                    query,
                    ..
                } = ecs.hir.analysis.accesses[path.index()].root
                && data == component
            {
                if let Some(targets) = module
                    .engine
                    .and_then(|e| e.tween_targets.get(&DeclId::from_index(index)))
                {
                    for &target in targets {
                        tables[module.world.location(target).table] = true;
                    }
                    continue;
                }
                match (source, query) {
                    (EntityIdentity::Static(entity), _) => {
                        tables[module.world.location(entity).table] = true
                    }
                    (EntityIdentity::Row(_) | EntityIdentity::AnyRow, Some(q)) => {
                        if queries.insert(q) {
                            for table in module.world.matches(ecs.hir, q) {
                                tables[table] = true;
                            }
                        }
                    }
                    _ if tween_tables(ecs.hir, module, DeclId::from_index(index), &mut tables) => {}
                    _ => return None,
                }
            }
        }
    }
    Some(tables)
}

fn lower_bodies<'a, 'p>(
    ecs: &ecs::Module<'a>,
    command_sites: &[Site],
    bindings: &'p [Option<ValueId>],
    noops: &'p HashSet<Site>,
) -> Result<Module<'a>, super::layout::Error> {
    let hir = ecs.hir;
    let count = hir.declarations.len();
    let engine_graphics = ecs.engine_graphics;
    let engine_snapshots = ecs.engine_snapshots;
    let (engine_changes, engine_input) =
        if let Some(engine) = hir.engine.as_ref().filter(|_| engine_graphics) {
            let changes = (0..count)
                .map(|index| engine.changes(hir, DeclId::from_index(index)))
                .collect();
            let input = hir
                .values
                .iter()
                .filter(|value| Some(value.span) != engine.anchor)
                .fold(0, |bits, value| match value.operation {
                    Operation::Call(function, _) => bits | engine.input_kind(function),
                    _ => bits,
                });
            (
                changes,
                input | u8::from(engine_snapshots[0]) * 4 | u8::from(engine_snapshots[1]) * 8,
            )
        } else {
            (Vec::new(), 0)
        };
    let layouts = Layouts::compute(hir)?;
    let mut world = world::World::plan(ecs, &layouts)?;
    let commands = super::commands::Plan::bind(ecs, &mut world, &layouts, command_sites, bindings)?;
    let mut event_handlers = HashMap::<_, Vec<_>>::new();
    for &(event, handler) in &hir.analysis.event_routes {
        event_handlers.entry(event).or_default().push(handler);
    }
    let mut lower = Lower {
        hir,
        blocks: vec![None; hir.flows.len()],
        work: ecs
            .schedule
            .work()
            .chain(ecs.schedule.hooks())
            .filter(|id| {
                ecs.engine_work_enabled(*id)
                    && match hir.declarations[id.index()].trigger {
                        Some(crate::ir::Trigger::Event(event, _)) => hir
                            .membership_events
                            .values()
                            .any(|events| events.contains(&Some(event))),
                        _ => true,
                    }
            })
            .collect(),
        event_handlers,
        queued: vec![false; count],
        block_base: 0,
        scans: vec![None; hir.flows.len()],
        scan_locals: vec![None; hir.locals.len()],
        matches: vec![None; hir.queries.len()],
        bindings,
        noops,
        place_ids: vec![None; hir.values.len()],
        place_path: Vec::new(),
        spine: Vec::new(),
        flow_parallel: vec![None; hir.flows.len()],
        active_parallel: None,
        module: Module {
            persist: &hir.persist,
            persist_types: super::persist::descriptors(hir, &layouts),
            buffers: Default::default(),
            dense_queries: Default::default(),
            engine: hir.engine.as_ref(),
            engine_graphics,
            engine_cells: Default::default(),
            engine_effects: hir
                .engine
                .as_ref()
                .filter(|_| engine_graphics)
                .map_or(0, |engine| engine.render_effects(hir)),
            engine_meshes: hir.engine.as_ref().map_or(
                [false; crate::ir::Engine::PRIMITIVES.len()],
                |engine| {
                    engine.meshes.map(|id| {
                        engine_graphics
                            && id.is_some_and(|id| crate::ir::Engine::can_have_component(hir, id))
                    })
                },
            ),
            engine_changes,
            pose_tables: None,
            tint_tables: None,
            visual_color: None,
            fixed_meshes: false,
            engine_pose_sources: pose_sources(ecs),
            engine_snapshots,
            engine_input,
            text_glyphs: if engine_graphics {
                text_glyphs(hir)
            } else {
                Vec::new()
            },
            ui_icons: if engine_graphics { ui_icons(hir) } else { None },
            schedule: ecs.schedule.clone(),
            commands,
            mutations: Default::default(),
            relations: Default::default(),
            payloads: Vec::new(),
            layouts,
            world,
            loans: super::loans::Plan::default(),
            world_use: world::WorldUse::default(),
            scans: Vec::new(),
            parallel_loops: Vec::new(),
            target_presences: Default::default(),
            records: hir
                .declarations
                .iter()
                .map(|decl| decl.fields.clone())
                .collect(),
            field_types: hir.fields.iter().map(|field| field.ty).collect(),
            local_types: hir.locals.iter().map(|local| local.ty).collect(),
            storage: hir.locals.iter().map(storage).collect(),
            stable_locals: hir.locals.iter().map(stable_local).collect(),
            parameter_locals: hir
                .locals
                .iter()
                .map(|local| matches!(local.origin, Origin::Parameter(_)))
                .collect(),
            constants: &hir.constants,
            audio_clips: &hir.audio_clips,
            avatar_models: if engine_graphics { &hir.avatar_models } else { &[] },
            animation_clips: &hir.animation_clips,
            constant_fields: &hir.constant_fields,
            variant_names: &hir.variant_names,
            enum_variants: hir
                .declarations
                .iter()
                .map(|decl| decl.variants.clone())
                .collect(),
            globals: (0..count).map(|_| None).collect(),
            functions: (0..count).map(|_| None).collect(),
            projections: Default::default(),
            changes: Default::default(),
            host: super::publication::Plan::default(),
            execution: super::execution::Plan::default(),
            blocks: Vec::new(),
            steps: Vec::new(),
            temps: Vec::new(),
            references: Vec::new(),
            places: Vec::new(),
            views: Vec::new(),
            args: Vec::new(),
            fields: Vec::new(),
        },
    };
    for field in &hir.persist.fields {
        lower.global(field.id);
    }
    for &id in hir.persist.api.values() {
        if matches!(
            hir.declaration_info[id.index()].kind,
            DeclarationKind::Global { .. }
        ) {
            lower.global(id);
        }
    }
    for &id in &lower.work {
        lower.queued[id.index()] = true;
    }
    let mut flows = Vec::new();
    let mut code = Vec::new();
    let mut cursor = 0;
    while let Some(&id) = lower.work.get(cursor) {
        cursor += 1;
        if world::projection(hir, id) {
            lower.projection(id.index(), &mut code);
        } else {
            lower.function(id, &mut flows, &mut code);
        }
    }
    let dense: std::collections::BTreeSet<_> = hir
        .query_locals
        .keys()
        .chain(hir.membership_events.keys())
        .copied()
        .collect();
    for query in dense {
        let columns = hir.query_locals.get(&query).cloned().unwrap_or_default();
        let events = hir
            .membership_events
            .get(&query)
            .copied()
            .unwrap_or_default();
        let used = lower.module.steps.iter().any(|step| match step.op {
            Op::QueryRows { query: id, .. } => id.index() == query,
            Op::QueryIndex(_, id, ..) => id == query,
            _ => false,
        });
        let columns: Vec<_> = columns
            .clone()
            .filter_map(|raw| {
                let id = DeclId::from_index(raw as usize);
                lower.module.globals[id.index()].as_ref()?;
                Some((
                    id,
                    hir.declarations[id.index()]
                        .prepared_query_local
                        .expect("prepared query local"),
                ))
            })
            .collect();
        if !used && columns.is_empty() && events.iter().all(Option::is_none) {
            continue;
        }
        let mut plan = DenseQuery {
            fixed: false,
            first: None,
            count: 0,
            slots: 0,
            required: Vec::new(),
            excluded: Vec::new(),
            columns,
            events,
        };
        for raw in hir.queries[query].terms.clone() {
            let term = hir.terms[raw as usize];
            if let crate::ir::Match::Component(id) = term.selector {
                match term.filter {
                    Filter::Required => plan.required.push(id),
                    Filter::Excluded => plan.excluded.push(id),
                    _ => {}
                }
            }
        }
        let world = &lower.module.world;
        use super::commands::Action;
        plan.fixed = !lower
            .module
            .commands
            .commands
            .iter()
            .any(|cmd| match cmd.action {
                Action::Spawn { table, .. } => plan.matches(&world.tables[table]),
                Action::Mutate { component, .. } => {
                    plan.required.contains(&component) || plan.excluded.contains(&component)
                }
                Action::Despawn => true,
                _ => false,
            });
        let mut contiguous = plan.fixed;
        for table in &world.tables {
            if !plan.matches(table) {
                continue;
            }
            for &id in &table.entities {
                let location = world.location(id);
                plan.slots = plan.slots.max(location.index + 1);
                let handle = location.handle();
                contiguous &= *plan.first.get_or_insert(handle) + u64::from(plan.count) == handle;
                plan.count += 1;
            }
        }
        if !contiguous {
            plan.first = None;
        }
        lower.module.dense_queries.insert(query, plan);
    }
    lower.module.buffers = buffers::plan(hir, &lower.module);
    lower.module.pose_tables = pose_tables(ecs, &lower.module);
    if lower.module.pose_tables.is_some()
        && let Some(color) = lower.module.engine.and_then(|e| e.color)
    {
        lower.module.tint_tables = written_tables(ecs, &lower.module, color);
        lower.module.fixed_meshes = lower.module.commands.sites.keys().all(|site| {
            matches!(site, Site::Value(value) if Some(hir.values[value.index()].span) == hir.engine.as_ref().unwrap().anchor)
        });
    }
    Ok(lower.module)
}

struct Lower<'a, 'p> {
    hir: &'a Hir,
    module: Module<'a>,
    blocks: Vec<Option<BlockId>>,
    work: Vec<DeclId>,
    event_handlers: HashMap<DeclId, Vec<DeclId>>,
    queued: Vec<bool>,
    block_base: usize,
    scans: Vec<Option<usize>>,
    scan_locals: Vec<Option<usize>>,
    matches: Vec<Option<std::rc::Rc<[usize]>>>,
    bindings: &'p [Option<ValueId>],
    noops: &'p HashSet<Site>,
    place_ids: Vec<Option<PlaceId>>,
    place_path: Vec<(ValueId, PathStep)>,
    spine: Vec<ValueId>,
    flow_parallel: Vec<Option<usize>>,
    active_parallel: Option<usize>,
}

impl Lower<'_, '_> {
    fn demand(&mut self, id: DeclId) {
        if !std::mem::replace(&mut self.queued[id.index()], true) {
            self.work.push(id);
        }
    }

    fn projection(&mut self, index: usize, code: &mut Vec<Step>) {
        let decl = &self.hir.declarations[index];
        let query = decl.query.unwrap();
        let bindings = self.hir.local_lists
            [decl.row_locals.start as usize..decl.row_locals.end as usize]
            .iter()
            .map(|&local| {
                let Origin::Query(_, binding) = self.hir.locals[local.index()].origin else {
                    unreachable!("verified projection binding");
                };
                (local, world::Binding::of(self.hir, binding))
            })
            .collect();
        let components: Vec<_> = self.hir.queries[query.index()]
            .terms
            .clone()
            .filter_map(|term| {
                let term = self.hir.terms[term as usize];
                match term.selector {
                    crate::ir::Match::Component(id) => Some((id, term.filter)),
                    _ => None,
                }
            })
            .collect();
        for &(id, _) in &components {
            if world::projection(self.hir, id) {
                self.demand(id);
            }
        }
        let pairs = world::pair_terms(self.hir, query);
        let fields = decl
            .fields
            .clone()
            .map(|field| {
                let info = &self.hir.fields[field as usize];
                let origin = info.projection_value.unwrap();
                let temps = self.module.temps.len();
                let result = self.value(origin, code);
                let steps = self.module.steps.len();
                self.module.steps.append(code);
                (
                    crate::ir::FieldId(field),
                    Expression {
                        origin,
                        temps: temps..self.module.temps.len(),
                        code: steps..self.module.steps.len(),
                        result,
                    },
                )
            })
            .collect();
        self.module.projections.insert(
            index,
            Projection {
                bindings,
                components,
                pairs,
                fields,
            },
        );
    }

    fn function(&mut self, id: DeclId, flows: &mut Vec<FlowId>, code: &mut Vec<Step>) {
        let decl = &self.hir.declarations[id.index()];
        let derived = matches!(
            self.hir.declaration_info[id.index()].kind,
            DeclarationKind::Derive
        );
        let expression = if derived { decl.value } else { decl.condition };
        let blocks = self.module.blocks.len();
        let temps = self.module.temps.len();
        let scans = self.module.scans.len();
        let mut locals: Vec<_> = decl.parameters.clone().map(LocalId).collect();
        if let Some(crate::ir::Trigger::Event(_, local)) = decl.trigger {
            locals.push(local);
        }
        self.block_base = blocks;
        let entry = decl
            .root
            .map_or(BlockId(blocks), |root| self.enqueue(root, flows));
        let expression = expression.map(|origin| {
            let result = self.value(origin, code);
            let start = self.module.steps.len();
            self.module.steps.append(code);
            Expression {
                origin,
                temps: temps..self.module.temps.len(),
                code: start..self.module.steps.len(),
                result,
            }
        });
        let mut cursor = 0;
        while let Some(&flow) = flows.get(cursor) {
            cursor += 1;
            self.active_parallel = self.flow_parallel[flow.index()];
            let node = &self.hir.flows[flow.index()];
            let span = node.span;
            let exit = match node.kind {
                Flow::End => Exit::Return(None),
                Flow::ParallelEnd => Exit::ParallelEnd,
                Flow::ParallelFor {
                    partition,
                    index,
                    start,
                    end,
                    body,
                    next,
                } => {
                    let start = self.value(start, code);
                    let end = self.value(end, code);
                    let partition = partition.and_then(|args| self.hir.partition_shape(args));
                    let (body_flows, captures, claims, writes) =
                        self.analyze_parallel(index, body, partition);
                    let loop_id = self.module.parallel_loops.len();
                    self.module.parallel_loops.push(ParallelLoop {
                        partition,
                        index,
                        captures,
                        claims,
                        writes,
                    });
                    for bf in body_flows {
                        self.flow_parallel[bf.index()] = Some(loop_id);
                    }
                    locals.push(index);
                    let body = self.enqueue(body, flows);
                    let next = self.enqueue(next, flows);
                    Exit::ParallelFor {
                        loop_id,
                        start,
                        end,
                        body,
                        next,
                    }
                }
                Flow::Jump(next) => Exit::Jump(self.enqueue(next, flows)),
                Flow::Evaluate(value, next) => {
                    let result = self.value(value, code);
                    push(code, span, Op::Drop(result));
                    Exit::Jump(self.enqueue(next, flows))
                }
                Flow::Bind(local, value, next) => {
                    let result = self.value(value, code);
                    push(code, span, Op::Bind(local, result));
                    locals.push(local);
                    Exit::Jump(self.enqueue(next, flows))
                }
                Flow::Assign {
                    target,
                    op,
                    value,
                    next,
                } => {
                    let place = self.place(target, true, code);
                    let result = if let Some(binary) = assignment(op) {
                        let ty = self.module.places[place.0].ty;
                        let old = self.temp(ty);
                        push(
                            code,
                            span,
                            Op::Read {
                                out: old,
                                place,
                                old: true,
                            },
                        );
                        let rhs = self.value(value, code);
                        let out = self.temp(ty);
                        let site = Site::Flow(flow);
                        let guard = guards::for_site(self.hir, site);
                        push(
                            code,
                            span,
                            Op::Compute {
                                out,
                                scalar: Scalar::Binary(binary, old, rhs),
                                guard,
                                site,
                            },
                        );
                        out
                    } else {
                        self.value(value, code)
                    };
                    push(code, span, Op::Store(place, result));
                    Exit::Jump(self.enqueue(next, flows))
                }
                Flow::Branch { condition, yes, no } => {
                    if let Some(flag) = self.hir.known_bool(condition) {
                        Exit::Jump(self.enqueue(if flag { yes } else { no }, flows))
                    } else {
                        let condition = self.value(condition, code);
                        Exit::Branch(condition, self.enqueue(yes, flows), self.enqueue(no, flows))
                    }
                }
                Flow::Present {
                    value,
                    alias,
                    yes,
                    no,
                } => self.presence(value, alias, [yes, no], flows, code, &mut locals),
                Flow::QueryStart { query, next } => {
                    let Flow::QueryNext { locals, .. } = &self.hir.flows[next.index()].kind else {
                        unreachable!("verified query flow");
                    };
                    let scan = self.module.scans.len();
                    let bindings = self.hir.local_lists[locals.start as usize..locals.end as usize]
                        .iter()
                        .map(|&local| {
                            let Origin::Query(_, binding) = self.hir.locals[local.index()].origin
                            else {
                                unreachable!("verified query local");
                            };
                            self.scan_locals[local.index()] = Some(scan);
                            (local, world::Binding::of(self.hir, binding))
                        })
                        .collect();
                    let tables = self.matches[query.index()]
                        .get_or_insert_with(|| self.module.world.matches(self.hir, query).into())
                        .clone();
                    let pairs = world::pair_terms(self.hir, query);
                    let pair_driver = world::pair_driver(self.hir, query, &pairs);
                    let projections = world::projection_terms(self.hir, query);
                    for &(id, _) in &projections {
                        self.demand(id);
                    }
                    self.module.scans.push(Scan {
                        query,
                        membership_filters: self.hir.membership_filters(query).map(|filters| {
                            filters
                                .filter(|&(key, _)| !world::projection(self.hir, key))
                                .collect()
                        }),
                        next,
                        tables,
                        bindings,
                        pairs,
                        projections,
                        pair_driver,
                    });
                    self.scans[next.index()] = Some(scan);
                    Exit::ScanStart {
                        scan,
                        next: self.enqueue(next, flows),
                    }
                }
                Flow::QueryNext { row, end, .. } => {
                    let scan = self.scans[flow.index()].expect("query start");
                    if self.module.scans[scan].tables.is_empty()
                        && !self.module.commands.creates_tables()
                    {
                        Exit::EmptyScan {
                            scan,
                            end: self.enqueue(end, flows),
                        }
                    } else {
                        locals.extend(
                            self.module.scans[scan]
                                .bindings
                                .iter()
                                .map(|&(local, _)| local),
                        );
                        Exit::ScanNext {
                            scan,
                            row: self.enqueue(row, flows),
                            end: self.enqueue(end, flows),
                        }
                    }
                }
                Flow::Leave { from, until, next } => {
                    self.leave(Some(from), until, span, code);
                    Exit::Jump(self.enqueue(next, flows))
                }
                Flow::Despawn(entity, next) => {
                    let target = self.value(entity, code);
                    let op = self.command(Site::Flow(flow), None, Some(target), Vec::new());
                    push(code, span, op);
                    Exit::Jump(self.enqueue(next, flows))
                }
                Flow::Emit(event, ref values, next) => {
                    let args = self.arguments(values.clone(), code);
                    if let Some(handlers) = self.event_handlers.remove(&event) {
                        for handler in handlers {
                            self.demand(handler);
                        }
                    }
                    push(code, span, Op::Emit(event, args));
                    Exit::Jump(self.enqueue(next, flows))
                }
                Flow::Transition(state, variant, next) => {
                    push(code, span, Op::Transition(state, variant));
                    Exit::Jump(self.enqueue(next, flows))
                }
                Flow::Stop(next) => {
                    push(code, span, Op::Stop);
                    Exit::Jump(self.enqueue(next, flows))
                }
                Flow::Return(value, active) => {
                    let result = value.map(|value| self.value(value, code));
                    self.leave(active, None, span, code);
                    Exit::Return(result)
                }
            };
            let start = self.module.steps.len();
            self.module.steps.append(code);
            self.module.blocks.push(Block {
                owner: id,
                origin: flow,
                code: start..self.module.steps.len(),
                exit,
            });
        }
        flows.clear();
        self.module.functions[id.index()] = Some(Function {
            inline: self.hir.declarations[id.index()].inline_function,
            expression,
            result: decl.result.unwrap_or(Type::Unit),
            parameters: decl.parameters.clone(),
            blocks: blocks..self.module.blocks.len(),
            temps: temps..self.module.temps.len(),
            locals,
            scans: scans..self.module.scans.len(),
            entry,
        });
    }

    fn presence(
        &mut self,
        value: ValueId,
        alias: LocalId,
        [yes, no]: [FlowId; 2],
        flows: &mut Vec<FlowId>,
        code: &mut Vec<Step>,
        locals: &mut Vec<LocalId>,
    ) -> Exit {
        let input = match self.hir.values[value.index()].operation {
            Operation::Access(entity, crate::ir::Key::Component(component)) => {
                match world::entity_source(self.hir, self.bindings, entity) {
                    _ if world::projection(self.hir, component) => {
                        self.demand(component);
                        Presence::Dynamic(self.value(entity, code))
                    }
                    EntitySource::Static(entity)
                        if !self
                            .module
                            .commands
                            .erases(self.module.world.location(entity).table) =>
                    {
                        let at = self.module.world.location(entity);
                        let found = self.module.world.tables[at.table]
                            .column(component)
                            .is_some();
                        if found {
                            locals.push(alias);
                        }
                        return Exit::StaticPresence {
                            entity,
                            location: found.then_some(at),
                            origin: value,
                            alias,
                            next: self.enqueue(if found { yes } else { no }, flows),
                        };
                    }
                    EntitySource::Row(source)
                        if !self.module.scans[self.scan_locals[source.index()].unwrap()]
                            .pair_driver =>
                    {
                        self.scan_presence(source)
                    }
                    EntitySource::Row(_) => Presence::Dynamic(self.value(entity, code)),
                    EntitySource::Dynamic | EntitySource::Static(_) | EntitySource::Spawn(_) => {
                        if let Operation::Local(target) = self.hir.values[entity.index()].operation
                            && let Some(scan) = self.scan_locals[target.index()]
                            && !self.module.scans[scan].pair_driver
                            && self.module.scans[scan]
                                .bindings
                                .iter()
                                .any(|&(id, binding)| {
                                    id == target && matches!(binding, world::Binding::PairTarget(_))
                                })
                        {
                            self.module.target_presences.insert(alias);
                        }
                        Presence::Dynamic(self.value(entity, code))
                    }
                }
            }
            Operation::Access(source, crate::ir::Key::Pair { relation, target }) => {
                Presence::Pair {
                    relation,
                    source: self.value(source, code),
                    target: self.value(target, code),
                }
            }
            Operation::Local(local) => {
                let input = self.scan_presence(local);
                let Presence::Scan { scan, source } = input else {
                    unreachable!()
                };
                match self.module.scans[scan]
                    .bindings
                    .iter()
                    .find(|(id, _)| *id == local)
                    .unwrap()
                    .1
                {
                    world::Binding::PairData { .. } | world::Binding::PairTarget(_) => {
                        Presence::OptionalLocal { scan, source }
                    }
                    world::Binding::Column(component) if world::projection(self.hir, component) => {
                        Presence::OptionalLocal { scan, source }
                    }
                    _ => input,
                }
            }
            _ => unreachable!("verified optional value"),
        };
        locals.push(alias);
        Exit::Present {
            input,
            origin: value,
            alias,
            yes: self.enqueue(yes, flows),
            no: self.enqueue(no, flows),
        }
    }

    fn scan_presence(&self, source: LocalId) -> Presence {
        Presence::Scan {
            scan: self.scan_locals[source.index()].expect("active scan binding"),
            source,
        }
    }

    fn enqueue(&mut self, flow: FlowId, queue: &mut Vec<FlowId>) -> BlockId {
        *self.blocks[flow.index()].get_or_insert_with(|| {
            let block = BlockId(self.block_base + queue.len());
            queue.push(flow);
            block
        })
    }

    fn leave(
        &self,
        mut from: Option<LocalId>,
        until: Option<LocalId>,
        span: Span,
        code: &mut Vec<Step>,
    ) {
        while from != until {
            let local = from.expect("valid lexical scope");
            push(code, span, Op::EndLocal(local));
            from = self.hir.locals[local.index()].previous;
        }
    }

    fn temp(&mut self, ty: Type) -> Temp {
        let temp = Temp(self.module.temps.len());
        self.module.temps.push(ty);
        self.module.references.push(Storage::Value);
        temp
    }

    fn global(&mut self, id: DeclId) {
        let DeclarationKind::Global { mutable } = self.hir.declaration_info[id.index()].kind else {
            unreachable!("supported global");
        };
        self.module.globals[id.index()].get_or_insert_with(|| {
            let decl = &self.hir.declarations[id.index()];
            Global {
                ty: decl.result.expect("typed global"),
                mutable,
                initial: decl.initial_value.expect("prepared global"),
            }
        });
    }

    /// Index values are evaluated in path order, from the root outward.
    fn place(&mut self, mut id: ValueId, write: bool, code: &mut Vec<Step>) -> PlaceId {
        let mark = self.place_path.len();
        let mut base = loop {
            if let Some(place) = self.place_ids[id.index()] {
                break place;
            }
            let value = &self.hir.values[id.index()];
            let address = match value.operation {
                Operation::Local(local) => Address::Local(local),
                Operation::Global(global) => {
                    self.global(global);
                    Address::Global(global)
                }
                Operation::Field(base, field) => {
                    self.place_path.push((id, PathStep::Field(field)));
                    id = base;
                    continue;
                }
                Operation::Index { base, .. } => {
                    self.place_path.push((id, PathStep::Index));
                    id = base;
                    continue;
                }
                _ => unreachable!("supported place"),
            };
            break self.add_place(id, address);
        };
        while self.place_path.len() > mark {
            let (id, step) = self.place_path.pop().unwrap();
            let address = match step {
                PathStep::Field(field) => Address::Field(base, field),
                PathStep::Index => Address::Index(base, self.index(id, Some(base), write, code)),
            };
            base = self.add_place(id, address);
        }
        base
    }

    /// Evaluate an index and check it unless its type or value proves it.
    /// Evaluate an index. The checker marks the indices that need a check.
    fn index(
        &mut self,
        element: ValueId,
        place: Option<PlaceId>,
        write: bool,
        code: &mut Vec<Step>,
    ) -> Temp {
        let Operation::Index {
            base,
            index,
            checked,
        } = self.hir.values[element.index()].operation
        else {
            unreachable!("verified array index");
        };
        let span = self.hir.values[index.index()].span;
        let temp = self.value(index, code);
        let op = match self.hir.values[base.index()].ty {
            Type::Array(id) => {
                Op::Subscript(temp, checked.then_some(self.hir.arrays[id.index()].length))
            }
            Type::Simd { lanes } => Op::Subscript(temp, checked.then_some(u32::from(lanes))),
            Type::Buffer(_) => Op::BufferSubscript(place.expect("buffer storage"), temp),
            _ => unreachable!("verified index receiver"),
        };
        push(code, span, op);
        if let Some(loop_id) = self.active_parallel
            && matches!(self.hir.values[base.index()].ty, Type::Buffer(_))
            && let Some(place) = place
            && let Address::Global(global) = self.module.places[place.0].address
        {
            let ploop = &self.module.parallel_loops[loop_id];
            if ploop.claims.contains(&global) {
                push(
                    code,
                    span,
                    Op::ParallelClaim {
                        global,
                        index: temp,
                        iter: ploop.index,
                        write,
                    },
                );
            }
        }
        temp
    }

    fn analyze_parallel(
        &self,
        index: LocalId,
        body: FlowId,
        partition: Option<([DeclId; 3], u32)>,
    ) -> (Vec<FlowId>, Box<[LocalId]>, Box<[DeclId]>, Box<[DeclId]>) {
        let mut body_flows = Vec::new();
        let mut seen = HashSet::new();
        let mut stack = vec![body];
        let mut inner_locals = HashSet::new();
        inner_locals.insert(index);
        let mut writes = Vec::new();
        let mut roots = Vec::new();
        while let Some(id) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            body_flows.push(id);
            match self.hir.flows[id.index()].kind {
                Flow::ParallelEnd => continue,
                Flow::Bind(local, value, _) => {
                    inner_locals.insert(local);
                    roots.push(value);
                }
                Flow::Evaluate(value, _) | Flow::Return(Some(value), _) => roots.push(value),
                Flow::Assign { target, value, .. } => {
                    writes.push(target);
                    roots.extend([target, value]);
                }
                // Code generation drops a branch that is never taken.
                Flow::Branch { condition, yes, no } => {
                    if let Some(flag) = self.hir.known_bool(condition) {
                        stack.push(if flag { yes } else { no });
                        continue;
                    }
                    roots.push(condition);
                }
                Flow::Present { value, alias, .. } => {
                    inner_locals.insert(alias);
                    roots.push(value);
                }
                Flow::QueryNext { ref locals, .. } => {
                    for slot in locals.clone() {
                        inner_locals.insert(self.hir.local_lists[slot as usize]);
                    }
                }
                Flow::ParallelFor {
                    index: inner,
                    start,
                    end,
                    ..
                } => {
                    inner_locals.insert(inner);
                    roots.extend([start, end]);
                }
                _ => {}
            }
            for next in self.hir.flows[id.index()]
                .kind
                .successors()
                .into_iter()
                .flatten()
            {
                stack.push(next);
            }
        }
        let mut captures = Vec::new();
        let mut captured = HashSet::new();
        let mut vseen = HashSet::new();
        while let Some(vid) = roots.pop() {
            if !vseen.insert(vid) {
                continue;
            }
            match &self.hir.values[vid.index()].operation {
                Operation::Local(local) => {
                    if !inner_locals.contains(local) && captured.insert(*local) {
                        captures.push(*local);
                    }
                }
                Operation::Unary(Unary::BorrowMut, arg) => {
                    writes.push(*arg);
                    roots.push(*arg);
                }
                Operation::Field(a, _)
                | Operation::Unary(_, a)
                | Operation::Cast(a)
                | Operation::Repeat(a)
                | Operation::QueryIndex { entity: a, .. }
                | Operation::Print { input: a, .. } => roots.push(*a),
                Operation::Index { base, index: i, .. } => roots.extend([*base, *i]),
                Operation::Buffer { base, argument, .. } => {
                    roots.push(*base);
                    if let Some(arg) = argument {
                        roots.push(*arg);
                    }
                }
                Operation::Access(base, key) => {
                    roots.push(*base);
                    if let crate::ir::Key::Pair { target, .. } = key {
                        roots.push(*target);
                    }
                }
                Operation::Binary(_, a, b) => roots.extend([*a, *b]),
                Operation::ShortCircuit {
                    left,
                    right,
                    otherwise,
                    ..
                } => {
                    roots.extend([*left, *right]);
                    if let Some(other) = otherwise {
                        roots.push(*other);
                    }
                }
                Operation::QueryRows { index: Some(i), .. } => roots.push(*i),
                Operation::Record(fields) => {
                    for field in fields.clone() {
                        roots.push(self.hir.record_fields[field as usize].1);
                    }
                }
                Operation::Call(_, args)
                | Operation::Builtin(_, args)
                | Operation::String(args)
                | Operation::Array(args)
                | Operation::Simd(args)
                | Operation::Changed(args) => {
                    for arg in args.clone() {
                        roots.push(self.hir.operands[arg as usize]);
                    }
                }
                _ => {}
            }
        }
        let mut written = HashSet::new();
        for mut target in writes {
            loop {
                match self.hir.values[target.index()].operation {
                    Operation::Field(base, _) | Operation::Index { base, .. } => target = base,
                    Operation::Global(global) => {
                        written.insert(global);
                        break;
                    }
                    _ => break,
                }
            }
        }
        // Every access must agree, including reads mixed with direct writes.
        // A checked reverse map is a proof of exclusive ownership, provided
        // the map and its base are constant throughout this dispatch.
        let mut owners = HashMap::new();
        let mut claims = HashSet::new();
        for vid in vseen {
            let Operation::Index {
                base, index: idx, ..
            } = self.hir.values[vid.index()].operation
            else {
                continue;
            };
            let receiver = &self.hir.values[base.index()];
            let Operation::Global(global) = receiver.operation else {
                continue;
            };
            if !written.contains(&global) || !matches!(receiver.ty, Type::Buffer(_)) {
                continue;
            }
            if let Some(([rows, ends, dst], _)) = partition
                && global == dst
                && !written.contains(&rows)
                && !written.contains(&ends)
                && self.hir.partition_row(idx, rows, index)
            {
                continue;
            }
            let owner = match self.hir.values[idx.index()].operation {
                Operation::Local(l) if l == index => None,
                _ => match buffers::checked_owner(self.hir, idx, index) {
                    Some((map, key))
                        if !written.contains(&map)
                            && match key {
                                buffers::OwnerKey::Dense(base) => captured.contains(&base),
                                buffers::OwnerKey::Ranked {
                                    offsets,
                                    masks,
                                    lower,
                                    start,
                                } => {
                                    !written.contains(&offsets)
                                        && !written.contains(&masks)
                                        && captured.contains(&lower)
                                        && captured.contains(&start)
                                }
                            } =>
                    {
                        Some((map, key))
                    }
                    _ => {
                        claims.insert(global);
                        continue;
                    }
                },
            };
            if owners
                .insert(global, owner)
                .is_some_and(|prev| prev != owner)
            {
                claims.insert(global);
            }
        }
        let mut claims: Vec<_> = claims.into_iter().collect();
        let mut writes: Vec<_> = written.into_iter().collect();
        writes.sort_by_key(|g| g.index());
        captures.sort_by_key(|l| l.index());
        claims.sort_by_key(|g| g.index());
        (
            body_flows,
            captures.into_boxed_slice(),
            claims.into_boxed_slice(),
            writes.into_boxed_slice(),
        )
    }

    fn add_place(&mut self, id: ValueId, address: Address) -> PlaceId {
        let ty = self.hir.values[id.index()].ty;
        let place = PlaceId(self.module.places.len());
        self.module.places.push(Place {
            address,
            origin: id,
            span: self.hir.values[id.index()].span,
            ty,
            align: self.module.layouts.get(ty).align,
        });
        self.place_ids[id.index()] = Some(place);
        place
    }

    fn value(&mut self, mut id: ValueId, code: &mut Vec<Step>) -> Temp {
        // The frontend accepts long left-associative expressions without
        // nesting them on the call stack. Preserve that property here.
        let mark = self.spine.len();
        loop {
            let value = &self.hir.values[id.index()];
            let child = match value.operation {
                Operation::Binary(_, first, _) | Operation::Cast(first) => first,
                Operation::ShortCircuit {
                    left,
                    right,
                    evaluate_right_on,
                    otherwise,
                } => {
                    if let Some(flag) = self.hir.known_bool(left) {
                        id = if flag == evaluate_right_on {
                            right
                        } else {
                            otherwise.unwrap_or(left)
                        };
                        continue;
                    }
                    left
                }
                Operation::Field(base, _) if matches!(value.place, crate::ir::Place::Owned) => base,
                _ => break,
            };
            self.spine.push(id);
            id = child;
        }
        let mut result = self.value_step(id, None, code);
        while self.spine.len() > mark {
            let parent = self.spine.pop().unwrap();
            result = self.value_step(parent, Some(result), code);
        }
        result
    }

    fn value_region(&mut self, value: ValueId) -> (std::ops::Range<usize>, Temp) {
        let mut steps = Vec::new();
        let result = self.value(value, &mut steps);
        let start = self.module.steps.len();
        self.module.steps.append(&mut steps);
        (start..self.module.steps.len(), result)
    }

    fn value_step(&mut self, id: ValueId, first: Option<Temp>, code: &mut Vec<Step>) -> Temp {
        let value = &self.hir.values[id.index()];
        match &value.operation {
            Operation::Builtin(Builtin::Copy, args) => {
                return self.value(self.hir.operands[args.start as usize], code);
            }
            Operation::String(parts) => {
                if let Some(part) = self.string_operand(parts.clone()) {
                    return self.value(part, code);
                }
            }
            _ => {}
        }
        let out = self.temp(value.ty);
        let span = value.span;
        let site = Site::Value(id);
        let guard = guards::for_site(self.hir, site);
        let op = match &value.operation {
            Operation::Literal(literal) => Op::Literal(out, literal.clone()),
            Operation::Default(field) => Op::Prepared(
                out,
                self.hir.fields[field.index()]
                    .prepared
                    .expect("prepared default"),
            ),
            Operation::Global(entity)
                if matches!(
                    self.hir.declaration_info[entity.index()].kind,
                    DeclarationKind::Entity
                ) =>
            {
                Op::Literal(out, Constant::Entity(*entity))
            }
            Operation::Global(global)
                if matches!(
                    self.hir.declaration_info[global.index()].kind,
                    DeclarationKind::Global { mutable: false }
                ) =>
            {
                Op::Prepared(
                    out,
                    self.hir.declarations[global.index()]
                        .initial_value
                        .expect("prepared constant"),
                )
            }
            Operation::Global(global)
                if matches!(
                    self.hir.declaration_info[global.index()].kind,
                    DeclarationKind::Derive
                ) =>
            {
                self.demand(*global);
                Op::Derived(out, *global, id)
            }
            Operation::Variant { state, index } => Op::State(out, *state, *index, id),
            Operation::Time { elapsed, since } => Op::Time(out, *elapsed, *since, id),
            Operation::Spent => Op::Spent(out, id),
            Operation::Changed(args) => {
                for arg in args.clone() {
                    let mut source = self.hir.operands[arg as usize];
                    while let Operation::Field(base, _) = self.hir.values[source.index()].operation
                    {
                        source = base;
                    }
                    if let Operation::Global(id) = self.hir.values[source.index()].operation
                        && matches!(
                            self.hir.declaration_info[id.index()].kind,
                            DeclarationKind::Derive
                        )
                    {
                        self.demand(id);
                    }
                }
                Op::Observe(out, id)
            }
            Operation::Local(_)
            | Operation::Global(_)
            | Operation::Field(_, _)
            | Operation::Index { .. }
                if matches!(value.place, crate::ir::Place::Addressable { .. }) =>
            {
                Op::Read {
                    out,
                    place: self.place(id, false, code),
                    old: false,
                }
            }
            Operation::Index { base, .. } => {
                let base = self.value(*base, code);
                let index = self.index(id, None, false, code);
                Op::TakeIndex(out, base, index)
            }
            Operation::Buffer { base, op, argument } => {
                let argument = argument.map(|arg| self.value(arg, code));
                Op::Buffer {
                    out,
                    base: self.place(*base, false, code),
                    op: *op,
                    argument,
                    site: id,
                }
            }
            Operation::Array(items) => {
                let items = self.arguments(items.clone(), code);
                Op::Array(out, items)
            }
            Operation::Simd(items) => {
                let items = self.arguments(items.clone(), code);
                Op::Simd(out, items)
            }
            Operation::Repeat(item) => Op::Repeat(out, self.value(*item, code)),
            Operation::Field(_, field) => {
                Op::TakeField(out, first.expect("lowered receiver"), *field)
            }
            Operation::Unary(op @ (Unary::Borrow | Unary::BorrowMut), input) => {
                self.module.references[out.0] = if *op == Unary::Borrow {
                    Storage::Shared
                } else {
                    Storage::Exclusive
                };
                Op::Borrow(out, self.place(*input, *op == Unary::BorrowMut, code), id)
            }
            Operation::Unary(op, input) => Op::Compute {
                out,
                scalar: Scalar::Unary(*op, self.value(*input, code)),
                guard,
                site,
            },
            Operation::Binary(op, _, b) => Op::Compute {
                out,
                scalar: Scalar::Binary(
                    *op,
                    first.expect("lowered left operand"),
                    self.value(*b, code),
                ),
                guard,
                site,
            },
            Operation::Cast(_) => Op::Compute {
                out,
                scalar: Scalar::Cast(first.expect("lowered cast operand")),
                guard,
                site,
            },
            Operation::ShortCircuit {
                right,
                evaluate_right_on,
                otherwise,
                ..
            } => {
                let left = first.expect("lowered condition");
                let (right, result) = self.value_region(*right);
                let otherwise = otherwise.map(|branch| self.value_region(branch));
                Op::ShortCircuit {
                    site: id,
                    out,
                    left,
                    on: *evaluate_right_on,
                    right,
                    result,
                    otherwise,
                }
            }
            Operation::QueryIndex { query, entity } => {
                Op::QueryIndex(out, query.index(), self.value(*entity, code), id)
            }
            Operation::QueryRows { query, index } => Op::QueryRows {
                out,
                query: *query,
                index: index.map(|index| self.value(index, code)),
                site: id,
            },
            Operation::Call(callee, args) => {
                self.demand(*callee);
                Op::Call(out, *callee, self.arguments(args.clone(), code), id)
            }
            Operation::Builtin(op, args) => {
                let mut args = args.clone().map(|arg| self.hir.operands[arg as usize]);
                let left = self.value(args.next().expect("builtin operand"), code);
                let right = args.next().map(|arg| self.value(arg, code));
                Op::Compute {
                    out,
                    scalar: Scalar::Builtin(
                        *op,
                        left,
                        right,
                        args.next().map(|arg| self.value(arg, code)),
                    ),
                    guard,
                    site,
                }
            }
            Operation::Print { input, newline } => {
                let (parts, interpolation) = self.print_parts(*input, code);
                Op::Print {
                    out,
                    parts,
                    site: id,
                    newline: *newline,
                    interpolation,
                }
            }
            Operation::String(parts) => {
                if let Some(literal) = self.static_text(parts.clone()) {
                    Op::Literal(out, Constant::String(literal))
                } else {
                    Op::Interpolate(out, self.arguments(parts.clone(), code))
                }
            }
            Operation::Spawn(_, entries) => {
                let mut payload = Vec::new();
                for (ordinal, index) in entries.clone().enumerate() {
                    let entry = self.hir.entries[index as usize];
                    self.entry(entry.key, entry.value, ordinal as u32, &mut payload, code);
                }
                self.command(site, Some(out), None, payload)
            }
            Operation::Add(entity, entry) => {
                let target = self.value(*entity, code);
                let mut payload = Vec::new();
                self.entry(entry.key, entry.value, 0, &mut payload, code);
                self.command(site, Some(out), Some(target), payload)
            }
            Operation::Remove(entity, key) => {
                let target = self.value(*entity, code);
                let mut payload = Vec::new();
                self.entry(*key, None, 0, &mut payload, code);
                self.command(site, Some(out), Some(target), payload)
            }
            Operation::Record(fields) => {
                let mut evaluated = Vec::with_capacity(fields.len());
                for index in fields.clone() {
                    let (field, value) = self.hir.record_fields[index as usize];
                    evaluated.push((field, self.value(value, code)));
                }
                let start = self.module.fields.len();
                self.module.fields.extend(evaluated);
                Op::Record(out, start..self.module.fields.len())
            }
            _ => unreachable!("native support excludes this operation"),
        };
        push(code, span, op);
        out
    }

    fn entry(
        &mut self,
        key: crate::ir::Key,
        value: Option<ValueId>,
        ordinal: u32,
        payload: &mut Vec<(Payload, Temp)>,
        code: &mut Vec<Step>,
    ) {
        let field = match key {
            crate::ir::Key::Component(component) => Payload::Component(component.index()),
            crate::ir::Key::Pair { relation, target } => {
                payload.push((Payload::Target(ordinal), self.value(target, code)));
                Payload::Pair(relation.index(), ordinal)
            }
        };
        if let Some(value) = value {
            payload.push((field, self.value(value, code)));
        }
    }

    fn command(
        &mut self,
        site: Site,
        out: Option<Temp>,
        target: Option<Temp>,
        payload: Vec<(Payload, Temp)>,
    ) -> Op {
        if self.noops.contains(&site) {
            debug_assert!(payload.is_empty());
            return Op::NoopCommand {
                site,
                out: out.expect("no-op command result"),
                target: target.expect("no-op command receiver"),
            };
        }
        let start = self.module.payloads.len();
        self.module.payloads.extend(payload);
        Op::Command {
            site,
            command: self.module.commands.sites[&site],
            out,
            target,
            payload: start..self.module.payloads.len(),
        }
    }

    fn print_parts(
        &mut self,
        input: ValueId,
        code: &mut Vec<Step>,
    ) -> (std::ops::Range<usize>, Option<Span>) {
        let argument = &self.hir.values[input.index()];
        let temp = if let Operation::String(parts) = &argument.operation {
            if let Some(text) = self.static_text(parts.clone()) {
                let temp = self.temp(Type::String);
                push(
                    code,
                    argument.span,
                    Op::Literal(temp, Constant::String(text)),
                );
                temp
            } else if let Some(part) = self.string_operand(parts.clone()) {
                self.value(part, code)
            } else {
                return (self.arguments(parts.clone(), code), Some(argument.span));
            }
        } else {
            self.value(input, code)
        };
        let start = self.module.args.len();
        self.module.args.push(temp);
        (start..start + 1, None)
    }

    fn string_operand(&self, parts: std::ops::Range<u32>) -> Option<ValueId> {
        let mut parts = parts
            .map(|index| self.hir.operands[index as usize])
            .filter(|value| match &self.hir.values[value.index()].operation {
                Operation::Literal(Constant::String(text)) => !text.is_empty(),
                Operation::String(parts) => !parts.is_empty(),
                _ => true,
            });
        let part = parts.next()?;
        (self.hir.values[part.index()].ty == Type::String && parts.next().is_none()).then_some(part)
    }

    fn static_text(&self, parts: std::ops::Range<u32>) -> Option<Box<str>> {
        let parts = parts.map(|index| {
            let id = self.hir.operands[index as usize];
            let ty = self.hir.values[id.index()].ty;
            match &self.hir.values[id.index()].operation {
                Operation::Literal(value) => Some((value, ty)),
                Operation::Global(id)
                    if matches!(
                        self.hir.declaration_info[id.index()].kind,
                        DeclarationKind::Global { mutable: false }
                    ) =>
                {
                    Some((
                        &self.hir.constants
                            [self.hir.declarations[id.index()].initial_value?.index()],
                        ty,
                    ))
                }
                _ => None,
            }
        });
        if parts.clone().any(|part| part.is_none()) {
            return None;
        }
        let mut text = String::new();
        for (part, ty) in parts.flatten() {
            crate::semantic::eval::append(self.hir, &mut text, part, ty)?;
        }
        Some(text.into_boxed_str())
    }

    fn arguments(
        &mut self,
        args: std::ops::Range<u32>,
        code: &mut Vec<Step>,
    ) -> std::ops::Range<usize> {
        let args: Vec<_> = args
            .map(|index| self.value(self.hir.operands[index as usize], code))
            .collect();
        let start = self.module.args.len();
        self.module.args.extend(args);
        start..self.module.args.len()
    }
}

pub(super) fn stable_local(local: &crate::ir::Local) -> bool {
    storage(local) == Storage::Value
        && matches!(
            local.place,
            crate::ir::Place::Addressable { mutable: false, .. }
        )
}

pub(super) fn storage(local: &crate::ir::Local) -> Storage {
    use crate::ir::Place;
    match local.origin {
        Origin::Parameter(PassMode::Shared) | Origin::Event(_) => Storage::Shared,
        Origin::Parameter(PassMode::Exclusive) => Storage::Exclusive,
        Origin::Presence(_) | Origin::Query(..) if matches!(local.ty, Type::Record(_)) => {
            match local.place {
                Place::Addressable { mutable: true, .. } | Place::Optional { mutable: true } => {
                    Storage::Exclusive
                }
                _ => Storage::Shared,
            }
        }
        _ => Storage::Value,
    }
}

// Constant text needs only its own glyphs. Changing text can combine every
// literal of the program with formatted numbers and names.
fn text_glyphs(hir: &Hir) -> Vec<char> {
    use crate::ir::{AccessMode, EffectKind, StaticKey};
    let Some(component) = hir.engine.as_ref().and_then(|e| e.text3d) else {
        return Vec::new();
    };
    if !crate::ir::Engine::can_have_component(hir, component) {
        return Vec::new();
    }
    let changes = hir
        .analysis
        .bodies
        .iter()
        .filter(|body| body.boundary.is_some())
        .flat_map(|body| hir.effects(body.effects.clone()))
        .any(|effect| match effect.kind {
            EffectKind::Structure(_) => true,
            EffectKind::Access(path, AccessMode::Write) => {
                hir.analysis.accesses[path.index()].root.resource() == Some(component)
            }
            _ => false,
        });
    let mut used = std::collections::BTreeSet::new();
    if changes {
        used.extend(' '..='~');
        let constants = hir.constants.iter();
        let literals = hir
            .values
            .iter()
            .filter_map(|value| match &value.operation {
                Operation::Literal(constant) => Some(constant),
                _ => None,
            });
        for constant in constants.chain(literals) {
            if let Constant::String(text) = constant {
                used.extend(text.chars());
            }
        }
    } else {
        for entry in &hir.initial_entries {
            if entry.key == StaticKey::Component(component)
                && let Some(value) = entry.value
                && let Constant::Record { fields, .. } = &hir.constants[value.index()]
                && let Constant::String(text) =
                    &hir.constants[hir.constant_fields[fields.start as usize].index()]
            {
                used.extend(text.chars());
            }
        }
    }
    used.into_iter().collect()
}

fn ui_icons(hir: &Hir) -> Option<(DeclId, [bool; 256])> {
    let component = hir.engine.as_ref()?.ui_icon?;
    if !crate::ir::Engine::can_have_component(hir, component) {
        return None;
    }
    let Type::Enum(names) =
        hir.fields[hir.declarations[component.index()].fields.start as usize].ty
    else {
        unreachable!("UiIcon.name is an enum");
    };
    let mut used = [false; 256];
    for value in hir
        .values
        .iter()
        .filter(|value| value.ty == Type::Enum(names))
    {
        match value.operation {
            Operation::Literal(Constant::Int(index)) => used[index as usize] = true,
            // A cast can construct a name without mentioning an enum variant.
            Operation::Cast(input) if hir.values[input.index()].ty != Type::Enum(names) => {
                return Some((names, [true; 256]));
            }
            _ => {}
        }
    }
    Some((names, used))
}

fn push(code: &mut Vec<Step>, span: Span, op: Op) {
    code.push(Step { span, op });
}

pub(super) fn assignment(op: Assign) -> Option<Binary> {
    Some(match op {
        Assign::Set => return None,
        Assign::Add => Binary::Add,
        Assign::Subtract => Binary::Subtract,
        Assign::Multiply => Binary::Multiply,
        Assign::Divide => Binary::Divide,
        Assign::Remainder => Binary::Remainder,
        Assign::BitAnd => Binary::BitAnd,
        Assign::BitOr => Binary::BitOr,
        Assign::BitXor => Binary::BitXor,
        Assign::Shl => Binary::Shl,
        Assign::Shr => Binary::Shr,
    })
}

#[derive(Clone, Copy)]
enum PathStep {
    Field(crate::ir::FieldId),
    Index,
}

/// Comparing and formatting can read stable owned values without touching
/// their reference counts. Scalar calls cannot mutate a caller's locals.
fn bind_views(module: &mut Module<'_>) {
    module.views.resize(module.temps.len(), false);
    for step in &module.steps {
        let args = match &step.op {
            Op::Interpolate(_, args) | Op::Print { parts: args, .. } => &module.args[args.clone()],
            Op::Compute {
                scalar: Scalar::Binary(Binary::Equal | Binary::NotEqual, left, right),
                ..
            } => {
                module.views[left.0] = viewable(module.ty(*left));
                module.views[right.0] = viewable(module.ty(*right));
                continue;
            }
            _ => continue,
        };
        for &arg in args {
            module.views[arg.0] = viewable(module.ty(arg));
        }
    }
    for step in &module.steps {
        let (out, stable) = match step.op {
            Op::Read { out, place, .. } if module.views[out.0] => (out, module.stable(place)),
            Op::Literal(out, _)
            | Op::Prepared(out, _)
            | Op::Derived(out, ..)
            | Op::TakeField(out, ..)
            | Op::TakeIndex(out, ..)
            | Op::Array(out, _)
            | Op::Repeat(out, _)
            | Op::Compute { out, .. }
            | Op::ShortCircuit { out, .. }
            | Op::Call(out, ..)
            | Op::Interpolate(out, _)
            | Op::Record(out, _) => (out, false),
            _ => continue,
        };
        module.views[out.0] = stable;
    }
}

pub(super) fn viewable(ty: Type) -> bool {
    matches!(ty, Type::String | Type::Record(_) | Type::Array(_))
}
