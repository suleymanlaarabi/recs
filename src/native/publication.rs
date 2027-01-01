//! Bind write notifications to concrete stores and publication stages to invocations.
use super::{ecs, low::*};
use crate::ir::{
    AccessMode, AccessRoot, Calculation, DeclarationKind, EffectKind, FieldId, Known, LocalId,
    Match, Operation, Phase, Site, SlotKind, StaticKey, Structural, Subscription, Trigger, Type,
    ValueId, Work,
};
use crate::source::Span;
use crate::syntax::ast::DeclId;
use std::collections::{BTreeMap, BTreeSet};

mod projections;
mod subscriptions;
pub(super) mod writes;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Signal {
    Derivation(usize),
    DynamicDerivation(usize),
    Projection(usize),
    ProjectionRow {
        projection: usize,
        field: usize,
        resource: usize,
        target: Option<u64>,
    },
    RowSource {
        group: usize,
        source: usize,
        resource: Option<usize>,
    },
    Reaction(usize),
    Version(usize),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ProjectionWriteHandle {
    Static(u64),
    Dynamic(Temp),
    Local(LocalId),
    Pair { source: Temp, target: Temp },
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
pub(super) enum RowSourceRoot {
    Local(LocalId),
    Global(DeclId),
    Derived(DeclId),
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct RowSource {
    pub root: RowSourceRoot,
    pub ty: Type,
    pub fields: Vec<FieldId>,
    pub optional: bool,
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct RowGroup {
    pub index: usize,
    pub sources: Vec<RowSource>,
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Cadence {
    pub period: u64,
    pub span: Span,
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
    skippable: bool,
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
                        Operation::ShortCircuit {
                            left,
                            right,
                            otherwise,
                            ..
                        } => {
                            pending.extend(otherwise.map(Visit::Value));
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
                skippable: true,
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
        let mut skippable = true;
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
                                skippable = false;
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
                                skippable = false;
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
                                otherwise: None,
                            } => {
                                pending.push(Visit::Combine(evaluate_right_on == on));
                                pending.push(Visit::Value(right, on));
                                pending.push(Visit::Value(left, on));
                                continue;
                            }
                            Operation::Changed(_) => {
                                exact = false;
                                StateTest::Constant(true)
                            }
                            // Other predicates may have observable effects before a state test.
                            _ => {
                                exact = false;
                                skippable = false;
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
            skippable,
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct CadenceGroup {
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

/// Where each effect of a body is published.
struct WriteRoutes<'a> {
    emitted_commands: std::collections::HashSet<Site>,
    membership: Vec<BTreeSet<usize>>,
    entity_membership: BTreeSet<usize>,
    by_global: Vec<Vec<(&'a Path, Signal)>>,
    by_data: Vec<Vec<(&'a Path, Signal)>>,
}

struct DerivationWrites {
    data_writes: BTreeSet<(Path, Signal)>,
    membership: Vec<BTreeSet<usize>>,
    entity_membership: BTreeSet<usize>,
}

/// Change tracking and guards of one scan.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct ScanPlan {
    /// Components filtered by `changed`.
    pub changed: Vec<usize>,
    pub changed_pairs: bool,
    pub changed_projections: bool,
    /// Versioned components written through the scanned row.
    pub version_columns: BTreeSet<usize>,
    /// The row reaction that owns the scan.
    pub reaction: Option<usize>,
    /// The work whose condition runs once per row.
    pub guard: Option<usize>,
}

impl ScanPlan {
    pub fn tracked(&self) -> bool {
        !self.changed.is_empty()
    }

    pub fn writes_versions(&self) -> bool {
        !self.version_columns.is_empty()
    }

    pub fn filters_changes(&self) -> bool {
        self.tracked() || self.changed_pairs || self.changed_projections
    }
}

impl Plan {
    /// The versioned columns that a store through a scanned row marks, when
    /// nothing else observes the store.
    pub fn scan_marks(&self, place: usize) -> Option<Vec<(usize, usize)>> {
        self.writes
            .get(&place)?
            .iter()
            .map(|write| {
                let Signal::Version(resource) = write.signal else {
                    return None;
                };
                match self.bound_version_writes.get(&(place, resource)) {
                    Some(&VersionWrite::Scan(scan)) if write.compare.is_empty() => {
                        Some((scan, resource))
                    }
                    _ => None,
                }
            })
            .collect()
    }
}

/// How a projection field is invalidated and what it records.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct FieldPlan {
    /// Version of the selectable sources.
    pub route: Option<usize>,
    /// Version of the sources shared by every row.
    pub fixed_route: Option<usize>,
    /// The route also names the written address.
    pub point: bool,
    /// The row holds its own input version.
    pub row: bool,
    /// Reads are logged.
    pub logged: bool,
    /// Structural UI edits cannot change the value.
    pub isolated: bool,
    /// Some reads are excluded from the log.
    pub scoped: bool,
}

#[derive(Debug, Default, Eq, PartialEq)]
pub(super) struct RowReaction {
    pub groups: Vec<RowGroup>,
    /// Observations live in a hash index instead of one per entity slot.
    pub indexed: bool,
}

/// How one system, handler or hook runs and publishes.
#[derive(Debug, Default, Eq, PartialEq)]
pub(super) struct WorkPlan {
    pub timer: Option<Cadence>,
    /// The states that enable the work.
    pub activation: Option<Activation>,
    /// The handled event, its parameter and the handler name.
    pub handler: Option<(DeclId, LocalId, Span)>,
    /// Groups of observed sources. Row reactions keep theirs in `rows`.
    pub reaction: Option<Vec<usize>>,
    pub rows: Option<RowReaction>,
    /// The schedule slot of work that waits for an event or a change.
    pub slot: Option<u32>,
    /// The declaration of a hook that can start another transition.
    pub cascade: Option<Span>,
    pub change_queries: Vec<usize>,
    pub guard_publishes: bool,
    pub guard_commands: bool,
    /// The guard of an event handler has effects to publish.
    pub event_guard: bool,
}

#[derive(Default, Debug, Eq, PartialEq)]
pub(super) struct Plan {
    pub stages: Vec<Stages>,
    pub event_guard_stages: Stages,
    pub initial: Stages,
    pub transition: Stages,
    pub machines: BTreeSet<usize>,
    /// The variant that each state starts in.
    pub initial_states: BTreeMap<usize, u32>,
    pub events: BTreeMap<usize, Vec<DeclId>>,
    /// One entry per declaration.
    pub works: Vec<WorkPlan>,
    /// One entry per lowered scan.
    pub scans: Vec<ScanPlan>,
    pub projection_fields: BTreeMap<usize, FieldPlan>,
    pub derives: BTreeMap<usize, Derivation>,
    pub state_derives: BTreeMap<usize, BTreeSet<usize>>,
    pub state_projections: BTreeMap<usize, BTreeSet<usize>>,
    pub projection_delta: BTreeSet<usize>,
    pub projection_point_versions: BTreeSet<usize>,
    pub projection_write_handles: BTreeMap<usize, ProjectionWriteHandle>,
    pub projection_membership_components: BTreeSet<usize>,
    pub projection_membership_relations: BTreeSet<usize>,
    pub owned_projections: Vec<usize>,
    pub projection_cycles: BTreeSet<usize>,
    pub projection_derives: BTreeSet<usize>,
    pub projection_parameters: BTreeSet<u32>,
    pub projection_arguments: BTreeMap<usize, PlaceId>,
    pub dynamic_derives: BTreeSet<usize>,
    pub subscription_blocks: BTreeSet<usize>,
    pub subscription_reads: BTreeSet<usize>,
    pub subscription_read_exclusions: BTreeMap<usize, Vec<usize>>,
    pub dynamic_read_steps: BTreeSet<usize>,
    pub frame_delta: Stages,
    pub cycle_checks: BTreeSet<usize>,
    pub cadence_groups: Vec<CadenceGroup>,
    pub slot_groups: BTreeMap<u32, usize>,
    pub phase_groups: BTreeMap<usize, usize>,
    pub state_timers: BTreeMap<usize, Vec<usize>>,
    pub time_delta: bool,
    pub wall_clock: bool,
    pub time_elapsed: bool,
    pub tick_period: u64,
    pub max_transition_waves: u32,
    pub row_observed_resources: BTreeSet<usize>,
    pub row_address_resources: BTreeSet<usize>,
    pub row_observations: BTreeMap<usize, usize>,
    pub group_owners: Vec<usize>,
    pub state_work: BTreeMap<usize, Vec<usize>>,
    pub changed: BTreeMap<usize, usize>,
    pub versioned_projections: BTreeSet<usize>,
    pub versioned_pairs: BTreeSet<usize>,
    pub versioned: BTreeSet<usize>,
    pub addressed_versions: BTreeSet<usize>,
    pub bound_version_writes: BTreeMap<(usize, usize), VersionWrite>,
    pub point_version_locals: BTreeSet<u32>,
    pub point_version_components: BTreeSet<usize>,
    pub persist_writes: BTreeMap<usize, BTreeSet<usize>>,
    /// The places that write the data of a pair of a saved relation.
    pub persist_pair_writes: BTreeMap<usize, usize>,
    pub persist_signals: BTreeMap<u32, BTreeSet<Signal>>,
    pub writes: BTreeMap<usize, Vec<Write>>,
    pub global_groups: BTreeSet<usize>,
}

impl Plan {
    pub fn field(&self, field: usize) -> FieldPlan {
        self.projection_fields
            .get(&field)
            .copied()
            .unwrap_or_default()
    }

    fn no_field(&self, test: impl Fn(&FieldPlan) -> bool) -> bool {
        !self.projection_fields.values().any(test)
    }

    pub fn isolates_ui_fields(&self) -> bool {
        !self.no_field(|field| field.isolated)
    }

    pub fn scopes_captures(&self) -> bool {
        !self.no_field(|field| field.scoped)
    }

    fn each<'a, T: 'a>(
        &'a self,
        part: impl Fn(&'a WorkPlan) -> Option<&'a T>,
    ) -> impl Iterator<Item = (usize, &'a T)> {
        let works = self.works.iter().enumerate();
        works.filter_map(move |(id, work)| Some((id, part(work)?)))
    }

    pub fn timers(&self) -> impl Iterator<Item = (usize, &Cadence)> {
        self.each(|work| work.timer.as_ref())
    }

    pub fn activations(&self) -> impl Iterator<Item = (usize, &Activation)> {
        self.each(|work| work.activation.as_ref())
    }

    pub fn row_reactions(&self) -> impl Iterator<Item = (usize, &RowReaction)> {
        self.each(|work| work.rows.as_ref())
    }

    pub fn ready_slots(&self) -> impl Iterator<Item = (usize, u32)> {
        self.each(|work| work.slot.as_ref())
            .map(|(id, &slot)| (id, slot))
    }

    pub fn has_timers(&self) -> bool {
        self.works.iter().any(|work| work.timer.is_some())
    }

    pub fn has_row_reactions(&self) -> bool {
        self.works.iter().any(|work| work.rows.is_some())
    }

    pub fn has_cascades(&self) -> bool {
        self.works.iter().any(|work| work.cascade.is_some())
    }

    pub fn has_event_guards(&self) -> bool {
        self.works.iter().any(|work| work.event_guard)
    }

    pub fn activation_handles_condition(&self, work: usize) -> bool {
        let work = &self.works[work];
        let timer = work.timer.as_ref().map(|timer| &timer.activation);
        timer.is_some_and(|activation| activation.exact)
            || work
                .activation
                .as_ref()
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
            tick_period: if module.engine_graphics {
                // Leave scheduling headroom below a 240 Hz refresh interval.
                4_000_000
            } else {
                hir.analysis.defaults.tick_period_ns
            },
            max_transition_waves: hir.analysis.defaults.max_transition_waves,
            stages: vec![Stages::default(); ecs.schedule.points.len()],
            scans: vec![ScanPlan::default(); module.scans.len()],
            works: hir
                .declarations
                .iter()
                .map(|_| WorkPlan::default())
                .collect(),
            initial_states: (0..ecs.hir.declarations.len())
                .filter(|&index| {
                    matches!(ecs.hir.declaration_info[index].kind, DeclarationKind::State)
                })
                .map(|index| {
                    (index, ecs.hir.initial_variant(DeclId::from_index(index)))
                })
                .collect(),
            ..Self::default()
        };
        plan.bind_functions(hir, module);
        plan.bind_cadences(hir);
        for &(event, handler) in &hir.analysis.event_routes {
            let Some(Trigger::Event(_, local)) = hir.declarations[handler.index()].trigger else {
                unreachable!("verified event route");
            };
            plan.works[handler.index()].handler =
                Some((event, local, hir.declaration_info[handler.index()].span));
        }
        plan.bind_events(hir, module);
        let mut watched = BTreeSet::new();
        let emitted_commands = plan.bind_steps(ecs, module, &mut watched);
        plan.bind_activations(ecs);
        if !module.projections.is_empty() {
            plan.bind_projection_references(hir, module);
            plan.projection_cycles
                .extend(
                    hir.analysis
                        .dynamic_cycles
                        .iter()
                        .filter_map(|calculation| {
                            if let Calculation::Field(field) = calculation {
                                Some(field.index())
                            } else {
                                None
                            }
                        }),
                );
        }
        plan.bind_changed_scans(hir, module);
        plan.bind_dynamic_derivations(hir, module);
        plan.bind_subscriptions(hir, module);
        let DerivationWrites {
            mut data_writes,
            membership,
            entity_membership,
        } = plan.bind_derivations(hir, &mut watched);
        if !module.projections.is_empty() {
            plan.bind_projection_fields(hir, module, &mut watched, &mut data_writes);
            plan.bind_projection_membership(module);
        }
        for &data in plan.versioned.iter().chain(&plan.versioned_pairs) {
            data_writes.insert((
                Path {
                    global: DeclId::from_index(data),
                    fields: Vec::new(),
                },
                Signal::Version(data),
            ));
        }
        plan.bind_row_sources(module, &mut watched, &mut data_writes);
        plan.bind_row_addresses(hir, module);
        let mut by_global = vec![Vec::new(); hir.declarations.len()];
        for (path, signal) in &watched {
            by_global[path.global.index()].push((path, *signal));
            if let Some(field) = hir.persist.fields.iter().find(|f| f.id == path.global) {
                plan.persist_signals
                    .entry(field.scope)
                    .or_default()
                    .insert(*signal);
            }
        }
        let mut by_data = vec![Vec::new(); hir.declarations.len()];
        for (path, signal) in &data_writes {
            by_data[path.global.index()].push((path, *signal));
        }
        let routes = WriteRoutes {
            emitted_commands,
            membership,
            entity_membership,
            by_global,
            by_data,
        };
        for (index, point) in ecs.schedule.points.iter().enumerate() {
            if module.functions[point.producer.0.index()].is_some() {
                plan.stages[index] = plan.work_stages(ecs, &routes, point.producer.0);
            }
        }
        plan.bind_shared_stages(ecs, module);
        if !watched.is_empty()
            || !data_writes.is_empty()
            || !hir.persist.fields.is_empty()
            || !hir.persist.world.is_empty()
        {
            plan.bind_writes(hir, module, &routes.by_global, &routes.by_data);
            plan.bind_projection_write_handles(module);
            if !plan.versioned.is_empty() {
                plan.bind_version_writes(module, hir.locals.len());
            }
        }
        plan
    }

    /// What each step observes, reads and publishes. Returns the sites of its commands.
    fn bind_steps(
        &mut self,
        ecs: &ecs::Module<'_>,
        module: &Module<'_>,
        watched: &mut BTreeSet<(Path, Signal)>,
    ) -> std::collections::HashSet<Site> {
        let hir = ecs.hir;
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
        let mut emitted_commands = std::collections::HashSet::new();
        for step in &module.steps {
            match step.op {
                Op::Observe(_, id) => {
                    self.observe(ecs, module, &subscriptions, id, watched);
                }
                Op::Command { site, out, .. } => {
                    emitted_commands.insert(site);
                    if let Some(guard) = out.and_then(|out| guards[out.0]) {
                        self.works[guard].guard_publishes = true;
                        self.works[guard].guard_commands = true;
                        if self.works[guard].handler.is_some() {
                            self.works[guard].event_guard = true;
                        }
                    }
                }
                Op::Transition(machine, _) => {
                    self.machines.insert(machine.index());
                }
                Op::Call(out, callee, ..) => {
                    if let Some(guard) = guards[out.0] {
                        self.guard_calls(ecs, guard, callee);
                    }
                }
                Op::Derived(_, id, _) => self.derives.get_mut(&id.index()).unwrap().reads = true,
                Op::Spent(..) => self.wall_clock = true,
                Op::Time(_, elapsed, _, _) => {
                    if elapsed {
                        self.time_elapsed = true;
                    } else {
                        self.time_delta = true;
                    }
                }
                _ => {}
            }
        }
        emitted_commands
    }

    /// What a condition can publish through a function that it calls.
    fn guard_calls(&mut self, ecs: &ecs::Module<'_>, guard: usize, callee: DeclId) {
        self.works[guard].guard_commands |= ecs
            .effects(callee)
            .any(|kind| matches!(kind, EffectKind::Structure(_)));
        self.works[guard].guard_publishes |= ecs.effects(callee).any(|kind| {
            matches!(
                kind,
                EffectKind::Transition(..)
                    | EffectKind::Emit(_)
                    | EffectKind::ChangedQuery(_)
                    | EffectKind::Stop
                    | EffectKind::Access(_, AccessMode::Write)
            )
        });
        self.works[guard].guard_publishes |= self.works[guard].guard_commands;
        if self.works[guard].handler.is_some()
            && ecs.effects(callee).any(|kind| {
                matches!(
                    kind,
                    EffectKind::Structure(_)
                        | EffectKind::Transition(..)
                        | EffectKind::Emit(_)
                        | EffectKind::Access(_, AccessMode::Write)
                )
            })
        {
            self.works[guard].event_guard = true;
        }
    }

    /// A condition that waits for a change, of rows or of globals.
    fn observe(
        &mut self,
        ecs: &ecs::Module<'_>,
        module: &Module<'_>,
        subscriptions: &BTreeMap<usize, &Subscription>,
        id: ValueId,
        watched: &mut BTreeSet<(Path, Signal)>,
    ) {
        let hir = ecs.hir;
        if let Operation::Changed(ref range) = hir.values[id.index()].operation {
            let first = hir.operands[range.start as usize];
            let owner = subscriptions[&first.index()].consumer.index();
            if hir.declarations[owner].query.is_some() {
                self.observe_rows(hir, module, owner, id, range);
                return;
            }
            let group = self.changed.len();
            self.changed.insert(id.index(), group);
            self.works[owner]
                .reaction
                .get_or_insert_default()
                .push(group);
            self.group_owners.push(owner);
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
                        let groups = &mut self.derives.get_mut(&global.index()).unwrap().groups;
                        if !groups.contains(&entry) {
                            groups.push(entry);
                        }
                    }
                    DeclarationKind::Global { mutable: true } => {
                        self.global_groups.insert(group);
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

    /// A reaction to the changes of single rows.
    fn observe_rows(
        &mut self,
        hir: &crate::ir::Hir,
        module: &Module<'_>,
        owner: usize,
        id: ValueId,
        range: &std::ops::Range<u32>,
    ) {
        let index = self.row_observations.len();
        self.row_observations.insert(id.index(), index);
        let scan = module.functions[owner].as_ref().unwrap().scans.start;
        self.scans[scan].reaction = Some(owner);
        if hir.queries[module.scans[scan].query.index()].multiple_rows
            || module
                .engine
                .is_some_and(|engine| engine.bindings.iter().any(|b| b.writer.index() == owner))
        {
            self.works[owner].rows.get_or_insert_default().indexed = true;
        }
        self.works[owner].reaction = Some(Vec::new());
        let sources = range
            .clone()
            .map(|operand| self.row_source(hir, hir.operands[operand as usize]))
            .collect();
        self.works[owner]
            .rows
            .get_or_insert_default()
            .groups
            .push(RowGroup { index, sources });
    }

    /// The place that a row reaction compares with its last value.
    fn row_source(&mut self, hir: &crate::ir::Hir, mut source: ValueId) -> RowSource {
        let ty = hir.values[source.index()].ty;
        let mut fields = Vec::new();
        let (root, optional) = loop {
            match hir.values[source.index()].operation {
                Operation::Field(base, field) => {
                    fields.push(field);
                    source = base;
                }
                Operation::Local(local) => {
                    break (
                        RowSourceRoot::Local(local),
                        matches!(
                            hir.locals[local.index()].place,
                            crate::ir::Place::Optional { .. }
                        ),
                    );
                }
                Operation::Global(id) => {
                    if let Some(derive) = self.derives.get_mut(&id.index()) {
                        derive.reads = true;
                        break (RowSourceRoot::Derived(id), false);
                    }
                    break (RowSourceRoot::Global(id), false);
                }
                _ => unreachable!("verified row observation"),
            }
        };
        fields.reverse();
        RowSource {
            root,
            ty,
            fields,
            optional,
        }
    }

    /// Which systems wait for a trigger, and for a state.
    fn bind_activations(&mut self, ecs: &ecs::Module<'_>) {
        let hir = ecs.hir;
        for (slot, work) in ecs.schedule.scheduled_work() {
            if !matches!(hir.analysis.slots[slot.index()].kind, SlotKind::Work(_)) {
                continue;
            }
            let index = work.index();
            let reactive = self.works[index].reaction.is_some();
            let handler = self.works[index].handler;
            let receives =
                handler.is_some_and(|(event, _, _)| self.events.contains_key(&event.index()));
            if receives || reactive {
                self.works[index].slot = Some(slot.index() as u32);
            }
            let condition = hir.declarations[index].condition;
            if condition.is_some() && (handler.is_none() || receives) {
                let activation = Activation::for_condition(hir, condition);
                if !activation.states.is_empty()
                    && (activation.exact || handler.is_none() && reactive && activation.skippable)
                {
                    for &state in &activation.states {
                        if self.machines.contains(&state) {
                            self.state_work.entry(state).or_default().push(index);
                        }
                    }
                    self.works[index].activation = Some(activation);
                }
            }
        }
    }

    /// The events that the program emits, with their handlers.
    fn bind_events(&mut self, hir: &crate::ir::Hir, module: &Module<'_>) {
        let mut emitted_events: BTreeSet<_> = module
            .steps
            .iter()
            .filter_map(|step| match step.op {
                Op::Emit(event, _) => Some(event.index()),
                _ => None,
            })
            .collect();
        emitted_events.extend(
            module
                .dense_queries
                .values()
                .flat_map(|plan| plan.events.into_iter().flatten().map(|event| event.index())),
        );
        if let Some(event) = hir
            .engine
            .as_ref()
            .and_then(|engine| engine.id(Known::SpawnParticleBurst))
            && module.engine_graphics
            && emitted_events.contains(&event.index())
        {
            self.events.entry(event.index()).or_default();
            self.time_elapsed = true;
        }
        if let Some(event) = hir
            .engine
            .as_ref()
            .and_then(|engine| engine.id(Known::PlaySound))
            && emitted_events.contains(&event.index())
        {
            self.events.entry(event.index()).or_default();
        }
        for &(event, handler) in &hir.analysis.event_routes {
            if emitted_events.contains(&event.index()) {
                self.events.entry(event.index()).or_default().push(handler);
            }
        }
    }

    /// The derived values, and the guard of each row reaction.
    fn bind_functions(&mut self, hir: &crate::ir::Hir, module: &Module<'_>) {
        for (index, function) in module.functions.iter().enumerate() {
            if let Some(function) = function {
                let id = DeclId::from_index(index);
                if matches!(hir.declaration_info[index].kind, DeclarationKind::Derive) {
                    self.derives.insert(
                        index,
                        Derivation {
                            id,
                            span: hir.declaration_info[index].span,
                            ty: function.result,
                            // The renderer reads what surfaces ask for.
                            reads: (hir.engine.iter().flat_map(|engine| &engine.world))
                                .any(|&(read, _)| read == id),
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
                self.scans[function.scans.start].guard = Some(index);
            }
        }
    }

    fn bind_changed_scans(&mut self, hir: &crate::ir::Hir, module: &Module<'_>) {
        let mut change_queries = BTreeSet::new();
        for (scan, info) in module.scans.iter().enumerate() {
            let mut types = Vec::new();
            for raw in hir.queries[info.query.index()].terms.clone() {
                let term = hir.terms[raw as usize];
                if term.filter != crate::syntax::ast::Filter::Changed {
                    continue;
                }
                match term.selector {
                    Match::Component(data) if module.projections.contains_key(&data.index()) => {
                        self.scans[scan].changed_projections = true;
                        self.versioned_projections.insert(data.index());
                    }
                    Match::Component(data) => insert(&mut types, data.index()),
                    Match::Pair { relation, .. } => {
                        self.versioned_pairs.insert(relation.index());
                        self.scans[scan].changed_pairs = true;
                    }
                    Match::Source => unreachable!("changed source"),
                }
                change_queries.insert(info.query.index());
            }
            if !types.is_empty() {
                self.versioned.extend(types.iter().copied());
                self.scans[scan].changed = types;
            }
        }
        for &(work, query) in &hir.analysis.changed_consumers {
            if change_queries.contains(&query.index()) {
                self.works[work.index()].change_queries.push(query.index());
            }
        }
    }

    /// Register the globals and columns observed by row reactions.
    fn bind_row_sources(
        &mut self,
        module: &Module<'_>,
        watched: &mut BTreeSet<(Path, Signal)>,
        data_writes: &mut BTreeSet<(Path, Signal)>,
    ) {
        let rows = self.works.iter().filter_map(|work| work.rows.as_ref());
        for group in rows.flat_map(|rows| &rows.groups) {
            for (index, source) in group.sources.iter().enumerate() {
                match source.root {
                    RowSourceRoot::Global(global) => {
                        watched.insert((
                            Path {
                                global,
                                fields: source.fields.clone(),
                            },
                            Signal::RowSource {
                                group: group.index,
                                source: index,
                                resource: None,
                            },
                        ));
                    }
                    RowSourceRoot::Local(local) => {
                        if let Type::Record(global) = module.local_types[local.index()]
                            && !module.projections.contains_key(&global.index())
                        {
                            self.row_observed_resources.insert(global.index());
                            data_writes.insert((
                                Path {
                                    global,
                                    fields: source.fields.clone(),
                                },
                                Signal::RowSource {
                                    group: group.index,
                                    source: index,
                                    resource: Some(global.index()),
                                },
                            ));
                        }
                    }
                    RowSourceRoot::Derived(_) => {}
                }
            }
        }
    }

    /// Resources whose writes must identify the written row by address.
    fn bind_row_addresses(&mut self, hir: &crate::ir::Hir, module: &Module<'_>) {
        self.row_address_resources
            .extend(&self.row_observed_resources);
        if let Some(engine) = module.engine.filter(|_| module.uses_spatial_audio()) {
            self.row_address_resources.extend(
                [
                    engine.id(Known::Transform3d),
                    engine.id(Known::SpatialSound),
                ]
                .into_iter()
                .flatten()
                .map(DeclId::index),
            );
        }
        if let Some(engine) = module.engine.filter(|_| module.engine_graphics) {
            for (&component, &mask) in &engine.resources {
                if mask & crate::ir::Engine::UI_COLLECTION != 0
                    && !module.records[component.index()].is_empty()
                    && !module.relations.contains_key(&component.index())
                    && !module.projections.contains_key(&component.index())
                {
                    self.row_address_resources.insert(component.index());
                }
            }
            if engine.work(Work::Ui).is_some() {
                for effect in &hir.analysis.effects {
                    if let EffectKind::Access(path, AccessMode::Write) = effect.kind
                        && let Some(component) = hir.analysis.accesses[path.index()].root.resource()
                        && engine
                            .resources
                            .get(&component)
                            .is_some_and(|mask| mask & crate::ir::Engine::UI_DIRTY != 0)
                        && !module.records[component.index()].is_empty()
                        && !module.relations.contains_key(&component.index())
                    {
                        self.row_address_resources.insert(component.index());
                    }
                }
            }
        }
    }

    /// What must be published after `id` runs.
    fn work_stages(&self, ecs: &ecs::Module<'_>, routes: &WriteRoutes<'_>, id: DeclId) -> Stages {
        let hir = ecs.hir;
        let mut stages = Stages::default();
        let invalidate_structure = |stages: &mut Stages, resource: usize| {
            stages.changes |=
                self.versioned.contains(&resource) || self.versioned_pairs.contains(&resource);
            for &id in &routes.membership[resource] {
                insert(&mut stages.structure_derives, id);
                stages.include(Signal::Derivation(id));
            }
        };
        for effect in ecs.body_effects(id) {
            match effect.kind {
                EffectKind::Structure(kind) if routes.emitted_commands.contains(&effect.site) => {
                    stages.structure = true;
                    match kind {
                        Structural::Add(access) | Structural::Remove(access) => {
                            if let Some(id) = hir.analysis.accesses[access.index()].root.resource()
                            {
                                invalidate_structure(&mut stages, id.index());
                            }
                        }
                        Structural::Despawn(_) => {
                            for &id in routes
                                .membership
                                .iter()
                                .flatten()
                                .chain(&routes.entity_membership)
                            {
                                insert(&mut stages.structure_derives, id);
                                stages.include(Signal::Derivation(id));
                            }
                        }
                        Structural::Reserve(prefab) => {
                            for &id in &routes.entity_membership {
                                insert(&mut stages.structure_derives, id);
                                stages.include(Signal::Derivation(id));
                            }
                            for entry in hir.spawn_template(prefab) {
                                let (StaticKey::Component(id) | StaticKey::Pair(id, _)) = entry.key;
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
                    if let Some(derives) = self.state_derives.get(&state.index()) {
                        for &id in derives {
                            stages.include(Signal::Derivation(id));
                        }
                    }
                }
                EffectKind::Emit(event) if self.events.contains_key(&event.index()) => {
                    insert(&mut stages.events, event.index());
                }
                EffectKind::Access(access, AccessMode::Write) => {
                    let access = &hir.analysis.accesses[access.index()];
                    let paths = match access.root {
                        AccessRoot::Global(id) => &routes.by_global[id.index()],
                        AccessRoot::Data { data, .. } => &routes.by_data[data.index()],
                        _ => continue,
                    };
                    for &(path, signal) in paths {
                        if path.overlaps(&access.fields) {
                            stages.include(signal);
                        }
                    }
                }
                _ => {}
            }
        }
        if stages.structure {
            for &derive in &self.dynamic_derives {
                insert(&mut stages.structure_derives, derive);
                stages.include(Signal::Derivation(derive));
            }
        }
        stages
    }

    /// Stages shared by event guards, startup and state transitions.
    fn bind_shared_stages(&mut self, ecs: &ecs::Module<'_>, module: &Module<'_>) {
        let hir = ecs.hir;
        for work in &mut self.works {
            work.event_guard &= work
                .handler
                .is_some_and(|(event, ..)| self.events.contains_key(&event.index()));
        }
        for handlers in self.events.values() {
            for handler in handlers {
                if self.works[handler.index()].event_guard {
                    let stages = self.for_work(&ecs.schedule, *handler).clone();
                    self.event_guard_stages.structure |= stages.structure;
                    for &id in &stages.structure_derives {
                        insert(&mut self.event_guard_stages.structure_derives, id);
                    }
                    self.event_guard_stages.merge_observers(stages);
                }
            }
        }
        for query in module.dense_queries.values() {
            if let Some(event) = query.events[0] {
                insert(&mut self.initial.events, event.index());
            }
        }
        for &id in &hir.analysis.initial_hooks {
            self.initial
                .merge_observers(self.for_work(&ecs.schedule, id).clone());
        }
        for route in &hir.analysis.hook_routes {
            let stages = self.for_work(&ecs.schedule, route.hook).clone();
            if stages.transitions && !self.machines.is_empty() {
                self.works[route.hook.index()].cascade =
                    Some(hir.declaration_info[route.hook.index()].span);
            }
            self.transition.merge_observers(stages);
        }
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
                        Address::Field(place, _) | Address::Index(place, _) => base = place.0,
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
                            self.scans[scan].version_columns.insert(resource);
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

    fn bind_projection_references(&mut self, hir: &crate::ir::Hir, module: &Module<'_>) {
        use crate::ir::Origin;
        let mut borrows = vec![None; module.temps.len()];
        for step in &module.steps {
            if let Op::Borrow(out, place, _) = step.op {
                borrows[out.0] = Some(place);
            }
        }
        let mut forwards = vec![Vec::new(); hir.locals.len()];
        let mut pending = Vec::new();
        for step in &module.steps {
            let Op::Call(_, callee, ref args, _) = step.op else {
                continue;
            };
            let function = module.functions[callee.index()].as_ref().unwrap();
            for (param, &arg) in function.parameters.clone().zip(&module.args[args.clone()]) {
                if module.storage[param as usize] != Storage::Shared {
                    continue;
                }
                let original = borrows[arg.0].expect("shared argument");
                let mut place = original;
                let local = loop {
                    match module.places[place.0].address {
                        Address::Local(local) => break local,
                        Address::Global(_) => break LocalId(u32::MAX),
                        Address::Field(base, _) | Address::Index(base, _) => place = base,
                    }
                };
                if local.0 == u32::MAX {
                    continue;
                }
                match hir.locals[local.index()].origin {
                    Origin::Parameter(_) if module.storage[local.index()] == Storage::Shared => {
                        forwards[local.index()].push((param, arg.0, original));
                    }
                    Origin::Presence(_) | Origin::Query(..)
                        if let Type::Record(id) = module.local_types[local.index()]
                            && module.projections.contains_key(&id.index()) =>
                    {
                        if self.projection_parameters.insert(param) {
                            pending.push(param);
                        }
                        self.projection_arguments.insert(arg.0, original);
                    }
                    _ => {}
                }
            }
        }
        while let Some(source) = pending.pop() {
            for &(param, arg, place) in &forwards[source as usize] {
                if self.projection_parameters.insert(param) {
                    pending.push(param);
                }
                self.projection_arguments.insert(arg, place);
            }
        }
    }

    fn bind_derivations(
        &mut self,
        hir: &crate::ir::Hir,
        watched: &mut BTreeSet<(Path, Signal)>,
    ) -> DerivationWrites {
        enum Source {
            Global(Path, bool),
            Data(Path, bool),
            Entities,
            Projection,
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
            let Some(derive) = self.derives.get(&id) else {
                continue;
            };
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
                                DeclarationKind::Global { mutable: true } => sources
                                    .push((Source::Global(path(global), dependency.dynamic), id)),
                                DeclarationKind::Derive => next[global.index()].push(id),
                                _ => {}
                            }
                        }
                        AccessRoot::Data { data, .. }
                            if matches!(
                                hir.declaration_info[data.index()].kind,
                                DeclarationKind::Projection
                            ) =>
                        {
                            sources.push((Source::Projection, id));
                        }
                        AccessRoot::Data { data, .. } => {
                            sources.push((Source::Data(path(data), mode == AccessMode::Read), id));
                        }
                        _ => {}
                    }
                }
                EffectKind::Scan(query) => {
                    let mut requires_data = false;
                    for raw in hir.queries[query.index()].terms.clone() {
                        use crate::syntax::ast::Filter;
                        let term = hir.terms[raw as usize];
                        let resource = match term.selector {
                            Match::Component(data) | Match::Pair { relation: data, .. } => data,
                            Match::Source => continue,
                        };
                        if matches!(
                            hir.declaration_info[resource.index()].kind,
                            DeclarationKind::Projection
                        ) {
                            sources.push((Source::Projection, id));
                            continue;
                        }
                        requires_data |= matches!(term.filter, Filter::Required | Filter::Changed);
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
                    if !requires_data {
                        sources.push((Source::Entities, id));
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
        let mut entity_membership = BTreeSet::new();
        let mut seen = BTreeSet::new();
        let mut pending = Vec::new();
        for (source, start) in sources {
            seen.clear();
            pending.push(start);
            while let Some(id) = pending.pop() {
                if seen.insert(id) {
                    self.derives.get_mut(&id).unwrap().invalidated = true;
                    match &source {
                        Source::Entities => {
                            entity_membership.insert(id);
                        }
                        Source::Projection => {
                            self.projection_derives.insert(id);
                        }
                        Source::Global(path, dynamic) => {
                            let signal = if *dynamic && self.dynamic_derives.contains(&id) {
                                Signal::DynamicDerivation(id)
                            } else {
                                Signal::Derivation(id)
                            };
                            watched.insert((path.clone(), signal));
                        }
                        Source::Data(path, read) => {
                            membership[path.global.index()].insert(id);
                            if *read {
                                let signal = if self.dynamic_derives.contains(&id) {
                                    Signal::DynamicDerivation(id)
                                } else {
                                    Signal::Derivation(id)
                                };
                                data_writes.insert((path.clone(), signal));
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
        DerivationWrites {
            data_writes,
            membership,
            entity_membership,
        }
    }

    fn bind_dynamic_derivations(&mut self, hir: &crate::ir::Hir, module: &Module<'_>) {
        let mut candidates = BTreeSet::new();
        let mut conservative = BTreeSet::new();
        let mut global_reads = Vec::new();
        for dependency in &hir.analysis.dependencies {
            let Calculation::Global(id) = dependency.calculation else {
                continue;
            };
            let id = id.index();
            let Some(derive) = self.derives.get(&id) else {
                continue;
            };
            if !derive.reads && derive.groups.is_empty() {
                continue;
            }
            if dependency.dynamic {
                candidates.insert(id);
            }
            match hir.analysis.effects[dependency.effect.index()].kind {
                EffectKind::Scan(_) => {
                    conservative.insert(id);
                }
                EffectKind::Access(access, _) => {
                    let access = &hir.analysis.accesses[access.index()];
                    let computed = match access.root {
                        AccessRoot::Global(id) => matches!(
                            hir.declaration_info[id.index()].kind,
                            DeclarationKind::Derive
                        ),
                        AccessRoot::Data { data, .. } => {
                            module.projections.contains_key(&data.index())
                        }
                        _ => false,
                    };
                    if computed {
                        conservative.insert(id);
                    } else if dependency.dynamic
                        && let AccessRoot::Global(global) = access.root
                        && matches!(
                            hir.declaration_info[global.index()].kind,
                            DeclarationKind::Global { mutable: true }
                        )
                    {
                        global_reads.push((id, global, access.fields.as_ref()));
                    }
                }
                _ => {}
            }
        }
        self.dynamic_derives = candidates.difference(&conservative).copied().collect();
        let mut global_paths = vec![Vec::new(); hir.declarations.len()];
        for (id, global, fields) in global_reads {
            if self.dynamic_derives.contains(&id) {
                global_paths[global.index()].push(fields);
            }
        }
        let mut fields = Vec::new();
        let mut functions: Vec<_> = self.dynamic_derives.iter().copied().collect();
        let mut seen = vec![false; module.functions.len()];
        let mut ranges = Vec::new();
        while let Some(function) = functions.pop() {
            if std::mem::replace(&mut seen[function], true) {
                continue;
            }
            let function = module.functions[function].as_ref().unwrap();
            if let Some(expr) = &function.expression {
                ranges.push(expr.code.clone());
            }
            ranges.extend(
                function
                    .blocks
                    .clone()
                    .map(|index| module.blocks[index].code.clone()),
            );
            while let Some(code) = ranges.pop() {
                for index in code {
                    match module.steps[index].op {
                        Op::Call(_, id, _, _) => functions.push(id.index()),
                        Op::ShortCircuit {
                            ref right,
                            ref otherwise,
                            ..
                        } => {
                            ranges.push(right.clone());
                            ranges.extend(otherwise.iter().map(|(range, _)| range.clone()));
                        }
                        Op::Read { mut place, .. } => {
                            fields.clear();
                            loop {
                                match module.places[place.0].address {
                                    Address::Local(local) => {
                                        if module.storage[local.index()] != Storage::Value {
                                            self.dynamic_read_steps.insert(index);
                                        }
                                        break;
                                    }
                                    Address::Global(global) => {
                                        fields.reverse();
                                        if global_paths[global.index()].iter().any(|path| {
                                            fields.starts_with(path) || path.starts_with(&fields)
                                        }) {
                                            self.dynamic_read_steps.insert(index);
                                        }
                                        break;
                                    }
                                    Address::Field(base, field) => {
                                        fields.push(field);
                                        place = base;
                                    }
                                    // Any element may be read: keep the array's path.
                                    Address::Index(base, _) => {
                                        fields.clear();
                                        place = base;
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    fn bind_fixed_derived_readers(&mut self, hir: &crate::ir::Hir) {
        let mut fixed = BTreeMap::<usize, (usize, Vec<Vec<FieldId>>)>::new();
        let mut excluded = self.cycle_checks.clone();
        excluded.extend(self.dynamic_derives.iter().copied());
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
            if let SlotKind::CadenceGroup = slot.kind {
                let members =
                    &hir.analysis.members[slot.members.start as usize..slot.members.end as usize];
                let group = self.add_cadence_group(hir, members, None);
                self.slot_groups.insert(index as u32, group);
            }
        }
        for phase in &hir.analysis.phases {
            if let Phase::Custom(id) = phase.phase
                && hir.analysis.cadences[id.index()].is_some()
            {
                let group = self.add_cadence_group(hir, &[id], Some(id));
                self.phase_groups.insert(id.index(), group);
            }
        }
    }

    /// The cadences before those of `first`'s group.
    pub fn cadence_number(&self, first: DeclId) -> usize {
        self.cadence_groups
            .iter()
            .take_while(|group| group.timers[0] != first)
            .map(|group| group.timers.len())
            .sum()
    }

    fn add_cadence_group(
        &mut self,
        hir: &crate::ir::Hir,
        members: &[DeclId],
        phase: Option<DeclId>,
    ) -> usize {
        let group = self.cadence_groups.len();
        for (rank, &id) in members.iter().enumerate() {
            let index = id.index();
            let period = hir.declarations[index].period.unwrap();
            self.works[index].timer = Some(Cadence {
                period: hir.analysis.cadences[index].unwrap().period_ns,
                span: hir.values[period.index()].span,
                group,
                rank,
                activation: Activation::for_condition(hir, hir.declarations[index].condition),
            });
        }
        for id in members {
            let timer = self.works[id.index()].timer.as_ref().unwrap();
            for &state in &timer.activation.states {
                self.state_timers.entry(state).or_default().push(id.index());
            }
        }
        self.cadence_groups.push(CadenceGroup {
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
            Signal::Derivation(id) | Signal::DynamicDerivation(id) => insert(&mut self.derives, id),
            Signal::Projection(_) | Signal::ProjectionRow { .. } | Signal::RowSource { .. } => {}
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
