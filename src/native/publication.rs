//! Bind write notifications to concrete stores and publication stages to invocations.
use super::{ecs, low::*};
use crate::ir::{
    AccessMode, AccessRoot, Calculation, Clock, DeclarationKind, EffectKind, FieldId, LocalId,
    Match, Operation, Phase, Site, SlotKind, StaticKey, Structural, Trigger, Type,
};
use crate::source::Span;
use crate::syntax::ast::DeclId;
use std::collections::{BTreeMap, BTreeSet};

mod writes;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Signal {
    Derivation(usize),
    Reaction(usize),
    Version(usize),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Path {
    pub global: DeclId,
    pub fields: Vec<FieldId>,
}

impl Ord for Path {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.global
            .index()
            .cmp(&other.global.index())
            .then_with(|| {
                self.fields
                    .iter()
                    .map(|id| id.index())
                    .cmp(other.fields.iter().map(|id| id.index()))
            })
    }
}

impl PartialOrd for Path {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Path {
    fn overlaps(&self, fields: &[FieldId]) -> bool {
        fields.starts_with(&self.fields) || self.fields.starts_with(fields)
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Write {
    pub signal: Signal,
    /// Empty when every possible address writes this signal.
    pub compare: Vec<Path>,
    pub data: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum VersionWrite {
    Scan(usize),
    Point(LocalId),
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct DerivedReader {
    pub id: usize,
    pub fields: Vec<Vec<FieldId>>,
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Derivation {
    pub id: DeclId,
    pub span: Span,
    pub ty: Type,
    pub reads: bool,
    pub invalidated: bool,
    pub groups: Vec<(usize, Vec<FieldId>)>,
    pub parent: Option<usize>,
    pub readers: Vec<DerivedReader>,
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Cadence {
    pub period: u64,
    pub span: Span,
    pub clock: Clock,
    pub group: usize,
    pub rank: usize,
    pub activation: Activation,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(super) enum StateTest {
    Constant(bool),
    Variant {
        machine: usize,
        variant: u32,
        equal: bool,
    },
    Combine {
        left: usize,
        right: usize,
        all: bool,
    },
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Activation {
    pub tests: Vec<StateTest>,
    pub states: BTreeSet<usize>,
    pub exact: bool,
}

impl Activation {
    fn state_function(
        hir: &crate::ir::Hir,
        function: DeclId,
        verified: &mut BTreeMap<usize, Option<crate::ir::ValueId>>,
        locals: &mut BTreeMap<usize, crate::ir::ValueId>,
    ) -> Option<crate::ir::ValueId> {
        use crate::ir::{Flow, FlowId, ValueId};
        use crate::syntax::ast::Unary;
        enum Visit {
            Function(DeclId),
            Flow(DeclId, FlowId),
            Value(ValueId),
            Checked(DeclId, ValueId),
        }
        let mut pending = vec![Visit::Function(function)];
        while let Some(visit) = pending.pop() {
            match visit {
                Visit::Function(id) => {
                    if let Some(&result) = verified.get(&id.index()) {
                        result?;
                        continue;
                    }
                    // An unresolved entry also rejects recursion.
                    verified.insert(id.index(), None);
                    pending.push(Visit::Flow(id, hir.declarations[id.index()].root?));
                }
                Visit::Flow(id, flow) => match hir.flows[flow.index()].kind {
                    Flow::Bind(local, value, next) => {
                        locals.insert(local.index(), value);
                        pending.extend([Visit::Flow(id, next), Visit::Value(value)]);
                    }
                    Flow::Return(Some(value), _) => {
                        pending.extend([Visit::Checked(id, value), Visit::Value(value)]);
                    }
                    _ => return None,
                },
                Visit::Value(value) => {
                    if hir.known_bool(value).is_some() {
                        continue;
                    }
                    match hir.values[value.index()].operation {
                        Operation::Variant { .. } => {}
                        Operation::Local(local) => {
                            locals.get(&local.index())?;
                        }
                        Operation::Unary(Unary::Not, operand) => {
                            pending.push(Visit::Value(operand));
                        }
                        Operation::ShortCircuit { left, right, .. } => {
                            pending.extend([Visit::Value(right), Visit::Value(left)]);
                        }
                        Operation::Call(id, ref args) if args.is_empty() => {
                            pending.push(Visit::Function(id));
                        }
                        _ => return None,
                    }
                }
                Visit::Checked(id, value) => {
                    verified.insert(id.index(), Some(value));
                }
            }
        }
        verified[&function.index()]
    }

    fn for_condition(hir: &crate::ir::Hir, condition: Option<crate::ir::ValueId>) -> Self {
        use crate::syntax::ast::Unary;
        enum Visit {
            Value(crate::ir::ValueId, bool),
            Combine(bool),
            RememberCall(DeclId, bool),
            RememberLocal(crate::ir::LocalId, bool),
        }
        let Some(root) = condition else {
            return Self {
                tests: vec![StateTest::Constant(true)],
                states: BTreeSet::new(),
                exact: true,
            };
        };
        let mut pending = vec![Visit::Value(root, true)];
        let mut tests = Vec::new();
        let mut states = BTreeSet::new();
        let mut results = Vec::new();
        let mut state_functions = BTreeMap::new();
        let mut state_calls = BTreeMap::new();
        let mut state_locals = BTreeMap::new();
        let mut local_tests = BTreeMap::new();
        let mut exact = true;
        while let Some(visit) = pending.pop() {
            let test = match visit {
                Visit::Value(value, on) => {
                    if let Some(flag) = hir.known_bool(value) {
                        StateTest::Constant(flag == on)
                    } else {
                        match hir.values[value.index()].operation {
                            Operation::Variant { state, index } => {
                                states.insert(state.index());
                                StateTest::Variant {
                                    machine: state.index(),
                                    variant: index,
                                    equal: on,
                                }
                            }
                            Operation::Call(function, ref arguments) if arguments.is_empty() => {
                                if let Some(&test) = state_calls.get(&(function.index(), on)) {
                                    results.push(test);
                                    continue;
                                }
                                if let Some(body) = Self::state_function(
                                    hir,
                                    function,
                                    &mut state_functions,
                                    &mut state_locals,
                                ) {
                                    pending.push(Visit::RememberCall(function, on));
                                    pending.push(Visit::Value(body, on));
                                    continue;
                                }
                                exact = false;
                                StateTest::Constant(true)
                            }
                            Operation::Local(local) => {
                                if let Some(&test) = local_tests.get(&(local.index(), on)) {
                                    results.push(test);
                                    continue;
                                }
                                if let Some(&value) = state_locals.get(&local.index()) {
                                    pending.push(Visit::RememberLocal(local, on));
                                    pending.push(Visit::Value(value, on));
                                    continue;
                                }
                                exact = false;
                                StateTest::Constant(true)
                            }
                            Operation::Unary(Unary::Not, value) => {
                                pending.push(Visit::Value(value, !on));
                                continue;
                            }
                            Operation::ShortCircuit {
                                left,
                                right,
                                evaluate_right_on,
                            } => {
                                pending.push(Visit::Combine(evaluate_right_on == on));
                                pending.push(Visit::Value(right, on));
                                pending.push(Visit::Value(left, on));
                                continue;
                            }
                            // Non-state predicates are evaluated at the work's deadline.
                            _ => {
                                exact = false;
                                StateTest::Constant(true)
                            }
                        }
                    }
                }
                Visit::Combine(all) => {
                    let right = results.pop().unwrap();
                    let left = results.pop().unwrap();
                    StateTest::Combine { left, right, all }
                }
                Visit::RememberCall(function, on) => {
                    state_calls.insert((function.index(), on), *results.last().unwrap());
                    continue;
                }
                Visit::RememberLocal(local, on) => {
                    local_tests.insert((local.index(), on), *results.last().unwrap());
                    continue;
                }
            };
            results.push(tests.len());
            tests.push(test);
        }
        Self {
            tests,
            states,
            exact,
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct CadenceGroup {
    pub clock: Clock,
    pub timers: Vec<DeclId>,
    pub phase: Option<DeclId>,
}

#[derive(Clone, Default, Debug, Eq, PartialEq)]
pub(super) struct Stages {
    pub structure: bool,
    pub transitions: bool,
    pub events: Vec<usize>,
    pub derives: Vec<usize>,
    pub changes: bool,
    pub structure_derives: Vec<usize>,
    pub groups: Vec<usize>,
}

#[derive(Default, Debug, Eq, PartialEq)]
pub(super) struct Plan {
    pub stages: Vec<Stages>,
    pub guard_publishes: Vec<bool>,
    pub guard_commands: Vec<bool>,
    pub initial: Stages,
    pub transition: Stages,
    pub machines: BTreeSet<usize>,
    pub cascading_hooks: BTreeMap<usize, Span>,
    pub events: BTreeMap<usize, Vec<DeclId>>,
    pub handlers: BTreeMap<usize, (DeclId, LocalId, Span)>,
    pub row_guards: BTreeMap<usize, usize>,
    pub derives: BTreeMap<usize, Derivation>,
    pub state_derives: BTreeMap<usize, BTreeSet<usize>>,
    pub frame_delta: Stages,
    pub cycle_checks: BTreeSet<usize>,
    pub timers: BTreeMap<usize, Cadence>,
    pub cadence_groups: Vec<CadenceGroup>,
    pub slot_groups: BTreeMap<u32, usize>,
    pub phase_groups: BTreeMap<usize, usize>,
    pub state_timers: BTreeMap<usize, Vec<usize>>,
    pub time_delta: bool,
    pub time_elapsed: bool,
    pub tick_period: u64,
    pub max_transition_waves: u32,
    pub reactions: BTreeMap<usize, Vec<usize>>,
    pub group_owners: Vec<usize>,
    pub ready_slots: BTreeMap<usize, u32>,
    pub ready_activation: BTreeMap<usize, Activation>,
    pub state_reactions: BTreeMap<usize, Vec<usize>>,
    pub feedback: BTreeSet<usize>,
    pub changed: BTreeMap<usize, usize>,
    pub changed_scans: BTreeMap<usize, Vec<usize>>,
    pub changed_pair_scans: BTreeSet<usize>,
    pub versioned_pairs: BTreeSet<usize>,
    pub versioned: BTreeSet<usize>,
    pub addressed_versions: BTreeSet<usize>,
    pub bound_version_writes: BTreeMap<(usize, usize), VersionWrite>,
    pub point_version_locals: BTreeSet<u32>,
    pub point_version_components: BTreeSet<usize>,
    pub scan_version_columns: BTreeMap<usize, BTreeSet<usize>>,
    pub change_queries: BTreeMap<usize, Vec<usize>>,
    pub writes: BTreeMap<usize, Vec<Write>>,
    pub global_groups: BTreeSet<usize>,
}

impl Plan {
    pub fn activation_handles_condition(&self, work: usize) -> bool {
        self.timers
            .get(&work)
            .is_some_and(|timer| timer.activation.exact)
            || self
                .ready_activation
                .get(&work)
                .is_some_and(|activation| activation.exact)
    }

    pub fn for_work(&self, schedule: &ecs::Schedule<'_>, work: DeclId) -> &Stages {
        &self.stages[schedule
            .publication(ecs::WorkId(work))
            .expect("publication owner")
            .0]
    }

    pub fn bind(ecs: &ecs::Module<'_>, module: &Module<'_>) -> Self {
        let hir = ecs.hir;
        let mut plan = Self {
            tick_period: hir.analysis.defaults.tick_period_ns,
            max_transition_waves: hir.analysis.defaults.max_transition_waves,
            stages: vec![Stages::default(); ecs.schedule.points.len()],
            guard_publishes: vec![false; hir.declarations.len()],
            guard_commands: vec![false; hir.declarations.len()],
            ..Self::default()
        };
        for (index, function) in module.functions.iter().enumerate() {
            if let Some(function) = function {
                let id = DeclId::from_index(index);
                if matches!(hir.declaration_info[index].kind, DeclarationKind::Derive) {
                    plan.derives.insert(
                        index,
                        Derivation {
                            id,
                            span: hir.declaration_info[index].span,
                            ty: function.result,
                            reads: false,
                            invalidated: false,
                            groups: Vec::new(),
                            parent: None,
                            readers: Vec::new(),
                        },
                    );
                }
            }
        }
        for (index, function) in module.functions.iter().enumerate() {
            if let Some(function) = function
                && hir.declarations[index].query.is_some()
                && function.expression.is_some()
            {
                plan.row_guards.insert(function.scans.start, index);
            }
        }
        plan.bind_cadences(hir);
        for &(event, handler) in &hir.analysis.event_routes {
            let Some(Trigger::Event(_, local)) = hir.declarations[handler.index()].trigger else {
                unreachable!("verified event route");
            };
            plan.handlers.insert(
                handler.index(),
                (event, local, hir.declaration_info[handler.index()].span),
            );
        }
        let emitted_events: BTreeSet<_> = module
            .steps
            .iter()
            .filter_map(|step| match step.op {
                Op::Emit(event, _) => Some(event.index()),
                _ => None,
            })
            .collect();
        for &(event, handler) in &hir.analysis.event_routes {
            if emitted_events.contains(&event.index()) {
                plan.events.entry(event.index()).or_default().push(handler);
            }
        }
        // Conditions share the regular expression lowering. Associate calls in
        // their temporary ranges with the guard, including short-circuit arms.
        let mut guards = vec![None; module.temps.len()];
        for (index, function) in module.functions.iter().enumerate() {
            if let Some(expression) = function.as_ref().and_then(|f| f.expression.as_ref())
                && hir.declarations[index].condition.is_some()
            {
                guards[expression.temps.clone()].fill(Some(index));
            }
        }
        let subscriptions: BTreeMap<_, _> = hir
            .analysis
            .subscriptions
            .iter()
            .map(|sub| (sub.site.index(), sub))
            .collect();
        let mut watched = BTreeSet::new();
        let mut emitted_commands = std::collections::HashSet::new();
        for step in &module.steps {
            match step.op {
                Op::Observe(_, id) => {
                    if let Operation::Changed(ref range) = hir.values[id.index()].operation {
                        let group = plan.changed.len();
                        plan.changed.insert(id.index(), group);
                        let first = hir.operands[range.start as usize];
                        let owner = subscriptions[&first.index()].consumer.index();
                        plan.reactions.entry(owner).or_default().push(group);
                        plan.group_owners.push(owner);
                        for arg in range.clone() {
                            let source = hir.operands[arg as usize];
                            let sub = subscriptions[&source.index()];
                            let access = &hir.analysis.accesses[sub.access.index()];
                            let AccessRoot::Global(global) = access.root else {
                                unreachable!("validated subscription");
                            };
                            match hir.declaration_info[global.index()].kind {
                                DeclarationKind::Derive => {
                                    let entry = (group, access.fields.to_vec());
                                    let groups =
                                        &mut plan.derives.get_mut(&global.index()).unwrap().groups;
                                    if !groups.contains(&entry) {
                                        groups.push(entry);
                                    }
                                }
                                DeclarationKind::Global { mutable: true } => {
                                    plan.global_groups.insert(group);
                                    watched.insert((
                                        Path {
                                            global,
                                            fields: access.fields.to_vec(),
                                        },
                                        Signal::Reaction(group),
                                    ));
                                }
                                _ => {}
                            }
                        }
                    }
                }
                Op::Command { site, out, .. } => {
                    emitted_commands.insert(site);
                    if let Some(guard) = out.and_then(|out| guards[out.0]) {
                        plan.guard_publishes[guard] = true;
                        plan.guard_commands[guard] = true;
                    }
                }
                Op::Transition(machine, _) => {
                    plan.machines.insert(machine.index());
                }
                Op::Call(out, callee, ..) => {
                    if let Some(guard) = guards[out.0] {
                        plan.guard_commands[guard] |= ecs
                            .effects(callee)
                            .any(|kind| matches!(kind, EffectKind::Structure(_)));
                        plan.guard_publishes[guard] |= ecs.effects(callee).any(|kind| {
                            matches!(
                                kind,
                                EffectKind::Transition(..)
                                    | EffectKind::Emit(_)
                                    | EffectKind::ChangedQuery(_)
                                    | EffectKind::Stop
                                    | EffectKind::Access(_, AccessMode::Write)
                            )
                        });
                        plan.guard_publishes[guard] |= plan.guard_commands[guard];
                    }
                }
                Op::Derived(_, id, _) => plan.derives.get_mut(&id.index()).unwrap().reads = true,
                Op::Time(_, elapsed, _) => {
                    if elapsed {
                        plan.time_elapsed = true;
                    } else {
                        plan.time_delta = true;
                    }
                }
                _ => {}
            }
        }
        for (slot, work) in ecs.schedule.scheduled_work() {
            if matches!(hir.analysis.slots[slot.index()].kind, SlotKind::Work(_))
                && (plan
                    .handlers
                    .get(&work.index())
                    .is_some_and(|(event, _, _)| plan.events.contains_key(&event.index()))
                    || plan.reactions.contains_key(&work.index()))
            {
                plan.ready_slots.insert(work.index(), slot.index() as u32);
                let index = work.index();
                if plan.reactions.contains_key(&index) && !plan.handlers.contains_key(&index) {
                    let activation =
                        Activation::for_condition(hir, hir.declarations[index].condition);
                    if !activation.states.is_empty() {
                        for &state in &activation.states {
                            if plan.machines.contains(&state) {
                                plan.state_reactions.entry(state).or_default().push(index);
                            }
                        }
                        plan.ready_activation.insert(index, activation);
                    }
                }
            }
        }
        let mut change_queries = BTreeSet::new();
        for (scan, info) in module.scans.iter().enumerate() {
            let mut types = Vec::new();
            for raw in hir.queries[info.query.index()].terms.clone() {
                let term = hir.terms[raw as usize];
                if term.filter != crate::syntax::ast::Filter::Changed {
                    continue;
                }
                match term.selector {
                    Match::Component(data) => insert(&mut types, data.index()),
                    Match::Pair { relation, .. } => {
                        plan.versioned_pairs.insert(relation.index());
                        plan.changed_pair_scans.insert(scan);
                    }
                    Match::Source => unreachable!("changed source"),
                }
                change_queries.insert(info.query.index());
            }
            if !types.is_empty() {
                plan.versioned.extend(types.iter().copied());
                plan.changed_scans.insert(scan, types);
            }
        }
        for &(work, query) in &hir.analysis.changed_consumers {
            if change_queries.contains(&query.index()) {
                plan.change_queries
                    .entry(work.index())
                    .or_default()
                    .push(query.index());
            }
        }
        let (mut data_writes, membership) = plan.bind_derivations(hir, &mut watched);
        for &data in plan.versioned.iter().chain(&plan.versioned_pairs) {
            data_writes.insert((
                Path {
                    global: DeclId::from_index(data),
                    fields: Vec::new(),
                },
                Signal::Version(data),
            ));
        }
        let mut by_global = vec![Vec::new(); hir.declarations.len()];
        for (path, signal) in &watched {
            by_global[path.global.index()].push((path, *signal));
        }
        let mut by_data = vec![Vec::new(); hir.declarations.len()];
        for (path, signal) in &data_writes {
            by_data[path.global.index()].push((path, *signal));
        }
        let stages = |id| {
            let mut stages = Stages::default();
            let invalidate_structure = |stages: &mut Stages, resource: usize| {
                stages.changes |=
                    plan.versioned.contains(&resource) || plan.versioned_pairs.contains(&resource);
                for &id in &membership[resource] {
                    insert(&mut stages.structure_derives, id);
                    stages.include(Signal::Derivation(id));
                }
            };
            for effect in ecs.body_effects(id) {
                match effect.kind {
                    EffectKind::Structure(kind) if emitted_commands.contains(&effect.site) => {
                        stages.structure = true;
                        match kind {
                            Structural::Add(access) | Structural::Remove(access) => {
                                if let Some(id) =
                                    hir.analysis.accesses[access.index()].root.resource()
                                {
                                    invalidate_structure(&mut stages, id.index());
                                }
                            }
                            Structural::Despawn(_) => {
                                for targets in &membership {
                                    for &id in targets {
                                        insert(&mut stages.structure_derives, id);
                                        stages.include(Signal::Derivation(id));
                                    }
                                }
                            }
                            Structural::Reserve(prefab) => {
                                for raw in hir.declarations[prefab.index()].initial_entries.clone()
                                {
                                    let (StaticKey::Component(id) | StaticKey::Pair(id, _)) =
                                        hir.initial_entries[raw as usize].key;
                                    invalidate_structure(&mut stages, id.index());
                                }
                                if let Site::Value(site) = effect.site
                                    && let Operation::Spawn(_, entries) =
                                        &hir.values[site.index()].operation
                                {
                                    for raw in entries.clone() {
                                        let id = match hir.entries[raw as usize].key {
                                            crate::ir::Key::Component(id)
                                            | crate::ir::Key::Pair { relation: id, .. } => id,
                                        };
                                        invalidate_structure(&mut stages, id.index());
                                    }
                                }
                            }
                        }
                    }
                    EffectKind::Transition(state, _) => {
                        stages.transitions = true;
                        if let Some(derives) = plan.state_derives.get(&state.index()) {
                            for &id in derives {
                                stages.include(Signal::Derivation(id));
                            }
                        }
                    }
                    EffectKind::Emit(event) if plan.events.contains_key(&event.index()) => {
                        insert(&mut stages.events, event.index());
                    }
                    EffectKind::Access(access, AccessMode::Write) => {
                        let access = &hir.analysis.accesses[access.index()];
                        let routes = match access.root {
                            AccessRoot::Global(id) => &by_global[id.index()],
                            AccessRoot::Data { data, .. } => &by_data[data.index()],
                            _ => continue,
                        };
                        for &(path, signal) in routes {
                            if path.overlaps(&access.fields) {
                                stages.include(signal);
                            }
                        }
                    }
                    _ => {}
                }
            }
            stages
        };
        for (index, point) in ecs.schedule.points.iter().enumerate() {
            let bound = stages(point.producer.0);
            plan.stages[index] = bound;
        }
        for &id in &hir.analysis.initial_hooks {
            plan.initial
                .merge_observers(plan.for_work(&ecs.schedule, id).clone());
        }
        for route in &hir.analysis.hook_routes {
            let stages = plan.for_work(&ecs.schedule, route.hook).clone();
            if stages.transitions && !plan.machines.is_empty() {
                plan.cascading_hooks.insert(
                    route.hook.index(),
                    hir.declaration_info[route.hook.index()].span,
                );
            }
            plan.transition.merge_observers(stages);
        }
        plan.feedback
            .extend(hir.analysis.dynamic_feedback.iter().map(|id| id.index()));
        if !watched.is_empty() || !data_writes.is_empty() {
            plan.bind_writes(hir, module, &by_global, &by_data);
            if module.commands.migrates() && !plan.versioned.is_empty() {
                plan.bind_version_writes(module, hir.locals.len());
            }
        }
        plan
    }

    fn bind_version_writes(&mut self, module: &Module<'_>, locals: usize) {
        use super::world::Binding;
        let mut bindings = vec![None; locals];
        for (scan, info) in module.scans.iter().enumerate() {
            for &(local, binding) in &info.bindings {
                if let Binding::Column(component) = binding {
                    bindings[local.index()] = Some((VersionWrite::Scan(scan), component.index()));
                }
            }
        }
        for block in &module.blocks {
            if let Exit::Present { input, alias, .. } = block.exit
                && let Type::Record(component) = module.local_types[alias.index()]
                && self.versioned.contains(&component.index())
            {
                let route = match input {
                    Presence::Dynamic(_) => VersionWrite::Point(alias),
                    Presence::Scan { scan, .. } => VersionWrite::Scan(scan),
                    _ => continue,
                };
                bindings[alias.index()] = Some((route, component.index()));
            }
        }
        for (&place, writes) in &self.writes {
            for write in writes {
                let Signal::Version(resource) = write.signal else {
                    continue;
                };
                let mut base = place;
                let binding = loop {
                    match module.places[base].address {
                        Address::Field(place, _) => base = place.0,
                        Address::Local(local) => break bindings[local.index()],
                        Address::Global(_) => break None,
                    }
                };
                if let Some((route, component)) = binding
                    && resource == component
                {
                    self.bound_version_writes.insert((place, resource), route);
                    match route {
                        VersionWrite::Scan(scan) => {
                            self.scan_version_columns
                                .entry(scan)
                                .or_default()
                                .insert(resource);
                        }
                        VersionWrite::Point(local) => {
                            self.point_version_locals.insert(local.0);
                            self.point_version_components.insert(resource);
                        }
                    }
                } else if self.versioned.contains(&resource) {
                    self.addressed_versions.insert(resource);
                }
            }
        }
    }

    fn bind_derivations(
        &mut self,
        hir: &crate::ir::Hir,
        watched: &mut BTreeSet<(Path, Signal)>,
    ) -> (BTreeSet<(Path, Signal)>, Vec<BTreeSet<usize>>) {
        enum Source {
            Global(Path),
            Data(Path, bool),
            State(usize),
            FrameDelta,
        }
        let mut next = vec![Vec::new(); hir.declarations.len()];
        let mut sources = Vec::new();
        for dependency in &hir.analysis.dependencies {
            let Calculation::Global(id) = dependency.calculation else {
                continue;
            };
            let id = id.index();
            let derive = &self.derives[&id];
            if !derive.reads && derive.groups.is_empty() {
                continue;
            }
            match hir.analysis.effects[dependency.effect.index()].kind {
                EffectKind::Access(access, mode @ (AccessMode::Read | AccessMode::Presence)) => {
                    let access = &hir.analysis.accesses[access.index()];
                    let path = |global| Path {
                        global,
                        fields: access.fields.to_vec(),
                    };
                    match access.root {
                        AccessRoot::Global(global) => {
                            match hir.declaration_info[global.index()].kind {
                                DeclarationKind::Global { mutable: true } => {
                                    sources.push((Source::Global(path(global)), id))
                                }
                                DeclarationKind::Derive => next[global.index()].push(id),
                                _ => {}
                            }
                        }
                        AccessRoot::Data { data, .. } => {
                            sources.push((Source::Data(path(data), mode == AccessMode::Read), id));
                        }
                        _ => {}
                    }
                }
                EffectKind::Scan(query) => {
                    for raw in hir.queries[query.index()].terms.clone() {
                        let resource = match hir.terms[raw as usize].selector {
                            Match::Component(data) | Match::Pair { relation: data, .. } => data,
                            Match::Source => continue,
                        };
                        sources.push((
                            Source::Data(
                                Path {
                                    global: resource,
                                    fields: Vec::new(),
                                },
                                false,
                            ),
                            id,
                        ));
                    }
                }
                EffectKind::State(state) if self.machines.contains(&state.index()) => {
                    sources.push((Source::State(state.index()), id));
                }
                EffectKind::Time { elapsed: false } => sources.push((Source::FrameDelta, id)),
                _ => {}
            }
        }
        self.cycle_checks.extend(
            hir.analysis
                .dynamic_cycles
                .iter()
                .filter_map(|calculation| match calculation {
                    Calculation::Global(id) => Some(id.index()),
                    _ => None,
                }),
        );
        let mut data_writes = BTreeSet::new();
        let mut membership = vec![BTreeSet::new(); hir.declarations.len()];
        let mut seen = BTreeSet::new();
        let mut pending = Vec::new();
        for (source, start) in sources {
            seen.clear();
            pending.push(start);
            while let Some(id) = pending.pop() {
                if seen.insert(id) {
                    self.derives.get_mut(&id).unwrap().invalidated = true;
                    match &source {
                        Source::Global(path) => {
                            watched.insert((path.clone(), Signal::Derivation(id)));
                        }
                        Source::Data(path, read) => {
                            membership[path.global.index()].insert(id);
                            if *read {
                                data_writes.insert((path.clone(), Signal::Derivation(id)));
                            }
                        }
                        Source::State(resource) => {
                            self.state_derives.entry(*resource).or_default().insert(id);
                        }
                        Source::FrameDelta => self.frame_delta.include(Signal::Derivation(id)),
                    }
                    pending.extend_from_slice(&next[id]);
                }
            }
        }
        self.bind_fixed_derived_readers(hir);
        (data_writes, membership)
    }

    fn bind_fixed_derived_readers(&mut self, hir: &crate::ir::Hir) {
        let mut fixed = BTreeMap::<usize, (usize, Vec<Vec<FieldId>>)>::new();
        let mut excluded = self.cycle_checks.clone();
        for dependency in &hir.analysis.dependencies {
            let Calculation::Global(owner) = dependency.calculation else {
                continue;
            };
            let owner = owner.index();
            if !self.derives.get(&owner).is_some_and(|derive| {
                derive.invalidated && (derive.reads || !derive.groups.is_empty())
            }) {
                continue;
            }
            let effect = hir.analysis.effects[dependency.effect.index()];
            if !dependency.dynamic
                && let EffectKind::Access(access, AccessMode::Read) = effect.kind
            {
                let access = &hir.analysis.accesses[access.index()];
                if let AccessRoot::Global(parent) = access.root {
                    match hir.declaration_info[parent.index()].kind {
                        DeclarationKind::Global { mutable: false } => continue,
                        DeclarationKind::Derive => {
                            let parent = parent.index();
                            let (previous, fields) =
                                fixed.entry(owner).or_insert_with(|| (parent, Vec::new()));
                            if *previous == parent {
                                let path = access.fields.to_vec();
                                if !fields.iter().any(|field| path.starts_with(field)) {
                                    fields.retain(|field| !field.starts_with(&path));
                                    fields.push(path);
                                }
                                continue;
                            }
                        }
                        _ => {}
                    }
                }
            }
            // Checking one unconditional parent keeps evaluation order and
            // leaves branches or mixed inputs to the calculation itself.
            excluded.insert(owner);
        }
        for (owner, (parent, fields)) in fixed {
            if excluded.contains(&owner) || self.cycle_checks.contains(&parent) {
                continue;
            }
            self.derives.get_mut(&owner).unwrap().parent = Some(parent);
            self.derives
                .get_mut(&parent)
                .unwrap()
                .readers
                .push(DerivedReader { id: owner, fields });
        }
    }

    fn bind_cadences(&mut self, hir: &crate::ir::Hir) {
        for (index, slot) in hir.analysis.slots.iter().enumerate() {
            if let SlotKind::CadenceGroup(clock) = slot.kind {
                let members =
                    &hir.analysis.members[slot.members.start as usize..slot.members.end as usize];
                let group = self.add_cadence_group(hir, clock, members, None);
                self.slot_groups.insert(index as u32, group);
            }
        }
        for phase in &hir.analysis.phases {
            if let Phase::Custom(id) = phase.phase
                && let Some(cadence) = hir.analysis.cadences[id.index()]
            {
                let group = self.add_cadence_group(hir, cadence.clock, &[id], Some(id));
                self.phase_groups.insert(id.index(), group);
            }
        }
    }

    fn add_cadence_group(
        &mut self,
        hir: &crate::ir::Hir,
        clock: Clock,
        members: &[DeclId],
        phase: Option<DeclId>,
    ) -> usize {
        let group = self.cadence_groups.len();
        for (rank, &id) in members.iter().enumerate() {
            let index = id.index();
            let period = hir.declarations[index].period.unwrap();
            self.timers.insert(
                index,
                Cadence {
                    period: hir.analysis.cadences[index].unwrap().period_ns,
                    span: hir.values[period.index()].span,
                    clock,
                    group,
                    rank,
                    activation: Activation::for_condition(hir, hir.declarations[index].condition),
                },
            );
        }
        for id in members {
            for &state in &self.timers[&id.index()].activation.states {
                self.state_timers.entry(state).or_default().push(id.index());
            }
        }
        self.cadence_groups.push(CadenceGroup {
            clock,
            timers: members.to_vec(),
            phase,
        });
        group
    }
}

fn insert<T: Ord>(set: &mut Vec<T>, value: T) {
    if let Err(at) = set.binary_search(&value) {
        set.insert(at, value);
    }
}

impl Stages {
    fn include(&mut self, signal: Signal) {
        match signal {
            Signal::Derivation(id) => insert(&mut self.derives, id),
            Signal::Reaction(group) => {
                insert(&mut self.groups, group);
            }
            Signal::Version(_) => self.changes = true,
        }
    }

    pub fn merge_observers(&mut self, other: Self) {
        self.transitions |= other.transitions;
        self.changes |= other.changes;
        for event in other.events {
            insert(&mut self.events, event);
        }
        for id in other.derives {
            self.include(Signal::Derivation(id));
        }
        for group in other.groups {
            self.include(Signal::Reaction(group));
        }
    }
}
